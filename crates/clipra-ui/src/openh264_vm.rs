//! Cisco's OpenH264, the software H.264 encoder (ADR 0002, spec section 16): the switch and the
//! download in Settings, the offer on the export screen, and the metered prompt before its
//! download.
//!
//! Cisco's patent license covers the binary only when it is downloaded separately to the user's
//! device, and the user can turn its use on and off. So it downloads only when the user asks,
//! from Cisco's server, pinned and checked (`clipra_ml::codecs`), with the models' machinery: a
//! [`ModelManager`] of its own runs it, into the codecs folder. Each change comes back to the UI
//! thread, tells FFmpeg what it may load (`clipra_media::openh264::configure`, which probes
//! again when that changed) and refreshes Settings and Export.

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use clipra_engine::settings::Settings;
use clipra_media::openh264::{self, Library, OpenH264Config};
use clipra_media::{VideoCodecKind, VideoEncoder};
use clipra_ml::{
    AiModel, DownloadFailure, HttpFetcher, ModelManager, ModelStatus, ModelStore, codecs,
};
use slint::ComponentHandle;

use crate::app::{AppContext, Ui, post, with_ui};
use crate::models_vm::metered_needs_ok;
use crate::tr::{tr, trf};
use crate::{OpenH264State, OpenH264Status};

/// What Settings and the export's offer show of OpenH264.
#[derive(Clone, Debug, PartialEq)]
pub struct OpenH264View {
    pub status: OpenH264Status,
    /// The download's size, or the size on disk once downloaded.
    pub size: String,
    pub detail: String,
    /// 0..1 while downloading.
    pub progress: f32,
}

/// The view of OpenH264: `download` is its status (`None` where Clipra has no download for this
/// system) of `download_bytes`; `enabled` the user's switch; `library` what FFmpeg encodes with
/// now (probed); `gpu_encodes` whether the GPU encodes H.264 itself.
pub fn view(
    download: Option<ModelStatus>,
    download_bytes: u64,
    enabled: bool,
    library: Option<&Library>,
    gpu_encodes: bool,
) -> OpenH264View {
    let in_use = || match (enabled, library) {
        (false, _) => tr("Off: Clipra doesn't use OpenH264."),
        (true, Some(Library::File(_))) => tr("Clipra uses it for H.264 when the GPU can't."),
        (true, Some(Library::System | Library::Linked)) => {
            tr("Clipra uses the OpenH264 installed on this computer.")
        }
        (true, None) if gpu_encodes => tr("This GPU encodes H.264, so exports don't need it."),
        (true, None) => tr("H.264 exports need it on this computer."),
    };
    let (status, size, detail, progress) = match download {
        None => (OpenH264Status::NotOffered, String::new(), in_use(), 0.0),
        Some(ModelStatus::Installed { bytes }) => {
            let detail = match (enabled, library) {
                (true, None) => tr("It doesn't open on this computer."),
                _ => in_use(),
            };
            (
                OpenH264Status::Downloaded,
                crate::tr::size(bytes),
                detail,
                0.0,
            )
        }
        Some(ModelStatus::Downloading { bytes, total }) => (
            OpenH264Status::Downloading,
            crate::tr::size(total),
            trf(
                "{}% of {}",
                &[
                    &(bytes * 100).checked_div(total).unwrap_or(0),
                    &crate::tr::size(total),
                ],
            ),
            if total > 0 {
                (bytes as f64 / total as f64).clamp(0.0, 1.0) as f32
            } else {
                0.0
            },
        ),
        Some(ModelStatus::Queued { .. }) => (
            OpenH264Status::Downloading,
            crate::tr::size(download_bytes),
            tr("Queued"),
            0.0,
        ),
        Some(ModelStatus::Waiting { metered, .. }) => (
            OpenH264Status::Downloading,
            crate::tr::size(download_bytes),
            if metered {
                tr("Waiting for an unmetered connection")
            } else {
                tr("Waiting for a connection")
            },
            0.0,
        ),
        Some(ModelStatus::Missing {
            failure: Some(failure),
        }) => (
            OpenH264Status::Failed,
            crate::tr::size(download_bytes),
            match failure {
                DownloadFailure::Corrupt => tr("Download failed its check"),
                DownloadFailure::Unavailable => tr("Source not available"),
            },
            0.0,
        ),
        Some(ModelStatus::Missing { failure: None } | ModelStatus::BuiltIn) => (
            OpenH264Status::Missing,
            crate::tr::size(download_bytes),
            in_use(),
            0.0,
        ),
    };
    OpenH264View {
        status,
        size,
        detail,
        progress,
    }
}

/// Whether the GPU encodes H.264 itself (Vulkan Video, or VA-API where Vulkan Video can't), so
/// that no export needs OpenH264: the export screen's own rule.
fn gpu_encodes_h264(ctx: &AppContext) -> bool {
    VideoEncoder::available(VideoCodecKind::H264, ctx.hw.as_deref())
        .iter()
        .any(|e| e.backend.is_hardware())
}

/// OpenH264's switch, download and prompt, for as long as the app runs.
pub struct OpenH264Vm {
    /// The download; `None` where Clipra has no OpenH264 binary for this system.
    manager: Option<(ModelManager, &'static AiModel)>,
    /// "Ask before downloading on a metered connection", for the download thread.
    ask_on_metered: Arc<AtomicBool>,
    /// The user said "Not now" to the metered prompt: the download waits for an unmetered
    /// connection without asking again.
    declined: bool,
}

impl OpenH264Vm {
    /// The codec in the app's codecs folder, downloaded from Cisco over HTTPS; FFmpeg is told at
    /// once what it may load.
    pub fn new(ctx: &AppContext) -> Self {
        let ask_on_metered = Arc::new(AtomicBool::new(ctx.settings.borrow().ask_on_metered));
        let ask = ask_on_metered.clone();
        let manager = codecs::openh264().map(|model| {
            let manager = ModelManager::new(
                ModelStore::new(ctx.dirs.codecs()),
                HttpFetcher::new(),
                move || {
                    metered_needs_ok(
                        ask.load(Ordering::Relaxed),
                        clipra_platform::network_is_metered,
                    )
                },
                || post(refresh),
            );
            (manager, model)
        });
        let vm = Self {
            manager,
            ask_on_metered,
            declined: false,
        };
        openh264::configure(vm.config(&ctx.settings.borrow()));
        vm
    }

    /// What FFmpeg may load: the user's switch and the downloaded file.
    fn config(&self, settings: &Settings) -> OpenH264Config {
        OpenH264Config {
            enabled: settings.use_openh264,
            downloaded: self
                .manager
                .as_ref()
                .and_then(|(m, _)| codecs::openh264_library(m.store())),
        }
    }

    fn status(&self) -> Option<ModelStatus> {
        self.manager.as_ref().map(|(m, model)| m.status(model))
    }

    /// Tells FFmpeg what it may load; whether that changed.
    fn apply(&self, settings: &Settings) -> bool {
        let config = self.config(settings);
        let changed = openh264::config() != config;
        openh264::configure(config);
        changed
    }

    fn show(&mut self, ui: &Rc<Ui>) {
        let settings = ui.ctx.settings.borrow().clone();
        self.ask_on_metered
            .store(settings.ask_on_metered, Ordering::Relaxed);
        let status = self.status();
        let held = matches!(status, Some(ModelStatus::Waiting { metered: true, .. }));
        if !held {
            self.declined = false;
        }
        if held && !settings.ask_on_metered {
            // The question was turned off: the download may start now.
            if let Some((m, _)) = &self.manager {
                m.recheck();
            }
        }
        let download_bytes = self
            .manager
            .as_ref()
            .map_or(0, |(_, model)| model.download_bytes());
        // Probed once per change of what FFmpeg may load.
        let library = openh264::library();
        let view = view(
            status,
            download_bytes,
            settings.use_openh264,
            library.as_ref(),
            gpu_encodes_h264(&ui.ctx),
        );
        let state = ui.window.global::<OpenH264State>();
        state.set_enabled(settings.use_openh264);
        state.set_status(view.status);
        state.set_size(view.size.into());
        state.set_detail(view.detail.into());
        state.set_progress(view.progress);
        let remaining = match status {
            Some(ModelStatus::Waiting { bytes, .. }) => download_bytes.saturating_sub(bytes),
            _ => download_bytes,
        };
        state.set_metered_size(crate::tr::size(remaining).into());
        state.set_metered_prompt(held && !self.declined);
    }

    /// Downloads Cisco's binary; downloading turns OpenH264 on.
    fn download(&mut self, ui: &Rc<Ui>) {
        let Some((manager, model)) = &self.manager else {
            return;
        };
        ui.ctx.settings.borrow_mut().use_openh264 = true;
        save_settings(ui);
        self.ask_on_metered
            .store(ui.ctx.settings.borrow().ask_on_metered, Ordering::Relaxed);
        self.declined = false;
        manager.download(model);
    }

    fn cancel(&mut self) {
        if let Some((manager, model)) = &self.manager {
            self.declined = false;
            manager.cancel(model);
        }
    }

    /// Deletes the downloaded file; the switch stays as it is.
    fn remove(&mut self) {
        if let Some((manager, model)) = &self.manager
            && let Err(e) = manager.remove(model)
        {
            log::warn!("can't remove OpenH264: {e}");
        }
    }

    /// The user's answer to the metered prompt.
    fn answer_metered(&mut self, allow: bool) {
        let Some((manager, model)) = &self.manager else {
            return;
        };
        if allow {
            manager.allow_metered(model);
        } else {
            self.declined = true;
        }
    }
}

fn save_settings(ui: &Rc<Ui>) {
    if let Err(e) = ui.ctx.settings.borrow().save(&ui.ctx.dirs.settings_file()) {
        log::warn!("can't save the settings: {e}");
    }
}

/// Tells FFmpeg what it may load and shows OpenH264 in Settings and Export; when that changed
/// (a download finished, a removal, the switch), Export and the export defaults in Settings
/// offer their codecs again.
pub fn refresh(ui: &Rc<Ui>) {
    let changed = {
        let mut vm = ui.openh264.borrow_mut();
        let changed = vm.apply(&ui.ctx.settings.borrow());
        vm.show(ui);
        changed
    };
    if changed {
        crate::export_vm::codecs_changed(ui);
        crate::settings_vm::codecs_changed(ui);
    }
}

/// Runs `f` with OpenH264's view model, then shows the result.
fn with_vm(f: impl FnOnce(&mut OpenH264Vm, &Rc<Ui>)) {
    with_ui(|ui| {
        f(&mut ui.openh264.borrow_mut(), ui);
        refresh(ui);
    });
}

/// Connects the callbacks and shows the state.
pub fn bind(ui: &Rc<Ui>) {
    let state = ui.window.global::<OpenH264State>();
    state.on_enabled_changed(|on| {
        with_vm(|_, ui| {
            ui.ctx.settings.borrow_mut().use_openh264 = on;
            save_settings(ui);
        })
    });
    state.on_download(|| with_vm(|vm, ui| vm.download(ui)));
    state.on_cancel(|| with_vm(|vm, _| vm.cancel()));
    state.on_remove(|| with_vm(|vm, _| vm.remove()));
    state.on_metered_allow(|| {
        with_vm(|vm, _| vm.answer_metered(true));
        with_ui(|ui| ui.window.invoke_focus_shortcuts());
    });
    state.on_metered_decline(|| {
        with_vm(|vm, _| vm.answer_metered(false));
        with_ui(|ui| ui.window.invoke_focus_shortcuts());
    });
    refresh(ui);
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    const BYTES: u64 = 628_667;

    fn file() -> Library {
        Library::File(PathBuf::from("libopenh264-2.7.0-linux64.8.so"))
    }

    #[test]
    fn not_downloaded_it_offers_the_download_with_its_size() {
        let v = view(
            Some(ModelStatus::Missing { failure: None }),
            BYTES,
            true,
            None,
            false,
        );
        assert_eq!(OpenH264Status::Missing, v.status);
        assert_eq!("629 kB", v.size);
        assert_eq!("H.264 exports need it on this computer.", v.detail);
        // With a GPU that encodes H.264, nothing needs it.
        let v = view(
            Some(ModelStatus::Missing { failure: None }),
            BYTES,
            true,
            None,
            true,
        );
        assert_eq!(
            "This GPU encodes H.264, so exports don't need it.",
            v.detail
        );
        // The system's OpenH264 is used meanwhile.
        let v = view(
            Some(ModelStatus::Missing { failure: None }),
            BYTES,
            true,
            Some(&Library::System),
            false,
        );
        assert_eq!(
            "Clipra uses the OpenH264 installed on this computer.",
            v.detail
        );
    }

    #[test]
    fn a_download_shows_its_progress_and_failures() {
        let v = view(
            Some(ModelStatus::Downloading {
                bytes: 314_333,
                total: BYTES,
            }),
            BYTES,
            true,
            None,
            false,
        );
        assert_eq!(OpenH264Status::Downloading, v.status);
        assert_eq!("49% of 629 kB", v.detail);
        assert!((v.progress - 0.5).abs() < 0.01);
        let waiting = view(
            Some(ModelStatus::Waiting {
                metered: true,
                bytes: 0,
            }),
            BYTES,
            true,
            None,
            false,
        );
        assert_eq!(OpenH264Status::Downloading, waiting.status);
        assert_eq!("Waiting for an unmetered connection", waiting.detail);
        let failed = view(
            Some(ModelStatus::Missing {
                failure: Some(DownloadFailure::Corrupt),
            }),
            BYTES,
            true,
            None,
            false,
        );
        assert_eq!(OpenH264Status::Failed, failed.status);
        assert_eq!("Download failed its check", failed.detail);
    }

    /// Downloaded, it says whether Clipra uses it: off, the file stays and is never used.
    #[test]
    fn downloaded_it_follows_the_switch() {
        let on = view(
            Some(ModelStatus::Installed { bytes: 1_701_040 }),
            BYTES,
            true,
            Some(&file()),
            false,
        );
        assert_eq!(OpenH264Status::Downloaded, on.status);
        assert_eq!("1.7 MB", on.size);
        assert_eq!("Clipra uses it for H.264 when the GPU can't.", on.detail);
        let off = view(
            Some(ModelStatus::Installed { bytes: 1_701_040 }),
            BYTES,
            false,
            None,
            false,
        );
        assert_eq!(OpenH264Status::Downloaded, off.status);
        assert_eq!("Off: Clipra doesn't use OpenH264.", off.detail);
        let broken = view(
            Some(ModelStatus::Installed { bytes: 1_701_040 }),
            BYTES,
            true,
            None,
            false,
        );
        assert_eq!("It doesn't open on this computer.", broken.detail);
    }

    #[test]
    fn without_a_download_for_this_system_none_is_offered() {
        let v = view(None, 0, true, None, false);
        assert_eq!(OpenH264Status::NotOffered, v.status);
        assert!(v.size.is_empty());
    }
}

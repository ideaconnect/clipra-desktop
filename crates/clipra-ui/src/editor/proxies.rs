//! Proxies (ADR 0004, point 8): 1080p copies of the videos the GPU can't decode in real time
//! (Auto), or of every video above 1080p (Always), made in the background when a project opens
//! or gets media. The preview plays them; the export always reads the originals.

use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use clipra_engine::jobs::Priority;
use clipra_engine::proxy::{PROXY_SHORT_SIDE, ProxyMode, make_proxy, needs_proxy};
use clipra_engine::resolver::DesktopResolver;
use clipra_media::{Demuxer, StreamKind};
use clipra_model::MediaKind;

use super::{EditorVm, with_editor};
use crate::app::{Ui, post};
use crate::labels::Proxies;

/// What a check of one video found.
enum Outcome {
    /// It plays from its original.
    NotNeeded,
    /// Its proxy is made.
    Made,
    Failed(String),
}

impl EditorVm {
    /// Makes the proxies the project's videos need, each checked once while the project is
    /// open, once its original is there. A check that was stopped (its project closed) is made
    /// again as it ends, by the project open then; one whose original was gone by the time it
    /// failed, at the next edit.
    pub(crate) fn request_proxies(&mut self, ui: &Rc<Ui>) {
        let mode = ui.ctx.settings.borrow().proxies;
        if mode == ProxyMode::Off {
            return;
        }
        let project = self.project();
        for asset in project.media.iter().filter(|a| a.kind == MediaKind::Video) {
            if self.proxies_checked.contains(&asset.id) {
                continue;
            }
            let out = ui.ctx.cache.proxy(&asset.id);
            let Some(source) = DesktopResolver::original(asset) else {
                continue;
            };
            self.proxies_checked.insert(asset.id.clone());
            if out.is_file() {
                continue;
            }
            self.proxies_making.insert(asset.id.clone());
            let id = asset.id.clone();
            let (gpu, hw, cancel) = (ui.ctx.gpu.clone(), ui.ctx.hw.clone(), self.cancel.clone());
            ui.ctx.jobs.add_then(
                format!("proxy {id}"),
                Priority::Background,
                move || {
                    let outcome = check_and_make(&source, &out, mode, &gpu, hw.as_deref(), &cancel);
                    let again = not_tried(&outcome, &source, cancel.load(Ordering::Relaxed));
                    (outcome, again)
                },
                move |(outcome, again)| {
                    post(move |_| {
                        with_editor(|e, ui| {
                            e.proxies_making.remove(&id);
                            // Asked for again before the copies are, so they wait for the
                            // proxy (#294). The job's key is free by now (`Jobs::add_then`),
                            // so a stopped job can't have the request dropped.
                            if again {
                                e.proxies_checked.remove(&id);
                                e.request_proxies(ui);
                            }
                            match outcome {
                                // Reversed clips' copies (#229) waited for the proxy.
                                Outcome::NotNeeded => e.request_reversed(ui),
                                Outcome::Made => e.changed(ui),
                                Outcome::Failed(why) => {
                                    log::warn!("no proxy for {id}: {why}");
                                    e.request_reversed(ui);
                                }
                            }
                            e.refresh_header(ui);
                        })
                    });
                },
            );
        }
        self.refresh_header(ui);
    }

    /// Whether the preview plays proxies, or they are being made.
    pub(crate) fn proxy_state(&self, ui: &Rc<Ui>) -> Proxies {
        if !self.proxies_making.is_empty() {
            return Proxies::Making;
        }
        if ui.ctx.settings.borrow().proxies == ProxyMode::Off {
            return Proxies::None;
        }
        let project = self.project();
        let in_use = project
            .media
            .iter()
            .any(|a| a.kind == MediaKind::Video && ui.ctx.cache.proxy(&a.id).is_file());
        if in_use {
            Proxies::InUse
        } else {
            Proxies::None
        }
    }
}

/// Whether a check that ended as `outcome` says nothing about its video: it was stopped (its
/// project closed), or its file is gone by now.
fn not_tried(outcome: &Outcome, source: &Path, stopped: bool) -> bool {
    stopped || matches!(outcome, Outcome::Failed(_)) && !source.is_file()
}

/// Makes `source`'s proxy at `out` when `mode` asks for one: under Auto, when the GPU decodes it
/// neither with Vulkan Video nor with VA-API (`HwDevice::decode_support`, asked here, off the UI
/// thread, as it opens VA-API the first time).
fn check_and_make(
    source: &Path,
    out: &Path,
    mode: ProxyMode,
    gpu: &Arc<clipra_gpu::SharedDevice>,
    hw: Option<&clipra_media::HwDevice>,
    cancel: &std::sync::atomic::AtomicBool,
) -> Outcome {
    // Asked again here: another Clipra may have made it since the job was queued (#308).
    if out.is_file() {
        return Outcome::Made;
    }
    let info = match Demuxer::open(source) {
        Ok(demuxer) => match demuxer.best_stream(StreamKind::Video) {
            Some(stream) => demuxer.stream_info(stream),
            None => return Outcome::NotNeeded,
        },
        Err(e) => return Outcome::Failed(e.to_string()),
    };
    let support = hw
        .map(clipra_media::HwDevice::decode_support)
        .unwrap_or_default();
    if !needs_proxy(mode, &info, &support) || cancel.load(Ordering::Relaxed) {
        return Outcome::NotNeeded;
    }
    if let Some(dir) = out.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    match make_proxy(gpu, hw, source, out, PROXY_SHORT_SIDE, cancel) {
        Ok(encoder) => {
            log::info!("made a proxy of {} with {encoder}", source.display());
            Outcome::Made
        }
        Err(e) => Outcome::Failed(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use clipra_gpu::SharedDevice;

    use super::*;

    /// Another Clipra can make the proxy between the question and the job (#308): it isn't made
    /// again, and the original isn't even opened.
    #[test]
    fn a_proxy_that_is_there_by_now_is_not_made_again() {
        let gpu = match SharedDevice::create(SharedDevice::software_allowed_by_env()) {
            Ok(gpu) => Arc::new(gpu),
            Err(e) => return eprintln!("no GPU to test on: {e}"),
        };
        // Any file stands for the proxy; there is no original to make one from.
        let there = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let outcome = check_and_make(
            &there.with_file_name("gone.mp4"),
            &there,
            ProxyMode::Always,
            &gpu,
            None,
            &AtomicBool::new(false),
        );
        assert!(matches!(outcome, Outcome::Made));
    }

    #[test]
    fn a_check_that_was_stopped_or_lost_its_file_is_not_a_try() {
        let there = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let gone = there.with_file_name("gone.mp4");
        let failed = Outcome::Failed("no".into());
        assert!(not_tried(&failed, &gone, false));
        assert!(not_tried(&failed, &there, true));
        assert!(not_tried(&Outcome::NotNeeded, &there, true));
        assert!(!not_tried(&failed, &there, false));
        assert!(!not_tried(&Outcome::Made, &gone, false));
        assert!(!not_tried(&Outcome::NotNeeded, &gone, false));
    }
}

//! The first run (spec section 19; mobile `OnboardingViewModel`): the promise, three
//! highlights, the models to download with their real sizes and the total, and the desktop's
//! first-run checks of the GPU. Start editing hands the chosen models to the downloads; Skip
//! downloads for now chooses none. Either way the first run is done and is not shown again, and
//! "Free software runs on coffee" asks once (`support`).

use std::cell::RefCell;
use std::rc::Rc;

use clipra_gpu::{GpuCaps, VideoCodecOps};
use clipra_media::{DecodeSupport, Picture, choose_decoder};
use clipra_ml::{AiModel, ModelCatalog, ModelStore};
use slint::{ComponentHandle, ModelRc, VecModel};

use crate::app::{Ui, with_ui};
use crate::tr::{tr, trf};
use crate::{FirstRunNotice, ModelChoice, OnboardingState, Screen};

/// One of the models onboarding offers, as in the design: what it is for and its real size.
#[derive(Clone, Debug)]
pub struct Choice {
    pub model: &'static AiModel,
    pub selected: bool,
    /// Already on this computer (a second first run, or models copied in).
    pub installed: bool,
}

/// The models onboarding offers (Onboarding board): Whisper Base and DeepFilterNet 3
/// preselected, Whisper Small optional.
pub fn default_choices(installed: impl Fn(&AiModel) -> bool) -> Vec<Choice> {
    let catalog = ModelCatalog::get();
    [
        &catalog.whisper_base,
        &catalog.deep_filter_net,
        &catalog.whisper_small,
    ]
    .into_iter()
    .map(|model| Choice {
        model,
        selected: model.id != catalog.whisper_small.id,
        installed: installed(model),
    })
    .collect()
}

/// What Start editing downloads, in bytes: the selected models not on the computer yet.
pub fn download_bytes(choices: &[Choice]) -> u64 {
    choices
        .iter()
        .filter(|c| c.selected && !c.installed)
        .map(|c| c.model.download_bytes())
        .sum()
}

/// The line under the choices. Desktop: "asks first on a metered connection" replaces mobile's
/// "over Wi-Fi" (spec section 18).
pub fn total_line(choices: &[Choice], ask_on_metered: bool) -> String {
    let bytes = download_bytes(choices);
    if bytes == 0 {
        return tr("Nothing to download now. Get models any time in AI models.");
    }
    let size = crate::tr::size(bytes);
    if ask_on_metered {
        trf(
            "Downloads {}, asking first on a metered connection. Change this any time in AI models.",
            &[&size],
        )
    } else {
        trf("Downloads {}. Change this any time in AI models.", &[&size])
    }
}

/// The choice's title and detail, as in the design.
fn labels(model: &AiModel) -> (String, String) {
    let catalog = ModelCatalog::get();
    if model.id == catalog.whisper_base.id {
        (tr("Captions"), tr("Whisper Base · good on most computers"))
    } else if model.id == catalog.deep_filter_net.id {
        (tr("Voice cleanup"), "DeepFilterNet 3".to_string())
    } else {
        (tr("More accurate captions"), tr("Whisper Small · slower"))
    }
}

/// What the GPU or its driver lacks that the app needs, and how to fix it (spec section 19):
/// Vulkan 1.3, and hardware decoding of H.264 and HEVC (ADR 0004), with Vulkan Video or VA-API on
/// the same GPU as the decoders choose (#33). `decode` is what the GPU decodes
/// (`HwDevice::decode_support`), `None` when the video device couldn't be made on it at all.
pub fn first_run_notices(caps: &GpuCaps, decode: Option<&DecodeSupport>) -> Vec<(String, String)> {
    let mut notices = Vec::new();
    let (major, minor) = caps.api_version;
    if (major, minor) < (1, 3) {
        notices.push((
            tr("Update your graphics driver"),
            trf(
                "Clipra needs Vulkan 1.3, and this driver offers Vulkan {}.{}. Install the latest driver for your GPU.",
                &[&major, &minor],
            ),
        ));
    }
    let decodes = |op: u32| {
        decode.is_some_and(|d| choose_decoder(Some(op), Picture::Yuv420, d).is_hardware())
    };
    let missing: Vec<&str> = [
        (VideoCodecOps::DECODE_H264, "H.264"),
        (VideoCodecOps::DECODE_H265, "HEVC"),
    ]
    .into_iter()
    .filter(|(op, _)| !decodes(*op))
    .map(|(_, name)| name)
    .collect();
    if !missing.is_empty() {
        let codecs = match missing.as_slice() {
            [one] => (*one).to_string(),
            [first, second] => trf("{} and {}", &[first, second]),
            _ => missing.join(", "),
        };
        notices.push((
            trf("No hardware decoding for {}", &[&codecs]),
            // The Flatpak today is the release's .flatpak bundle (ADR 0006 item 9); name Flathub here once Clipra is listed there (#249).
            tr(
                "These videos decode on the processor, which is slower, and Clipra makes proxies for them. To fix it, install your graphics driver's video codecs (on Fedora, the freeworld Mesa drivers from RPM Fusion), or install the .flatpak file from the release page, which includes them.",
            ),
        ));
    }
    notices
}

thread_local! {
    static CHOICES: RefCell<Vec<Choice>> = const { RefCell::new(Vec::new()) };
}

/// Shows onboarding when the first run has not been done.
pub fn show_first_run(ui: &Rc<Ui>) {
    if ui.ctx.settings.borrow().onboarded {
        return;
    }
    let store = ModelStore::new(ui.ctx.dirs.models());
    CHOICES.set(default_choices(|m| store.is_installed(m)));
    refresh(ui);
    ui.window.set_screen(Screen::Onboarding);
}

fn refresh(ui: &Rc<Ui>) {
    let state = ui.window.global::<OnboardingState>();
    let ask = ui.ctx.settings.borrow().ask_on_metered;
    CHOICES.with_borrow(|choices| {
        let rows: Vec<ModelChoice> = choices
            .iter()
            .map(|c| {
                let (title, detail) = labels(c.model);
                ModelChoice {
                    title: title.into(),
                    detail: detail.into(),
                    size: if c.installed {
                        tr("Installed")
                    } else {
                        crate::tr::size(c.model.download_bytes())
                    }
                    .into(),
                    selected: c.selected,
                    installed: c.installed,
                }
            })
            .collect();
        state.set_choices(ModelRc::new(VecModel::from(rows)));
        state.set_total(total_line(choices, ask).into());
    });
    // Opens VA-API the first time (`HwDevice::vaapi`), once per run.
    let decode = ui.ctx.hw.as_ref().map(|hw| hw.decode_support());
    let notices: Vec<FirstRunNotice> = first_run_notices(&ui.ctx.gpu.caps, decode.as_ref())
        .into_iter()
        .map(|(title, body)| FirstRunNotice {
            title: title.into(),
            body: body.into(),
        })
        .collect();
    state.set_notices(ModelRc::new(VecModel::from(notices)));
}

/// Starts downloading the models chosen on the first run that are not installed yet.
///
/// The AI models' `ModelManager` queues them; the AI models screen shows their progress and
/// asks first on a metered connection.
fn queue_downloads(ui: &Rc<Ui>, models: &[&'static AiModel]) {
    let vm = ui.models.borrow();
    for model in models {
        vm.manager().download(model);
    }
}

/// The Whisper model Auto captions should use after the first run, as mobile does
/// (`OnboardingViewModel`): the most accurate of Small and Base that is selected, whether or
/// not it still needs downloading. `None` when neither was selected, which leaves
/// `caption_model` as it was.
fn caption_model_choice(choices: &[Choice]) -> Option<String> {
    let catalog = ModelCatalog::get();
    [&catalog.whisper_small, &catalog.whisper_base]
        .into_iter()
        .find(|model| choices.iter().any(|c| c.selected && c.model.id == model.id))
        .map(|model| model.id.clone())
}

/// The first run is done: it is saved, Home shows, and "Free software runs on coffee" asks.
/// `caption_model` is what `caption_model_choice` picked on Start, or `None` on Skip or when
/// neither Small nor Base was selected, which leaves `caption_model` as it was.
fn finish(ui: &Rc<Ui>, caption_model: Option<String>) {
    {
        let mut settings = ui.ctx.settings.borrow_mut();
        settings.onboarded = true;
        if let Some(model_id) = caption_model {
            settings.caption_model = Some(model_id);
        }
        if let Err(e) = settings.save(&ui.ctx.dirs.settings_file()) {
            log::warn!("can't save the settings: {e}");
        }
    }
    ui.show_home().ok();
    ui.window.invoke_focus_shortcuts();
    crate::support::ask(ui);
}

/// Connects onboarding's callbacks.
pub fn bind(ui: &Rc<Ui>) {
    let state = ui.window.global::<OnboardingState>();
    state.on_toggle(|index| {
        with_ui(|ui| {
            CHOICES.with_borrow_mut(|choices| {
                if let Some(c) = usize::try_from(index)
                    .ok()
                    .and_then(|i| choices.get_mut(i))
                    .filter(|c| !c.installed)
                {
                    c.selected = !c.selected;
                }
            });
            refresh(ui);
        })
    });
    state.on_start(|| {
        with_ui(|ui| {
            let (downloads, caption_model) = CHOICES.with_borrow(|choices| {
                let downloads: Vec<&'static AiModel> = choices
                    .iter()
                    .filter(|c| c.selected && !c.installed)
                    .map(|c| c.model)
                    .collect();
                (downloads, caption_model_choice(choices))
            });
            if !downloads.is_empty() {
                queue_downloads(ui, &downloads);
            }
            finish(ui, caption_model);
        })
    });
    state.on_skip(|| with_ui(|ui| finish(ui, None)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipra_ml::decimal_size;

    fn caps(api: (u32, u32), video: u32) -> GpuCaps {
        GpuCaps {
            adapter_name: "test".into(),
            driver: "test".into(),
            driver_info: String::new(),
            is_software: false,
            api_version: api,
            video: VideoCodecOps(video),
            encode_extents: clipra_gpu::VideoEncodeExtents::default(),
            render_node: None,
            nv12_dmabuf_modifiers: Vec::new(),
            dmabuf_import: false,
            nv12: true,
            p010: true,
        }
    }

    /// The Onboarding board with the real download sizes: 156 MB for Whisper Base and
    /// DeepFilterNet 3, not the design's 150 (mobile `OnboardingScreenTest`).
    #[test]
    fn onboarding_as_designed() {
        let choices = default_choices(|_| false);
        let ids: Vec<&str> = choices.iter().map(|c| c.model.id.as_str()).collect();
        assert_eq!(ids, ["whisper-base", "deepfilternet3", "whisper-small"]);
        assert_eq!(
            choices.iter().map(|c| c.selected).collect::<Vec<_>>(),
            [true, true, false]
        );
        // 147,951,465 + 7,983,136 bytes; Small alone is 487,601,967.
        let sizes: Vec<String> = choices
            .iter()
            .map(|c| decimal_size(c.model.download_bytes()))
            .collect();
        assert_eq!(sizes, ["148 MB", "8.0 MB", "488 MB"]);
        assert_eq!(
            total_line(&choices, false),
            "Downloads 156 MB. Change this any time in AI models."
        );
        assert_eq!(
            total_line(&choices, true),
            "Downloads 156 MB, asking first on a metered connection. Change this any time in AI models."
        );
    }

    #[test]
    fn the_total_follows_the_choices() {
        let mut choices = default_choices(|_| false);
        choices[2].selected = true;
        assert_eq!(
            total_line(&choices, false),
            "Downloads 644 MB. Change this any time in AI models."
        );
        for c in &mut choices {
            c.selected = !c.selected;
        }
        choices[2].selected = false;
        assert_eq!(
            total_line(&choices, true),
            "Nothing to download now. Get models any time in AI models."
        );
    }

    #[test]
    fn installed_models_are_not_downloaded_again() {
        let catalog = ModelCatalog::get();
        let choices = default_choices(|m| m.id == catalog.whisper_base.id);
        assert_eq!(
            download_bytes(&choices),
            catalog.deep_filter_net.download_bytes()
        );
        assert_eq!(
            total_line(&choices, false),
            "Downloads 8.0 MB. Change this any time in AI models."
        );
    }

    /// What a GPU whose caps are `caps` decodes with Vulkan Video, and VA-API decoding `vaapi`
    /// (at 8 bits).
    fn decoding(caps: &GpuCaps, vaapi: u32) -> DecodeSupport {
        DecodeSupport {
            vulkan: caps.video,
            vaapi: clipra_media::VaapiDecode {
                eight_bit: VideoCodecOps(vaapi),
                ten_bit: VideoCodecOps(0),
            },
        }
    }

    #[test]
    fn a_gpu_with_everything_needs_no_notice() {
        let all = VideoCodecOps::DECODE_H264 | VideoCodecOps::DECODE_H265;
        let gpu = caps((1, 4), all);
        assert!(first_run_notices(&gpu, Some(&decoding(&gpu, 0))).is_empty());
    }

    #[test]
    fn missing_decoders_are_named() {
        let gpu = caps((1, 3), VideoCodecOps::DECODE_H264);
        let notices = first_run_notices(&gpu, Some(&decoding(&gpu, 0)));
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].0, "No hardware decoding for HEVC");

        let both = VideoCodecOps::DECODE_H264 | VideoCodecOps::DECODE_H265;
        let no_video_device = first_run_notices(&caps((1, 3), both), None);
        assert_eq!(
            no_video_device[0].0,
            "No hardware decoding for H.264 and HEVC"
        );
    }

    /// #33: VA-API decoding on the same GPU counts as hardware decoding, alone or beside Vulkan
    /// Video; what neither decodes is named, with the same advice.
    #[test]
    fn vaapi_decoding_counts_as_hardware() {
        let (h264, hevc) = (VideoCodecOps::DECODE_H264, VideoCodecOps::DECODE_H265);
        let none = caps((1, 3), 0);
        assert!(first_run_notices(&none, Some(&decoding(&none, h264 | hevc))).is_empty());
        let vulkan_h264 = caps((1, 3), h264);
        assert!(first_run_notices(&vulkan_h264, Some(&decoding(&vulkan_h264, hevc))).is_empty());

        let notices = first_run_notices(&none, Some(&decoding(&none, h264)));
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].0, "No hardware decoding for HEVC");
        assert!(
            notices[0]
                .1
                .starts_with("These videos decode on the processor")
        );
        // VA-API decoding 10-bit HEVC only doesn't make HEVC hardware-decoded.
        let ten_bit_only = DecodeSupport {
            vaapi: clipra_media::VaapiDecode {
                eight_bit: VideoCodecOps(h264),
                ten_bit: VideoCodecOps(hevc),
            },
            ..decoding(&none, 0)
        };
        assert_eq!(
            first_run_notices(&none, Some(&ten_bit_only))[0].0,
            "No hardware decoding for HEVC"
        );
        // Without the video device nothing decodes on the GPU, whatever it lists.
        assert_eq!(
            first_run_notices(&vulkan_h264, None)[0].0,
            "No hardware decoding for H.264 and HEVC"
        );
    }

    /// #249: the decoding notice names a Flatpak that exists, the release's .flatpak file, in
    /// English and Polish. Clipra is not on Flathub.
    #[test]
    fn the_decoding_notice_names_the_release_flatpak() {
        const EN: &str = "These videos decode on the processor, which is slower, and Clipra makes proxies for them. To fix it, install your graphics driver's video codecs (on Fedora, the freeworld Mesa drivers from RPM Fusion), or install the .flatpak file from the release page, which includes them.";
        const PL: &str = "Takie filmy dekoduje procesor, co jest wolniejsze, a Clipra tworzy dla nich proxy. Aby to naprawić, zainstaluj kodeki wideo sterownika grafiki (w Fedorze sterowniki Mesa freeworld z RPM Fusion) albo zainstaluj plik .flatpak ze strony wydania, który je zawiera.";
        let none = caps((1, 3), 0);
        let body = || first_run_notices(&none, None).remove(0).1;
        assert_eq!(body(), EN);
        assert_eq!(crate::tr::in_polish(body), PL);
    }

    #[test]
    fn an_old_driver_is_named() {
        let all = VideoCodecOps::DECODE_H264 | VideoCodecOps::DECODE_H265;
        let gpu = caps((1, 2), all);
        let notices = first_run_notices(&gpu, Some(&decoding(&gpu, 0)));
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].0, "Update your graphics driver");
        assert!(notices[0].1.contains("Vulkan 1.2"));
    }

    #[test]
    fn small_selected_becomes_the_caption_model() {
        let catalog = ModelCatalog::get();
        let mut choices = default_choices(|_| false);
        choices[2].selected = true;
        assert_eq!(
            caption_model_choice(&choices),
            Some(catalog.whisper_small.id.clone())
        );
    }

    /// A selected model counts whether or not it is installed, as on mobile: Base installed
    /// before the first run stays selected and becomes the caption model.
    #[test]
    fn installed_base_becomes_the_caption_model() {
        let catalog = ModelCatalog::get();
        let choices = default_choices(|m| m.id == catalog.whisper_base.id);
        assert_eq!(
            caption_model_choice(&choices),
            Some(catalog.whisper_base.id.clone())
        );
    }

    #[test]
    fn base_without_small_becomes_the_caption_model() {
        let catalog = ModelCatalog::get();
        let choices = default_choices(|_| false);
        assert_eq!(
            caption_model_choice(&choices),
            Some(catalog.whisper_base.id.clone())
        );
    }

    #[test]
    fn neither_selected_leaves_the_caption_model_unchanged() {
        let mut choices = default_choices(|_| false);
        choices[0].selected = false;
        assert_eq!(caption_model_choice(&choices), None);
    }
}

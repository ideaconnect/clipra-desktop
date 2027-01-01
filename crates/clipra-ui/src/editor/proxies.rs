//! Proxies (ADR 0004, point 8): 1080p copies of the videos the GPU can't decode in real time
//! (Auto), or of every video above 1080p (Always), made in the background when a project opens
//! or gets media. The preview plays them; the export always reads the originals.

use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use clipra_engine::cache::MediaCache;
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
            let Some(source) = DesktopResolver::original(asset) else {
                continue;
            };
            self.proxies_checked.insert(asset.id.clone());
            if ui.ctx.cache.proxy(&asset.id).is_file() {
                continue;
            }
            self.proxies_making.insert(asset.id.clone());
            let id = asset.id.clone();
            let (gpu, hw, cancel) = (ui.ctx.gpu.clone(), ui.ctx.hw.clone(), self.cancel.clone());
            let (cache, media_id) = (ui.ctx.cache.clone(), id.clone());
            ui.ctx.jobs.add_then(
                format!("proxy {id}"),
                Priority::Background,
                move || {
                    let video = (source.as_path(), media_id.as_str());
                    let outcome = check_and_make(video, &cache, mode, &gpu, hw.as_deref(), &cancel);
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
            .any(|a| ui.ctx.cache.proxy_of(a).is_some());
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

/// Makes the proxy of `source`, the original of `media_id`, when `mode` asks for one: under Auto,
/// when the GPU decodes it neither with Vulkan Video nor with VA-API (`HwDevice::decode_support`,
/// asked here, off the UI thread, as it opens VA-API the first time). Once it is there, the one
/// that 1.1.0 or older made goes (#452).
fn check_and_make(
    (source, media_id): (&Path, &str),
    cache: &MediaCache,
    mode: ProxyMode,
    gpu: &Arc<clipra_gpu::SharedDevice>,
    hw: Option<&clipra_media::HwDevice>,
    cancel: &std::sync::atomic::AtomicBool,
) -> Outcome {
    let out = cache.proxy(media_id);
    // Asked again here: another Clipra may have made it since the job was queued (#308).
    if out.is_file() {
        cache.remove_old_proxy(media_id);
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
    match make_proxy(gpu, hw, source, &out, PROXY_SHORT_SIDE, cancel) {
        Ok(encoder) => {
            log::info!("made a proxy of {} with {encoder}", source.display());
            cache.remove_old_proxy(media_id);
            Outcome::Made
        }
        Err(e) => Outcome::Failed(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::AtomicBool;

    use clipra_gpu::SharedDevice;
    use clipra_media::{VideoCodecKind, VideoEncoder};

    use super::*;

    /// A media cache with the proxy that 1.1.0 made of the media "m", and that proxy.
    fn cache_of_1_1_0() -> (MediaCache, PathBuf) {
        let name = format!("clipra-proxies-{}", clipra_engine::library::new_id());
        let cache = MediaCache::new(std::env::temp_dir().join(name));
        let old = cache.root().join("proxies").join("m.mp4");
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        std::fs::write(&old, "old").unwrap();
        (cache, old)
    }

    /// [`check_and_make`] for the media "m" at `source`, which the GPU can't decode; `None`, with a
    /// message, without a GPU.
    fn checked(source: &Path, cache: &MediaCache, mode: ProxyMode) -> Option<Outcome> {
        let gpu = match SharedDevice::create(SharedDevice::software_allowed_by_env()) {
            Ok(gpu) => Arc::new(gpu),
            Err(e) => {
                eprintln!("no GPU to test on: {e}");
                return None;
            }
        };
        let go = AtomicBool::new(false);
        Some(check_and_make((source, "m"), cache, mode, &gpu, None, &go))
    }

    /// Another Clipra can make the proxy between the question and the job (#308): it isn't made
    /// again, and the original isn't even opened. The one of 1.1.0 goes all the same (#452).
    #[test]
    fn a_proxy_that_is_there_by_now_is_not_made_again() {
        let (cache, old) = cache_of_1_1_0();
        // Any file stands for the proxy; there is no original to make one from.
        std::fs::write(cache.proxy("m"), "new").unwrap();
        let outcome = checked(&cache.root().join("gone"), &cache, ProxyMode::Always);
        if let Some(outcome) = outcome {
            assert!(matches!(outcome, Outcome::Made));
            assert_eq!(std::fs::read(cache.proxy("m")).unwrap(), b"new");
            assert!(!old.exists());
        }
        cache.clear().unwrap();
    }

    /// The proxy of 1.1.0 goes once the new one is made (#452), and not before: it is all there is
    /// of a video whose original goes away.
    #[test]
    fn the_old_proxy_goes_once_the_new_one_is_made() {
        let (cache, old) = cache_of_1_1_0();
        let media = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/media");
        let video = media.join("small-h264.mp4");
        let Some(outcome) = checked(&media.join("gone.mp4"), &cache, ProxyMode::Auto) else {
            return cache.clear().unwrap();
        };
        assert!(matches!(outcome, Outcome::Failed(_)));
        assert!(old.exists(), "no new one could be made");
        let outcome = checked(&video, &cache, ProxyMode::Always);
        assert!(matches!(outcome, Some(Outcome::NotNeeded)));
        assert!(old.exists(), "no new one is needed");

        if VideoEncoder::available(VideoCodecKind::H264, None).is_empty() {
            eprintln!("no H.264 encoder here");
        } else {
            let outcome = checked(&video, &cache, ProxyMode::Auto);
            assert!(matches!(outcome, Some(Outcome::Made)));
            assert!(cache.proxy("m").is_file());
            assert!(!old.exists());
        }
        cache.clear().unwrap();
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

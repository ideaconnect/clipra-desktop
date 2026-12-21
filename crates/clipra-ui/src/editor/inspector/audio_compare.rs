//! The Audio tab's compare card (#18; spec section 11, the TabletAudio board; mobile
//! `CompareCard`, `Readout`, `levels` and `levelsAfter` in `AudioScreen.kt`, and
//! `AudioViewModel.measure` and `loadCleanedWaveform`): Before is the clip's stretch of its media
//! as recorded, After what plays and exports: the cleaned or noise-reduced voice once it is
//! ready, with the volume, the fades and normalization. Each shows its waveform and its loudness
//! and true peak.
//!
//! When the tab shows a clip with sound, the editor measures what the card needs: the original's
//! stretch and, while a cleaned or gated file is ready, that file's stretch too, whether Normalize
//! is on or off. A measurement belongs to the file and the stretch it was taken of, so after a
//! trim, a new cleanup or a new noise reduction the card says "Measuring…" until the new one is
//! in (mobile keeps the last numbers meanwhile; here the file switches when the cleanup lands).
//! The measurements stay in the inspector, by clip: measuring for the card writes nothing to the
//! project and makes no undo step. Normalize's own write (a stale stored measurement, `audio_tab`)
//! reads them too, so one file is never measured twice.

use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use clipra_engine::cache::{self, MediaCache, Waveform};
use clipra_engine::jobs::Priority;
use clipra_engine::render::ClipGain;
use clipra_engine::resolver::DesktopResolver;
use clipra_engine::voice_cleaner::played;
use clipra_engine::{sound_analysis, sound_prep};
use clipra_model::{AudioSettings, Clip, ClipType, LoudnessTargets, MediaAsset, Project};
use slint::{ComponentHandle, ModelRc, VecModel};

use super::EditorVm;
use crate::app::{Ui, post};
use crate::editor::with_editor;
use crate::tr::{decimal, tr, trf};
use crate::{CompareSideView, InspectorState, InspectorTab};

/// One bar every 4.8 px (mobile 4.8 dp).
const BAR_STEP: f32 = 4.8;
/// Bars a tenth of the loudest (20 dB down) or quieter read as pauses (mobile `QUIET`).
const QUIET: f32 = 0.1;

/// The limiter's ceiling as a level, -1 dBTP (mobile `PEAK_CEILING`).
fn peak_ceiling() -> f32 {
    10f32.powf(LoudnessTargets::PEAK_CEILING_DB / 20.0)
}

/// A file and the stretch of it, in its own time, that a measurement is of.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Stretch {
    pub(super) path: PathBuf,
    pub(super) from_us: i64,
    pub(super) to_us: i64,
}

/// A stretch's integrated loudness in LUFS and true peak in dBTP (mobile `Loudness.Measurement`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Measurement {
    pub(super) lufs: f32,
    pub(super) true_peak_db: f32,
}

/// A readout's numbers: integrated loudness in LUFS and true peak in dBTP (mobile `Levels`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Levels {
    pub(super) lufs: f32,
    pub(super) peak_db: f32,
}

/// Before's numbers: the media as measured (mobile `levels`).
pub(super) fn levels(measured: Measurement) -> Levels {
    Levels {
        lufs: measured.lufs,
        peak_db: measured.true_peak_db,
    }
}

/// The clip's loudness as exported (mobile `levelsAfter`): its volume and normalization move
/// the measured levels, and with a loudness target the limiter holds the peak at the ceiling.
/// `None` when muted or unmeasured.
pub(super) fn levels_after(measured: Option<Measurement>, audio: &AudioSettings) -> Option<Levels> {
    let measured = measured?;
    if audio.volume <= 0.0 {
        return None;
    }
    // Kotlin's `log10(Float)` works in double.
    let gain = 20.0 * (audio.volume as f64).log10() as f32 + audio.normalize_db();
    let peak = measured.true_peak_db + gain;
    let limited = if audio.loudness_target.is_some() {
        peak.min(LoudnessTargets::PEAK_CEILING_DB)
    } else {
        peak
    };
    Some(Levels {
        lufs: measured.lufs + gain,
        peak_db: limited,
    })
}

/// What one side of the card reads: "-14.0 LUFS" over "peak -1.0 dBTP", or a note instead.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Readout {
    pub(super) lufs: String,
    pub(super) peak: String,
    pub(super) note: String,
}

/// `levels` as the readout shows them, with the language's decimal separator; without them,
/// "Measuring…" while the measurement they need runs, else "No sound" (mobile `Readout`).
pub(super) fn readout(levels: Option<Levels>, measuring: bool) -> Readout {
    match levels {
        Some(levels) => Readout {
            lufs: trf("{} LUFS", &[&decimal(levels.lufs as f64, 1)]),
            peak: trf("peak {} dBTP", &[&decimal(levels.peak_db as f64, 1)]),
            note: String::new(),
        },
        None => Readout {
            note: if measuring {
                tr("Measuring…")
            } else {
                tr("No sound")
            },
            ..Readout::default()
        },
    }
}

/// The measurements the card has, by clip, each with the stretch it is of.
#[derive(Default)]
pub(super) struct Measured(HashMap<String, Vec<(Stretch, Option<Measurement>)>>);

impl Measured {
    /// `clip_id`'s measurement of `stretch`: `None` while there is none, `Some(None)` when the
    /// stretch has no sound (or could not be read).
    pub(super) fn of(&self, clip_id: &str, stretch: &Stretch) -> Option<Option<Measurement>> {
        self.0
            .get(clip_id)?
            .iter()
            .find(|(s, _)| s == stretch)
            .map(|(_, m)| *m)
    }

    /// Takes `results` for `clip_id` and keeps only the measurements of the stretches it has
    /// `now`: one of another file or stretch is never shown again.
    pub(super) fn keep(
        &mut self,
        clip_id: &str,
        results: Vec<(Stretch, Option<Measurement>)>,
        now: &[&Stretch],
    ) {
        let list = self.0.entry(clip_id.to_string()).or_default();
        for (stretch, measurement) in results {
            list.retain(|(s, _)| *s != stretch);
            list.push((stretch, measurement));
        }
        list.retain(|(s, _)| now.contains(&s));
        if list.is_empty() {
            self.0.remove(clip_id);
        }
    }
}

/// One side of the card's readout for `clip_id`: the measurement of `stretch` (`None`: the
/// clip has no such sound), as Before shows it (`after` is `None`) or After with the clip's
/// shown sound settings; until it is in, "Measuring…" while the clip is being measured (`busy`).
pub(super) fn side_readout(
    measured: &Measured,
    clip_id: &str,
    stretch: Option<&Stretch>,
    after: Option<&AudioSettings>,
    busy: bool,
) -> Readout {
    let known = stretch.and_then(|s| measured.of(clip_id, s));
    let measurement = known.flatten();
    let shown = match after {
        Some(audio) => levels_after(measurement, audio),
        None => measurement.map(levels),
    };
    readout(shown, busy && stretch.is_some() && known.is_none())
}

/// `clip`'s media when it has sound (mobile: a video without sound is never measured).
pub(super) fn sound_asset<'a>(project: &'a Project, clip: &Clip) -> Option<&'a MediaAsset> {
    let asset = project.asset(&clip.source.as_ref()?.media_id)?;
    (asset.has_audio || clip.r#type == ClipType::Audio).then_some(asset)
}

/// The stretches the card measures of `clip`: its media's own (Before), and what it plays
/// (After): the cleaned or gated voice once ready, else the same as Before. `None` each without
/// sound or a file.
pub(super) fn stretches(
    project: &Project,
    clip: &Clip,
    cache: &MediaCache,
) -> (Option<Stretch>, Option<Stretch>) {
    let recorded = clip.source.as_ref().and_then(|source| {
        let path = DesktopResolver::original(sound_asset(project, clip)?)?;
        Some(Stretch {
            path,
            from_us: source.in_point_us,
            to_us: source.out_point_us,
        })
    });
    let played =
        sound_prep::what_plays(project, clip, cache).map(|(path, from_us, to_us)| Stretch {
            path,
            from_us,
            to_us,
        });
    (recorded, played)
}

/// The file `media_id` plays with `audio`'s voice cleanup or noise reduction, once it is ready
/// (the gated one with noise reduction on): what After's waveform is made from.
pub(super) fn played_voice(
    cache: &MediaCache,
    media_id: &str,
    audio: &AudioSettings,
) -> Option<PathBuf> {
    played(cache, media_id, audio.voice_cleanup, audio.noise_reduction)
}

/// After's waveform while voice cleanup or noise reduction is on (mobile `loadCleanedWaveform`):
/// the one of the file the clip plays (`played_voice`), made once next to it (mobile
/// `voiceWaveform`); `None` while that file is not ready. Never `cache::waveform(cache,
/// media_id, …)`: that reads the media's own peaks first and would hand back the original's.
pub(super) fn cleaned_waveform(
    cache: &MediaCache,
    media_id: &str,
    audio: &AudioSettings,
) -> Option<Waveform> {
    let mix = played_voice(cache, media_id, audio)?;
    cache::voice_waveform(&mix)
        .map_err(|e| log::warn!("no waveform for {}: {e}", mix.display()))
        .ok()
        .flatten()
}

/// The waveform After draws (mobile `cleaned ?: waveform`): the played voice's while voice
/// cleanup or noise reduction is on and its waveform is made, else the media's own.
pub(super) fn after_wave<'a>(
    audio: &AudioSettings,
    media: Option<&'a Waveform>,
    cleaned: Option<&'a Waveform>,
) -> Option<&'a Waveform> {
    let processed = audio.voice_cleanup.is_some() || audio.noise_reduction.is_some();
    cleaned.filter(|_| processed).or(media)
}

/// The card's bars across `width` px, one per 4.8 px (mobile `CompareCard`'s canvas). Each is
/// the loudest of `wave` over the media the clip plays under it, at its speed. After (`after`
/// is the clip's sound settings) multiplies each by the clip's level there (volume and fades,
/// `ClipGain`) and the normalize gain, and caps it at the -1 dBTP ceiling while a target is set.
pub(super) fn bars(
    clip: &Clip,
    wave: Option<&Waveform>,
    after: Option<&AudioSettings>,
    width: f32,
) -> Vec<f32> {
    if width <= 0.0 {
        return Vec::new();
    }
    let count = (width / BAR_STEP) as usize;
    let clip_us_per_px = clip.duration_us as f32 / width;
    let gain =
        after.map(|a| ClipGain::new(a.volume, a.fade_in_us, a.fade_out_us, clip.duration_us));
    let normalize = after.map_or(1.0, |a| 10f32.powf(a.normalize_db() / 20.0));
    let ceiling = if after.is_some_and(|a| a.loudness_target.is_some()) {
        peak_ceiling()
    } else {
        f32::MAX
    };
    (0..count)
        .map(|bar| {
            let x = bar as f32 * BAR_STEP;
            let at = (x * clip_us_per_px) as i64;
            // The media under this bar, at the clip's speed (#22).
            let peak = clip
                .media_range_of(at, ((x + BAR_STEP) * clip_us_per_px) as i64)
                .zip(wave)
                .map_or(0.0, |(media, wave)| {
                    wave.peak_between(*media.start(), *media.end())
                });
            match &gain {
                Some(gain) => (peak * gain.gain_at(at) * normalize).min(ceiling),
                None => peak,
            }
        })
        .collect()
}

/// Bars at or under this level are dimmed: a tenth of the loudest.
pub(super) fn quiet_level(bars: &[f32]) -> f32 {
    bars.iter().copied().fold(0.0, f32::max) * QUIET
}

fn side_view(bars: Vec<f32>, readout: Readout) -> CompareSideView {
    CompareSideView {
        quiet: quiet_level(&bars),
        bars: ModelRc::new(VecModel::from(bars)),
        lufs: readout.lufs.into(),
        peak: readout.peak.into(),
        note: readout.note.into(),
    }
}

/// What the card keeps between refreshes.
#[derive(Default)]
pub(super) struct CompareVm {
    /// The measurements of the clips' stretches.
    pub(super) measured: Measured,
    /// The waveforms of played voices by file (`None`: no sound in it).
    waves: HashMap<PathBuf, Option<Arc<Waveform>>>,
    /// The bars' width, once Slint laid the card out.
    width: f32,
    /// Counts the measuring jobs, so each has a key of its own.
    jobs: u64,
}

impl CompareVm {
    /// The key of a new job measuring clip `clip_id`, its own (the jobs pool runs one job per
    /// key).
    pub(super) fn job_key(&mut self, clip_id: &str) -> String {
        self.jobs += 1;
        format!("loudness {clip_id} #{}", self.jobs)
    }
}

impl EditorVm {
    /// Before the Audio tab shows `clip`: asks in the background for what its compare card
    /// needs and does not have: the media's waveform, the played voice's waveform, and the
    /// measurements of its stretches.
    pub(super) fn prepare_compare(&mut self, ui: &Rc<Ui>, clip: &Clip) {
        let project = self.project();
        let Some(asset) = sound_asset(&project, clip) else {
            return;
        };
        self.media_wave(ui, asset);
        self.cleaned_wave(ui, asset, &clip.audio);
        let (recorded, played) = stretches(&project, clip, &ui.ctx.cache);
        let mut needed: Vec<Stretch> = Vec::new();
        let measured = &self.inspector.audio_compare.measured;
        for stretch in [recorded, played].into_iter().flatten() {
            if measured.of(&clip.id, &stretch).is_none() && !needed.contains(&stretch) {
                needed.push(stretch);
            }
        }
        if !needed.is_empty() {
            self.measure(ui, &clip.id, needed);
        }
    }

    /// The waveform of `asset`'s played voice with `audio`, made in the background the first
    /// time it is asked for; `None` until then, and while no cleaned or gated file is ready.
    fn cleaned_wave(
        &mut self,
        ui: &Rc<Ui>,
        asset: &MediaAsset,
        audio: &AudioSettings,
    ) -> Option<Arc<Waveform>> {
        let mix = played_voice(&ui.ctx.cache, &asset.id, audio)?;
        if let Some(wave) = self.inspector.audio_compare.waves.get(&mix) {
            return wave.clone();
        }
        let (cache, id, audio) = (ui.ctx.cache.clone(), asset.id.clone(), audio.clone());
        ui.ctx.jobs.add(
            format!("voice waveform {}", mix.display()),
            Priority::Visible,
            move || {
                let wave = cleaned_waveform(&cache, &id, &audio).map(Arc::new);
                post(move |_| {
                    with_editor(|e, ui| {
                        e.inspector.audio_compare.waves.insert(mix, wave);
                        e.compare_changed(ui);
                    })
                });
            },
        );
        None
    }

    /// Measures `stretches` of clip `clip_id` on a job thread and keeps them for the card, unless
    /// the clip is being measured already (`measuring`, which Normalize shares, as on mobile):
    /// that job's end asks again for what is still missing. Whether a job was started.
    pub(super) fn measure(&mut self, ui: &Rc<Ui>, clip_id: &str, stretches: Vec<Stretch>) -> bool {
        if !self.inspector.measuring.insert(clip_id.to_string()) {
            return false;
        }
        let key = self.inspector.audio_compare.job_key(clip_id);
        let clip_id = clip_id.to_string();
        ui.ctx.jobs.add(key, Priority::Visible, move || {
            let results: Vec<(Stretch, Option<Measurement>)> = stretches
                .into_iter()
                .map(|stretch| {
                    let measured =
                        sound_analysis::loudness(&stretch.path, stretch.from_us, stretch.to_us)
                            .map_err(|e| {
                                log::warn!("can't measure {}: {e}", stretch.path.display())
                            })
                            .ok()
                            .flatten()
                            .map(|(lufs, true_peak_db)| Measurement { lufs, true_peak_db });
                    (stretch, measured)
                })
                .collect();
            post(move |_| {
                with_editor(|e, ui| {
                    e.inspector.measuring.remove(&clip_id);
                    e.keep_measured(ui, &clip_id, results);
                    e.compare_changed(ui);
                })
            });
        });
        true
    }

    /// Keeps `results` of clip `clip_id` for the card, with only the stretches it has now, then
    /// lets Normalize check its stored measurement against them (`restamp`).
    pub(super) fn keep_measured(
        &mut self,
        ui: &Rc<Ui>,
        clip_id: &str,
        results: Vec<(Stretch, Option<Measurement>)>,
    ) {
        let project = self.project();
        let (recorded, played) = project
            .find_clip(clip_id)
            .map_or((None, None), |(_, clip)| {
                stretches(&project, clip, &ui.ctx.cache)
            });
        let now: Vec<&Stretch> = [&recorded, &played].into_iter().flatten().collect();
        self.inspector
            .audio_compare
            .measured
            .keep(clip_id, results, &now);
        self.restamp(ui, clip_id);
    }

    /// Something the card shows came in: the inspector shows it (only the Audio tab's view while
    /// a gesture goes, so its controls stay where they are dragged).
    fn compare_changed(&mut self, ui: &Rc<Ui>) {
        if self.inspector_idle() {
            self.refresh_inspector(ui);
            return;
        }
        let state = ui.window.global::<InspectorState>();
        if state.get_tab() == InspectorTab::Audio
            && let Some((_, clip)) = self.selected_clip()
        {
            state.set_audio(self.audio_view(ui, &clip));
        }
    }

    /// The card was laid out `width` wide: its bars follow.
    pub(super) fn compare_resized(&mut self, ui: &Rc<Ui>, width: f32) {
        if (self.inspector.audio_compare.width - width).abs() < 0.5 {
            return;
        }
        self.inspector.audio_compare.width = width;
        let state = ui.window.global::<InspectorState>();
        if state.get_tab() == InspectorTab::Audio
            && let Some((_, clip)) = self.selected_clip()
        {
            state.set_audio(self.audio_view(ui, &clip));
        }
    }

    /// The card's two sides for `clip`, with its shown sound settings `audio` (a dragged
    /// volume's live value): Before is the media as recorded, After what plays.
    pub(super) fn compare_view(
        &self,
        ui: &Rc<Ui>,
        clip: &Clip,
        audio: &AudioSettings,
    ) -> (CompareSideView, CompareSideView) {
        let project = self.project();
        let asset = sound_asset(&project, clip);
        let (recorded, played) = stretches(&project, clip, &ui.ctx.cache);
        let busy = self.inspector.measuring.contains(&clip.id);
        let measured = &self.inspector.audio_compare.measured;
        let media = asset.and_then(|a| self.waves.get(&a.id).cloned().flatten());
        let cleaned = asset
            .and_then(|a| played_voice(&ui.ctx.cache, &a.id, &clip.audio))
            .and_then(|mix| {
                self.inspector
                    .audio_compare
                    .waves
                    .get(&mix)
                    .cloned()
                    .flatten()
            });
        let width = self.inspector.audio_compare.width;
        let before = side_view(
            bars(clip, media.as_deref(), None, width),
            side_readout(measured, &clip.id, recorded.as_ref(), None, busy),
        );
        let after = side_view(
            bars(
                clip,
                after_wave(audio, media.as_deref(), cleaned.as_deref()),
                Some(audio),
                width,
            ),
            side_readout(measured, &clip.id, played.as_ref(), Some(audio), busy),
        );
        (before, after)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipra_model::{MediaRef, VoiceCleanup};
    use std::path::Path;

    /// `path`'s stretch from `from_us` to `to_us`.
    fn stretch(path: &Path, from_us: i64, to_us: i64) -> Stretch {
        Stretch {
            path: path.to_path_buf(),
            from_us,
            to_us,
        }
    }

    fn measurement(lufs: f32, true_peak_db: f32) -> Measurement {
        Measurement { lufs, true_peak_db }
    }

    fn close(a: f32, b: f32, tolerance: f32) -> bool {
        (a - b).abs() <= tolerance
    }

    /// Mobile `levelsAfterFollowVolumeAndNormalization` (AudioScreenTest.kt), with its numbers.
    #[test]
    fn levels_after_follow_volume_and_normalization() {
        let measured = measurement(-22.8, -3.1);
        let plain = AudioSettings {
            volume: 0.5,
            ..AudioSettings::default()
        };
        let half = levels_after(Some(measured), &plain).unwrap();
        assert!(close(half.lufs, -28.8, 0.05), "{half:?}");
        assert!(close(half.peak_db, -9.1, 0.05), "{half:?}");
        // Normalizing moves loudness to the target; the limiter holds the peak at -1 dBTP.
        let podcast = AudioSettings {
            volume: 1.0,
            loudness_target: Some(LoudnessTargets::PODCAST),
            measured_lufs: Some(-22.8),
            ..plain.clone()
        };
        assert_eq!(
            levels_after(Some(measured), &podcast),
            Some(Levels {
                lufs: -16.0,
                peak_db: -1.0
            })
        );
        let muted = AudioSettings {
            volume: 0.0,
            ..plain.clone()
        };
        assert_eq!(levels_after(Some(measured), &muted), None);
        assert_eq!(levels_after(None, &plain), None);
        // Not normalized, louder: no limiter without a target, so the peak goes over the ceiling.
        let loud = AudioSettings {
            volume: 1.5,
            ..AudioSettings::default()
        };
        let up = levels_after(Some(measured), &loud).unwrap();
        assert!(close(up.lufs, -19.3, 0.05), "{up:?}");
        assert!(close(up.peak_db, 0.4, 0.05), "{up:?}");
        assert!(up.peak_db > LoudnessTargets::PEAK_CEILING_DB);
        assert_eq!(readout(Some(up), false).lufs, "-19.3 LUFS");
        assert_eq!(readout(Some(up), false).peak, "peak 0.4 dBTP");
        // Before is the media as measured.
        assert_eq!(
            levels(measured),
            Levels {
                lufs: -22.8,
                peak_db: -3.1
            }
        );
    }

    fn file(name: &str) -> PathBuf {
        PathBuf::from("/media").join(name)
    }

    /// Mobile `normalizeLoudness` (AudioScreenTest.kt): normalized to Social from -22.8 LUFS and
    /// -3.1 dBTP, After reads the target and the ceiling, Before the clip as measured. In
    /// English and Polish.
    #[test]
    fn the_readout_shows_before_and_after() {
        let social = AudioSettings {
            loudness_target: Some(LoudnessTargets::SOCIAL),
            measured_lufs: Some(-22.8),
            true_peak_db: Some(-3.1),
            ..AudioSettings::default()
        };
        let original = stretch(&file("talk.mp4"), 0, 4_000_000);
        let mut measured = Measured::default();
        measured.keep(
            "c1",
            vec![(original.clone(), Some(measurement(-22.8, -3.1)))],
            &[&original],
        );
        let read = |after: Option<&AudioSettings>| {
            side_readout(&measured, "c1", Some(&original), after, false)
        };
        let after = read(Some(&social));
        assert_eq!(after.lufs, "-14.0 LUFS");
        assert_eq!(after.peak, "peak -1.0 dBTP");
        assert_eq!(after.note, "");
        let before = read(None);
        assert_eq!(before.lufs, "-22.8 LUFS");
        assert_eq!(before.peak, "peak -3.1 dBTP");

        crate::tr::in_polish(|| {
            let after = read(Some(&social));
            assert_eq!(after.lufs, "-14,0 LUFS");
            assert_eq!(after.peak, "szczyt -1,0 dBTP");
            assert_eq!(read(None).lufs, "-22,8 LUFS");
            assert_eq!(readout(None, true).note, "Mierzenie…");
            assert_eq!(readout(None, false).note, "Brak dźwięku");
        });
        // English again outside.
        assert_eq!(read(None).peak, "peak -3.1 dBTP");
    }

    /// Without numbers the readout says why: "Measuring…" while the measurement it needs runs,
    /// "No sound" when muted or silent. A measurement of another stretch or file is not shown.
    #[test]
    fn the_readout_waits_for_its_own_measurement() {
        let audio = AudioSettings::default();
        let original = stretch(&file("talk.mp4"), 0, 4_000_000);
        let mut measured = Measured::default();
        // Nothing measured yet: measuring while the clip is being measured.
        let read =
            |m: &Measured, s: Option<&Stretch>, after, busy| side_readout(m, "c1", s, after, busy);
        assert_eq!(
            read(&measured, Some(&original), None, true).note,
            "Measuring…"
        );
        assert_eq!(
            read(&measured, Some(&original), Some(&audio), true).note,
            "Measuring…"
        );
        // A clip without sound, or a file that has none, has none to measure.
        assert_eq!(read(&measured, None, None, true).note, "No sound");
        measured.keep("c1", vec![(original.clone(), None)], &[&original]);
        assert_eq!(
            read(&measured, Some(&original), None, true).note,
            "No sound"
        );

        measured.keep(
            "c1",
            vec![(original.clone(), Some(measurement(-20.0, -4.0)))],
            &[&original],
        );
        assert_eq!(
            read(&measured, Some(&original), Some(&audio), true).lufs,
            "-20.0 LUFS"
        );
        // Muted: no sound after, whatever was measured.
        let muted = AudioSettings {
            volume: 0.0,
            ..AudioSettings::default()
        };
        assert_eq!(
            read(&measured, Some(&original), Some(&muted), false).note,
            "No sound"
        );
        // Trimmed: the old stretch's numbers are not the new one's.
        let trimmed = stretch(&file("talk.mp4"), 0, 3_000_000);
        let after = read(&measured, Some(&trimmed), Some(&audio), true);
        assert_eq!(
            (after.lufs.as_str(), after.note.as_str()),
            ("", "Measuring…")
        );
        assert_eq!(read(&measured, Some(&trimmed), None, false).lufs, "");
        // Cleaned up: the same stretch of another file is not the original's.
        let cleaned = stretch(&file("talk-RNNoise-70.wav"), 0, 4_000_000);
        let after = read(&measured, Some(&cleaned), Some(&audio), true);
        assert_eq!(
            (after.lufs.as_str(), after.note.as_str()),
            ("", "Measuring…")
        );
        // Once the clip has another stretch, the old one's measurement goes.
        measured.keep(
            "c1",
            vec![(cleaned.clone(), Some(measurement(-23.0, -6.0)))],
            &[&original, &cleaned],
        );
        assert!(measured.of("c1", &original).is_some());
        measured.keep("c1", vec![], &[&trimmed]);
        assert_eq!(measured.of("c1", &original), None);
        assert_eq!(measured.of("c1", &cleaned), None);
        // A clip that is gone keeps nothing.
        measured.keep("c1", vec![(trimmed.clone(), None)], &[]);
        assert!(measured.0.is_empty());
    }

    /// A 4 s clip of media "m" from 10 s.
    fn sample_clip() -> Clip {
        let mut clip = Clip::new("c1", ClipType::Video, 0, 4_000_000);
        clip.source = Some(MediaRef::new("m", 10_000_000, 14_000_000));
        clip
    }

    /// 20 s of media in 20 ms slices: 0.4 from 10 s to 14.1 s, with a loud stretch (1.0) from
    /// 12.06 s to 12.34 s, well inside the clip's sixth bar; loud all around.
    fn sample_wave() -> Waveform {
        Waveform(
            (0..1000)
                .map(|i| match i {
                    603..=617 => 255,
                    500..=705 => 102,
                    _ => 255,
                })
                .collect(),
        )
    }

    #[test]
    fn before_bars_are_the_clips_stretch_of_its_media() {
        let clip = sample_clip();
        let wave = sample_wave();
        // 48 px: ten bars of 4.8 px, 0.4 s of the clip each.
        let before = bars(&clip, Some(&wave), None, 48.0);
        assert_eq!(before.len(), 10);
        // The clip's stretch only: the louder media around it is not drawn.
        for (i, bar) in before.iter().enumerate() {
            let expected = if i == 5 { 1.0 } else { 0.4 };
            assert!(close(*bar, expected, 0.01), "bar {i}: {before:?}");
        }
        assert_eq!(bars(&clip, None, None, 48.0), vec![0.0; 10]);
        assert!(bars(&clip, Some(&wave), None, 0.0).is_empty());
        // At twice the speed the clip plays 8 s of media from 10 s: the loud stretch is under
        // its third bar, and from 14.1 s the media is loud again.
        let mut fast = clip.clone();
        fast.source = Some(MediaRef::new("m", 10_000_000, 18_000_000));
        fast.speed.rate = 2.0;
        let fast_bars = bars(&fast, Some(&wave), None, 48.0);
        assert!(close(fast_bars[0], 0.4, 0.01), "{fast_bars:?}");
        assert!(close(fast_bars[2], 1.0, 0.01), "{fast_bars:?}");
        assert!(close(fast_bars[3], 0.4, 0.01), "{fast_bars:?}");
        assert!(close(fast_bars[7], 1.0, 0.01), "{fast_bars:?}");
        // Quiet bars are a tenth of the loudest or less.
        assert!(close(quiet_level(&before), 0.1, 0.001));
        assert_eq!(quiet_level(&[]), 0.0);
    }

    #[test]
    fn after_bars_follow_the_level_and_normalization() {
        let clip = sample_clip();
        let wave = sample_wave();
        let plain = AudioSettings::default();
        // As recorded, After is Before.
        assert_eq!(
            bars(&clip, Some(&wave), Some(&plain), 48.0),
            bars(&clip, Some(&wave), None, 48.0)
        );
        // Half the volume halves every bar.
        let half = AudioSettings {
            volume: 0.5,
            ..plain.clone()
        };
        let halved = bars(&clip, Some(&wave), Some(&half), 48.0);
        assert!(close(halved[3], 0.2, 0.01), "{halved:?}");
        // A fade in over the first second takes the first bars down, from silence.
        let fading = AudioSettings {
            fade_in_us: 1_000_000,
            ..plain.clone()
        };
        let faded = bars(&clip, Some(&wave), Some(&fading), 48.0);
        assert_eq!(faded[0], 0.0);
        assert!(close(faded[1], 0.4 * 0.4, 0.01), "{faded:?}");
        assert!(faded[1] < faded[2] && faded[2] < faded[3], "{faded:?}");
        assert!(close(faded[3], 0.4, 0.01), "{faded:?}");
        // Normalized up 6 dB (-20 LUFS to Social's -14): every bar about doubles, under the
        // -1 dBTP ceiling.
        let normalized = AudioSettings {
            loudness_target: Some(LoudnessTargets::SOCIAL),
            measured_lufs: Some(-20.0),
            ..plain.clone()
        };
        let up = bars(&clip, Some(&wave), Some(&normalized), 48.0);
        assert!(close(up[3], 0.4 * 10f32.powf(6.0 / 20.0), 0.01), "{up:?}");
        // The loud bar is capped at the ceiling.
        assert!(close(up[5], peak_ceiling(), 1e-6), "{up:?}");
        assert!(close(peak_ceiling(), 0.891, 0.001));
        // Without a target there is no limiter: twice the volume goes past full scale.
        let loud = AudioSettings {
            volume: 2.0,
            ..plain.clone()
        };
        let over = bars(&clip, Some(&wave), Some(&loud), 48.0);
        assert!(close(over[5], 2.0, 0.01), "{over:?}");
        // A target the clip is already at changes nothing but the cap.
        let at_target = AudioSettings {
            volume: 2.0,
            loudness_target: Some(LoudnessTargets::SOCIAL),
            measured_lufs: Some(-14.0),
            ..plain
        };
        let capped = bars(&clip, Some(&wave), Some(&at_target), 48.0);
        assert!(close(capped[3], 0.8, 0.01), "{capped:?}");
        assert!(close(capped[5], peak_ceiling(), 1e-6), "{capped:?}");
    }

    #[test]
    fn after_draws_the_cleaned_voice_while_cleanup_or_noise_reduction_is_on() {
        let media = Waveform(vec![255; 10]);
        let cleaned = Waveform(vec![20; 10]);
        let off = AudioSettings::default();
        let cleanup = AudioSettings {
            voice_cleanup: Some(VoiceCleanup::default()),
            ..AudioSettings::default()
        };
        let noise = AudioSettings {
            noise_reduction: Some(0.4),
            ..AudioSettings::default()
        };
        assert_eq!(
            after_wave(&cleanup, Some(&media), Some(&cleaned)),
            Some(&cleaned)
        );
        assert_eq!(
            after_wave(&noise, Some(&media), Some(&cleaned)),
            Some(&cleaned)
        );
        // Off, the original, even with a cleaned waveform left over.
        assert_eq!(after_wave(&off, Some(&media), Some(&cleaned)), Some(&media));
        // On but not ready yet: the original until it is.
        assert_eq!(after_wave(&cleanup, Some(&media), None), Some(&media));
        assert_eq!(after_wave(&off, None, None), None);
    }

    fn media(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/media")
            .join(name)
    }

    /// After's waveform is made from the file the clip plays: the cleanup's mix, the gated file
    /// with noise reduction on, never the media's own peaks (`cache::waveform` would read them).
    #[test]
    fn the_cleaned_waveform_is_the_played_files() {
        let root = std::env::temp_dir().join(format!(
            "clipra-compare-{}",
            clipra_engine::library::new_id()
        ));
        let cache = MediaCache::new(&root);
        // The media's own peaks: loud all along, 50 slices.
        std::fs::create_dir_all(cache.waveform("m").parent().unwrap()).unwrap();
        std::fs::write(cache.waveform("m"), [255u8; 50]).unwrap();
        let cleanup = VoiceCleanup::default();
        let cleaned = AudioSettings {
            voice_cleanup: Some(cleanup),
            ..AudioSettings::default()
        };
        let gated = AudioSettings {
            noise_reduction: Some(0.4),
            ..cleaned.clone()
        };
        // Nothing ready: no cleaned waveform, After draws the original.
        assert_eq!(cleaned_waveform(&cache, "m", &cleaned), None);
        // The cleanup's mix: a 1 s tone at 1/8 of full scale.
        let mix = cache.voice_mix("m", cleanup);
        std::fs::create_dir_all(mix.parent().unwrap()).unwrap();
        std::fs::copy(media("tone-440-44k.m4a"), &mix).unwrap();
        assert_eq!(played_voice(&cache, "m", &cleaned), Some(mix.clone()));
        let wave = cleaned_waveform(&cache, "m", &cleaned).unwrap();
        assert!(close(wave.peak_at(500_000), 0.125, 0.02), "{wave:?}");
        assert!(MediaCache::voice_waveform(&mix).is_file());
        // Noise reduction on: the gated file (here 42 s of speech), not the mix.
        let gate = cache.voice_gated("m", Some(cleanup), 40);
        std::fs::copy(media("speech-english-16k.wav"), &gate).unwrap();
        assert_eq!(played_voice(&cache, "m", &gated), Some(gate));
        let speech = cleaned_waveform(&cache, "m", &gated).unwrap();
        assert!(speech.0.len() > 1000, "{} slices", speech.0.len());
        assert_ne!(speech, wave);
        // Neither on: the clip plays the original.
        assert_eq!(played_voice(&cache, "m", &AudioSettings::default()), None);
        assert_eq!(
            cleaned_waveform(&cache, "m", &AudioSettings::default()),
            None
        );
        cache.clear().unwrap();
    }
}

//! The sound work behind the editor (spec section 11): AI voice cleanup and noise reduction
//! (#38, #39), the speech ducking needs and the beats of clips with beat markers (#40) are made
//! in the background for the clips that ask for them, and the preview plays them once they are
//! ready (mobile `EditorViewModel`: `voices.requestAll`, `analyzer.requestSpeech`, `loadBeats`).
//! Beat markers show on the timeline clips, and cuts snap to them.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use clipra_engine::sound_analysis::{Beats, cached_beats};
use clipra_engine::voice_cleaner::VoiceCleaner;
use clipra_model::{Clip, MediaAsset, VoiceEngine};

use super::EditorVm;
use crate::app::Ui;

/// How often the background work is looked at.
const CHECK_EVERY: Duration = Duration::from_millis(250);

/// What the editor knows of the sound work.
pub(super) struct SoundWork {
    /// The cache's voice version last seen: it changes when a result is ready.
    version: u64,
    checked: Instant,
    /// The cleanups under way when last looked, with their progress.
    running: HashMap<String, f32>,
    /// Beats by media id, read from the cache once per voice version (`None`: not found yet).
    beats: HashMap<String, Option<Arc<Beats>>>,
    /// The clips whose cleanup switches to DeepFilterNet 3 once its download is in (mobile
    /// `pendingEngine`; several with several selected, #261).
    pub(super) pending_engine: Vec<String>,
    /// Whether the project's sound work was asked for since the editor opened.
    requested: bool,
}

impl SoundWork {
    pub(super) fn new(version: u64) -> Self {
        Self {
            version,
            checked: Instant::now(),
            running: HashMap::new(),
            beats: HashMap::new(),
            pending_engine: Vec::new(),
            requested: false,
        }
    }
}

impl EditorVm {
    /// Starts the background work the project's sound asks for and doesn't have: cleanups and
    /// noise reduction, speech for ducking, beats for beat markers. What is done or under way is
    /// skipped.
    pub(super) fn request_sound(&self, ui: &Rc<Ui>) {
        let project = self.project();
        ui.ctx.voices.request_all(&ui.ctx.jobs, &project);
        ui.ctx.analyzer.request(&ui.ctx.jobs, &project);
    }

    /// Called every tick: when a cleaned voice or an analysis is ready, the preview plays it and
    /// the timeline shows it; while cleanups run, the Audio tab says how far they are.
    pub(super) fn tick_sound(&mut self, ui: &Rc<Ui>) {
        if self.sound.checked.elapsed() < CHECK_EVERY {
            return;
        }
        self.sound.checked = Instant::now();
        if !self.sound.requested {
            self.sound.requested = true;
            self.request_sound(ui);
            // Reversed clips' sound and pictures (#22, #229), once the proxies are asked for.
            self.request_reversed(ui);
        }
        self.check_pending_engine(ui);
        let version = ui.ctx.cache.voice_version();
        if version != self.sound.version {
            self.sound.version = version;
            self.sound.beats.clear();
            self.changed(ui);
            self.remeasure_selected(ui);
        }
        let running = ui.ctx.voices.running();
        if running != self.sound.running {
            self.sound.running = running;
            if self.inspector_idle() {
                self.refresh_inspector(ui);
            }
        }
    }

    /// How far `asset`'s cleanup with `engine` is, while it runs (0 to 1).
    pub(super) fn cleaning(&self, asset: &MediaAsset, engine: VoiceEngine) -> Option<f32> {
        self.sound
            .running
            .get(&VoiceCleaner::key(asset, engine))
            .copied()
    }

    /// How far `asset`'s noise reduction is, while it runs (0 to 1).
    pub(super) fn gating(&self, asset: &MediaAsset) -> Option<f32> {
        self.sound
            .running
            .get(&VoiceCleaner::gate_key(asset))
            .copied()
    }

    /// The beats of `media_id`, once found.
    pub(super) fn media_beats(&mut self, ui: &Rc<Ui>, media_id: &str) -> Option<Arc<Beats>> {
        self.sound
            .beats
            .entry(media_id.to_string())
            .or_insert_with(|| cached_beats(&ui.ctx.cache, media_id).map(Arc::new))
            .clone()
    }

    /// The beats of `media_id` read so far, without reading the cache.
    pub(super) fn known_beats(&self, media_id: &str) -> Option<Arc<Beats>> {
        self.sound.beats.get(media_id).cloned().flatten()
    }

    /// `clip`'s beats on the timeline when it shows beat markers (mobile `loadBeats`): the ones
    /// in the part of its media it plays, where they play.
    pub(super) fn clip_beats_us(&mut self, ui: &Rc<Ui>, clip: &Clip) -> Vec<i64> {
        let Some(media) = clip.source.as_ref().filter(|_| clip.audio.beats) else {
            return Vec::new();
        };
        let Some(beats) = self.media_beats(ui, &media.media_id) else {
            return Vec::new();
        };
        beats
            .times_us
            .iter()
            .filter(|t| (media.in_point_us..=media.out_point_us).contains(t))
            .filter_map(|&t| clip.timeline_at(t))
            .filter(|t| (clip.start_us..=clip.end_us()).contains(t))
            .collect()
    }

    /// `clip`'s beat markers in timeline pixels from its start, at `pixels_per_second`.
    pub(super) fn beats_view(
        &mut self,
        ui: &Rc<Ui>,
        clip: &Clip,
        pixels_per_second: f32,
    ) -> Vec<f32> {
        self.clip_beats_us(ui, clip)
            .into_iter()
            .map(|t| (t - clip.start_us) as f32 / 1e6 * pixels_per_second)
            .collect()
    }

    /// Every beat marker on the timeline, which cuts snap to (mobile `beatsUs`).
    pub(super) fn beat_times(&mut self, ui: &Rc<Ui>) -> Vec<i64> {
        let project = self.project();
        project
            .layers
            .iter()
            .flat_map(|l| &l.clips)
            .flat_map(|clip| self.clip_beats_us(ui, clip))
            .collect()
    }
}

//! The preview player (docs/architecture.md, section 6; roadmap M2-player).
//!
//! The audio clock is the master clock: an audio thread mixes the render timeline's sound ahead
//! into the output device, and the playhead is where the device is. Video follows: each frame,
//! [`Player::render`] asks every visible video clip's [`VideoSource`] for its frame at the
//! playhead (both clips of a transition under way included) and hands them to a [`Compositor`],
//! the [`TimelineCompositor`](crate::timeline_compositor::TimelineCompositor) in the app. Video
//! frames that come late are dropped, never sound. Without a sound device (CI, headless) the
//! clock falls back to wall time.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use clipra_audio::{AudioClock, AudioOutput};
use clipra_gpu::SharedDevice;
use clipra_media::HwDevice;

use crate::audio_mix::PreviewMixer;
use crate::frame_builder::{
    clip_read, first_shown_us, video_clips_at, video_clips_between, video_time_us,
};
use crate::render::live_edits::LiveEdits;
use crate::render::timeline::{RenderClip, RenderTimeline};
use crate::source::{ClipRead, GpuFrameRef, VideoSource};
use crate::timeline_compositor::FrameInput;
use crate::video_import::FrameImporter;

/// How far ahead a clip's decoder is started, so its first frame is ready when it comes on.
const PRELOAD_US: i64 = 1_000_000;
/// Sound queued ahead in the output (latency of a seek or a pause against stutter).
const AUDIO_AHEAD_MS: u32 = 120;
/// One mixing step.
const MIX_FRAMES: usize = 480;

/// Draws one preview frame: the render timeline at `time_us`, with the decoded frame of every
/// visible video clip that has one ready.
pub trait Compositor {
    fn draw(&mut self, request: &FrameRequest<'_>, frames: &mut [(&RenderClip, GpuFrameRef<'_>)]);

    /// A photo that the last frame drawn is missing, as it can't be read: its file, and why
    /// (#444). For the export; the preview goes on without it.
    fn unread_photo(&self) -> Option<(PathBuf, String)> {
        None
    }
}

/// What one preview frame is drawn from and into.
pub struct FrameRequest<'a> {
    pub gpu: &'a SharedDevice,
    pub importer: &'a FrameImporter,
    pub timeline: &'a RenderTimeline,
    pub time_us: i64,
    /// Values of a gesture in progress, which replace the clips' own.
    pub live: Option<&'a LiveEdits>,
    pub target: &'a wgpu::TextureView,
    pub size: (u32, u32),
}

impl FrameRequest<'_> {
    /// What the frame is drawn from, without its target.
    pub fn input(&self) -> FrameInput<'_> {
        FrameInput {
            gpu: self.gpu,
            importer: self.importer,
            timeline: self.timeline,
            time_us: self.time_us,
            live: self.live,
            size: self.size,
        }
    }
}

enum AudioCommand {
    Play,
    Pause,
    Seek(Arc<RenderTimeline>, i64),
}

/// Where the playhead is: on the sound device's clock, or on wall time without one.
#[derive(Clone)]
enum Clock {
    Audio(Arc<AudioClock>),
    Wall(Arc<Mutex<Option<Instant>>>),
}

pub struct Player {
    gpu: Arc<SharedDevice>,
    hw: Option<Arc<HwDevice>>,
    importer: Arc<FrameImporter>,
    timeline: Arc<RenderTimeline>,
    live: Option<Arc<LiveEdits>>,
    sources: HashMap<String, (ClipRead, VideoSource)>,
    playing: bool,
    /// The timeline time the clock started from.
    origin_us: i64,
    paused_at_us: i64,
    clock: Clock,
    audio: Option<(Sender<AudioCommand>, JoinHandle<()>)>,
}

impl Player {
    /// A player of `timeline`. With `sound` it plays on the default output device and follows
    /// its clock; without (tests, CI, no device) it is silent on wall time.
    pub fn new(
        gpu: Arc<SharedDevice>,
        hw: Option<Arc<HwDevice>>,
        importer: Arc<FrameImporter>,
        timeline: Arc<RenderTimeline>,
        sound: bool,
    ) -> Self {
        let output = if sound {
            AudioOutput::open(AUDIO_AHEAD_MS).map_err(|e| e.to_string())
        } else {
            Err("sound is off".to_string())
        };
        let (clock, audio) = match output {
            Ok(output) => {
                let clock = output.clock();
                let (tx, rx) = channel();
                let mixer = PreviewMixer::new(timeline.clone(), 0);
                let thread = std::thread::Builder::new()
                    .name("audio mixer".into())
                    .spawn(move || audio_thread(output, mixer, rx))
                    .expect("start the audio mixer");
                (Clock::Audio(clock), Some((tx, thread)))
            }
            Err(e) => {
                log::warn!("no sound device, the preview runs silent on wall time: {e}");
                (Clock::Wall(Arc::new(Mutex::new(None))), None)
            }
        };
        Self {
            gpu,
            hw,
            importer,
            timeline,
            live: None,
            sources: HashMap::new(),
            playing: false,
            origin_us: 0,
            paused_at_us: 0,
            clock,
            audio,
        }
    }

    /// The playhead, in timeline microseconds.
    pub fn position_us(&self) -> i64 {
        if !self.playing {
            return self.paused_at_us;
        }
        let elapsed = match &self.clock {
            Clock::Audio(c) => c.position_us(),
            Clock::Wall(start) => start
                .lock()
                .unwrap()
                .map_or(0, |s| s.elapsed().as_micros() as i64),
        };
        (self.origin_us + elapsed).min(self.timeline.duration_us)
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }

    /// Whether playback reached the end of the project.
    pub fn at_end(&self) -> bool {
        self.position_us() >= self.timeline.duration_us
    }

    pub fn timeline(&self) -> &Arc<RenderTimeline> {
        &self.timeline
    }

    /// How many pictures the decoders of the clips on screen have put out, shown or not. While
    /// it changes, a frame that is not complete yet is on its way.
    pub fn decoded_frames(&self) -> u64 {
        self.sources
            .values()
            .map(|(_, source)| source.decoded_frames())
            .sum()
    }

    /// A new render timeline after an edit: the playhead stays, sound restarts from it.
    pub fn set_timeline(&mut self, timeline: Arc<RenderTimeline>) {
        let at = self.position_us();
        self.timeline = timeline;
        self.restart_at(at);
    }

    /// Values of a gesture in progress (a drag, a slider) to draw instead of the clips' own,
    /// until the edit lands in a new timeline; `None` when no gesture is going.
    pub fn set_live_edits(&mut self, live: Option<Arc<LiveEdits>>) {
        self.live = live;
    }

    pub fn play(&mut self) {
        if self.playing {
            return;
        }
        let at = if self.at_end() { 0 } else { self.paused_at_us };
        self.playing = true;
        self.restart_at(at);
        self.send(AudioCommand::Play);
        if let Clock::Wall(start) = &self.clock {
            *start.lock().unwrap() = Some(Instant::now());
        }
    }

    pub fn pause(&mut self) {
        if !self.playing {
            return;
        }
        self.paused_at_us = self.position_us();
        self.playing = false;
        self.send(AudioCommand::Pause);
    }

    /// Moves the playhead to `time_us`.
    pub fn seek(&mut self, time_us: i64) {
        let at = time_us.clamp(0, self.timeline.duration_us.max(0));
        self.restart_at(at);
        if !self.playing {
            self.paused_at_us = at;
        }
    }

    fn restart_at(&mut self, at: i64) {
        self.origin_us = at;
        self.paused_at_us = at;
        self.send(AudioCommand::Seek(self.timeline.clone(), at));
        if let Clock::Wall(start) = &self.clock {
            *start.lock().unwrap() = self.playing.then(Instant::now);
        }
        // Decoders jump to the new time.
        let timeline = self.timeline.clone();
        for clip in video_clips_at(&timeline, at) {
            if let Some((_, source)) = self.sources.get(&clip.id)
                && let Some(time) = video_time_us(clip, timeline.frame_rate, at)
            {
                source.seek(time);
            }
        }
    }

    fn send(&self, command: AudioCommand) {
        if let Some((tx, _)) = &self.audio {
            tx.send(command).ok();
        }
    }

    /// Draws the frame at the playhead into `target`.
    ///
    /// Returns whether the frame is complete: every video clip on screen had the picture due at
    /// the time shown, or none better comes, as its file ended or failed. `false` while a decoder
    /// is still on its way there (after opening or seeking), so the caller draws again. Meanwhile
    /// the clip shows the picture from before the jump or one from the way, whichever is nearer
    /// ([`VideoSource::frame_and_final`]), and nothing only when it was not on screen before.
    /// `false` also for a clip whose file can't be opened.
    pub fn render(
        &mut self,
        compositor: &mut dyn Compositor,
        target: &wgpu::TextureView,
        size: (u32, u32),
    ) -> bool {
        let t = self.position_us();
        let timeline = self.timeline.clone();
        self.update_sources(&timeline, t);
        let mut frames: Vec<(&RenderClip, GpuFrameRef<'_>)> = Vec::new();
        let mut complete = true;
        for clip in video_clips_at(&timeline, t) {
            let Some((_, source)) = self.sources.get(&clip.id) else {
                complete = false;
                continue;
            };
            let Some(time) = video_time_us(clip, timeline.frame_rate, t) else {
                continue;
            };
            let (frame, is_final) = source.frame_and_final(time);
            complete &= is_final;
            frames.extend(frame.map(|frame| (clip, frame)));
        }
        let request = FrameRequest {
            gpu: &self.gpu,
            importer: &self.importer,
            timeline: &timeline,
            time_us: t,
            live: self.live.as_deref(),
            target,
            size,
        };
        compositor.draw(&request, &mut frames);
        complete
    }

    /// Opens decoders for the clips on screen or coming within a second (both clips of a
    /// transition among them), closes the rest. A reversed clip (#22) reads its copy laid out
    /// back to front once that is made, and its media back to front until then, its frames kept
    /// for the timeline's frame ([`clip_read`]).
    fn update_sources(&mut self, timeline: &RenderTimeline, t: i64) {
        let horizon = t + if self.playing { PRELOAD_US } else { 0 };
        let frame_side = timeline.width.max(timeline.height).max(1) as u32;
        let wanted: Vec<(&RenderClip, ClipRead)> = video_clips_between(timeline, t, horizon)
            .into_iter()
            .filter_map(|clip| Some((clip, clip_read(clip, frame_side)?)))
            .collect();
        self.sources
            .retain(|id, (read, _)| wanted.iter().any(|(c, r)| &c.id == id && r == read));
        for (clip, read) in wanted {
            if self.sources.contains_key(&clip.id) {
                continue;
            }
            // From where it first shows: now, or its start or its transition's ahead.
            let start = video_time_us(
                clip,
                timeline.frame_rate,
                t.max(first_shown_us(timeline, clip)),
            )
            .unwrap_or(0);
            match VideoSource::open_read(
                &read,
                start,
                self.gpu.clone(),
                self.hw.clone(),
                self.importer.clone(),
            ) {
                Ok(source) => {
                    self.sources.insert(clip.id.clone(), (read, source));
                }
                Err(e) => log::warn!("cannot play {}: {e}", read.path.display()),
            }
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        if let Some((tx, thread)) = self.audio.take() {
            drop(tx);
            thread.join().ok();
        }
    }
}

fn audio_thread(
    mut output: AudioOutput,
    mut mixer: PreviewMixer,
    commands: Receiver<AudioCommand>,
) {
    let mut playing = false;
    loop {
        loop {
            match commands.try_recv() {
                Ok(AudioCommand::Play) => {
                    playing = true;
                    output.play().ok();
                }
                Ok(AudioCommand::Pause) => {
                    playing = false;
                    output.pause().ok();
                }
                Ok(AudioCommand::Seek(timeline, at)) => {
                    output.reset();
                    mixer.seek(timeline, at);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }
        if playing {
            while output.free() >= MIX_FRAMES * clipra_audio::CHANNELS {
                let block = mixer.mix(MIX_FRAMES);
                output.push(&block);
            }
        }
        std::thread::sleep(Duration::from_millis(4));
    }
}

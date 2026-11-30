//! The preview player (docs/architecture.md, section 6; roadmap M2-player).
//!
//! The audio clock is the master clock: an audio thread mixes the render timeline's sound ahead
//! into the output device, and the playhead is where the device is. Video follows: each frame,
//! [`Player::render`] asks every visible video clip's [`VideoSource`] for its frame at the
//! playhead and hands them to a [`Compositor`]. Video frames that come late are dropped, never
//! sound. Without a sound device (CI, headless) the clock falls back to wall time.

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
use crate::render::timeline::{RenderClip, RenderSource, RenderTimeline};
use crate::source::{GpuFrameRef, VideoSource};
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
}

/// What one preview frame is drawn from and into.
pub struct FrameRequest<'a> {
    pub gpu: &'a SharedDevice,
    pub importer: &'a FrameImporter,
    pub timeline: &'a RenderTimeline,
    pub time_us: i64,
    pub target: &'a wgpu::TextureView,
    pub size: (u32, u32),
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
    sources: HashMap<String, (PathBuf, VideoSource)>,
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

    /// A new render timeline after an edit: the playhead stays, sound restarts from it.
    pub fn set_timeline(&mut self, timeline: Arc<RenderTimeline>) {
        let at = self.position_us();
        self.timeline = timeline;
        self.restart_at(at);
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
        for clip in video_clips(&timeline, at) {
            if let Some((_, source)) = self.sources.get(&clip.id) {
                source.seek(media_time(clip, at));
            }
        }
    }

    fn send(&self, command: AudioCommand) {
        if let Some((tx, _)) = &self.audio {
            tx.send(command).ok();
        }
    }

    /// Draws the frame at the playhead into `target`.
    pub fn render(
        &mut self,
        compositor: &mut dyn Compositor,
        target: &wgpu::TextureView,
        size: (u32, u32),
    ) {
        let t = self.position_us();
        let timeline = self.timeline.clone();
        self.update_sources(&timeline, t);
        let mut frames: Vec<(&RenderClip, GpuFrameRef<'_>)> = Vec::new();
        for clip in video_clips(&timeline, t) {
            if let Some((_, source)) = self.sources.get(&clip.id)
                && let Some(frame) = source.frame_at(media_time(clip, t))
            {
                frames.push((clip, frame));
            }
        }
        let request = FrameRequest {
            gpu: &self.gpu,
            importer: &self.importer,
            timeline: &timeline,
            time_us: t,
            target,
            size,
        };
        compositor.draw(&request, &mut frames);
    }

    /// Opens decoders for the clips on screen or coming within a second, closes the rest.
    fn update_sources(&mut self, timeline: &RenderTimeline, t: i64) {
        let horizon = t + if self.playing { PRELOAD_US } else { 0 };
        let mut wanted: Vec<(&RenderClip, PathBuf)> = Vec::new();
        for layer in timeline.layers.iter().filter(|l| !l.hidden) {
            for clip in layer
                .clips
                .iter()
                .filter(|c| c.start_us <= horizon && c.end_us() > t)
            {
                if let RenderSource::Video { path, .. } = &clip.source {
                    wanted.push((
                        clip,
                        clip.reversed_video_path
                            .clone()
                            .unwrap_or_else(|| path.clone()),
                    ));
                }
            }
        }
        self.sources
            .retain(|id, (path, _)| wanted.iter().any(|(c, p)| &c.id == id && p == path));
        for (clip, path) in wanted {
            if self.sources.contains_key(&clip.id) {
                continue;
            }
            let start = media_time(clip, t.max(clip.start_us));
            match VideoSource::open(
                path.clone(),
                start,
                self.gpu.clone(),
                self.hw.clone(),
                self.importer.clone(),
            ) {
                Ok(source) => {
                    self.sources.insert(clip.id.clone(), (path, source));
                }
                Err(e) => log::warn!("cannot play {}: {e}", path.display()),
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

/// The visible video clips at `t`, bottom layer first.
fn video_clips(timeline: &RenderTimeline, t: i64) -> Vec<&RenderClip> {
    timeline
        .layers
        .iter()
        .filter(|l| !l.hidden)
        .flat_map(|l| l.clips.iter())
        .filter(|c| c.is_active_at(t) && matches!(c.source, RenderSource::Video { .. }))
        .collect()
}

/// The media time a video clip shows at timeline time `t`.
pub fn media_time(clip: &RenderClip, t: i64) -> i64 {
    let in_point = match &clip.source {
        RenderSource::Video { in_point_us, .. } => *in_point_us,
        _ => 0,
    };
    in_point + clip.source_offset_at(t)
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

/// A stand-in compositor until the full one (roadmap M2-compositor) is wired in: the top
/// visible video clip, stretched over the frame.
pub struct TopClipCompositor {
    convert: Option<(wgpu::TextureFormat, clipra_gpu::nv12::YuvToRgb)>,
}

impl Default for TopClipCompositor {
    fn default() -> Self {
        Self::new()
    }
}

impl TopClipCompositor {
    pub fn new() -> Self {
        Self { convert: None }
    }
}

impl Compositor for TopClipCompositor {
    fn draw(&mut self, request: &FrameRequest<'_>, frames: &mut [(&RenderClip, GpuFrameRef<'_>)]) {
        let (gpu, importer, target) = (request.gpu, request.importer, request.target);
        use clipra_gpu::nv12::{YuvMatrix, YuvRange, YuvToRgb};
        let format = target.texture().format();
        let convert = match &self.convert {
            Some((f, c)) if *f == format => c,
            _ => {
                &self
                    .convert
                    .insert((format, YuvToRgb::new(&gpu.device, format)))
                    .1
            }
        };
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let mut buffers = Vec::new();
        if let Some((_, frame)) = frames.last_mut() {
            if let Some(t) = frame.transition(importer) {
                buffers.push(t);
            }
            let range = if frame.color.is_full_range() {
                YuvRange::Full
            } else {
                YuvRange::Limited
            };
            convert.encode(
                &gpu.device,
                &mut encoder,
                &frame.y,
                &frame.uv,
                target,
                YuvMatrix::Bt709,
                range,
                frame.ten_bit,
            );
        } else {
            encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("empty frame"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
        }
        buffers.push(encoder.finish());
        gpu.queue.submit(buffers);
    }
}

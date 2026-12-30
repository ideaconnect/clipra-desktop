//! The preview's sound: every clip that plays sound gets a decode thread from its media time,
//! and the mixer sums the clips of the layers that are not muted, each through its
//! [`ClipGain`] (volume, fades, normalization, ducking), into the engine's format
//! (docs/architecture.md, section 7).

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};

use clipra_audio::Sonic;
use clipra_media::{AudioChunk, CHANNELS, Demuxer, MediaError, SAMPLE_RATE, StreamKind};
use clipra_model::Speed;
use clipra_model::speed_curve::SpeedCurve;

use crate::export::ExportError;
use crate::render::clip_gain::ClipGain;
use crate::render::timeline::{RenderClip, RenderSource, RenderTimeline};
use crate::sound_reader::SoundReader;

/// Decoded chunks queued ahead per source.
const CHUNKS_AHEAD: usize = 16;

/// A chunk is queued once it holds this many frames, as many as a packet of AAC, or at the end
/// of the sound. The preview does not wait for sound, and 16 chunks of a file with one frame in
/// each packet would be a third of a millisecond (#334).
const CHUNK_FRAMES: usize = 1_024;

/// One file's sound from a media time, decoded on its own thread.
pub struct AudioSource {
    /// The decoded sound, and after all of it the error of a file that can't be read.
    chunks: Receiver<Result<AudioChunk, MediaError>>,
    buffer: VecDeque<f32>,
    ended: bool,
    /// Why the sound ended, when its file can't be read any further (#432).
    error: Option<MediaError>,
    /// Samples played as silence because they were not decoded in time; dropped when they
    /// arrive, so the sound stays in step with the timeline.
    owed: usize,
    /// Speed changes with the pitch kept (ADR 0004): Media3's time stretcher, as on mobile.
    sonic: Option<Sonic>,
    speed: f32,
    /// The export waits for every sample; the preview plays silence for late ones.
    blocking: bool,
}

impl AudioSource {
    /// Like [`AudioSource::open`], but reads wait for the decoder instead of playing silence
    /// (the export).
    pub fn open_blocking(path: PathBuf, start_us: i64) -> Result<Self, MediaError> {
        let mut source = Self::open(path, start_us)?;
        source.blocking = true;
        Ok(source)
    }

    /// The decoder's next chunk. An error in its place is kept, and ends the sound.
    fn next_chunk(&mut self) -> Result<AudioChunk, TryRecvError> {
        let next = if self.blocking {
            self.chunks.recv().map_err(|_| TryRecvError::Disconnected)
        } else {
            self.chunks.try_recv()
        };
        next?.map_err(|e| {
            self.error = Some(e);
            TryRecvError::Disconnected
        })
    }

    /// Starts decoding the sound of `path` from `start_us` (media time).
    pub fn open(path: PathBuf, start_us: i64) -> Result<Self, MediaError> {
        let demuxer = Demuxer::open(&path)?;
        let stream = demuxer
            .best_stream(StreamKind::Audio)
            .ok_or_else(|| MediaError::Unsupported("no sound".into()))?;
        let (tx, rx) = sync_channel(CHUNKS_AHEAD);
        std::thread::Builder::new()
            .name("audio source".into())
            .spawn(move || {
                if let Err(e) = decode(&path, demuxer, stream, start_us, &tx) {
                    log::warn!("audio source {}: {e}", path.display());
                    if e.unreadable() {
                        // Nobody is left to hear it when this fails.
                        let _ = tx.send(Err(e));
                    }
                }
            })
            .expect("start an audio decode thread");
        Ok(Self {
            chunks: rx,
            buffer: VecDeque::new(),
            ended: false,
            error: None,
            owed: 0,
            sonic: None,
            speed: 1.0,
            blocking: false,
        })
    }

    /// Fills `out` (interleaved stereo) with the next samples played at `speed` (1 = as
    /// recorded; the pitch is kept); silence where none are ready. Returns how many samples were
    /// real sound.
    pub fn read_at(&mut self, out: &mut [f32], speed: f32) -> usize {
        if speed == 1.0 && self.sonic.is_none() {
            return self.read(out);
        }
        // Out of `self` while chunks are taken for it.
        let mut sonic = self
            .sonic
            .take()
            .unwrap_or_else(|| Sonic::new(SAMPLE_RATE, CHANNELS));
        if (speed - self.speed).abs() > 1e-4 {
            sonic.set_speed(speed);
            self.speed = speed;
        }
        let wanted = out.len() + self.owed;
        while sonic.frames_available() * CHANNELS < wanted && !self.ended {
            match self.next_chunk() {
                Ok(chunk) => sonic.queue_input(&chunk.samples),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.ended = true;
                    sonic.flush();
                }
            }
        }
        let n = play(&mut sonic, &mut self.owed, self.ended, out);
        self.sonic = Some(sonic);
        n
    }

    /// Like [`AudioSource::read_at`], at the speeds of a ramp.
    fn read_ramp(&mut self, out: &mut [f32], ramp: &mut RampSound) -> usize {
        let wanted = out.len() + self.owed;
        while ramp.sonic.samples_available() < wanted && !self.ended {
            if self.buffer.is_empty() {
                match self.next_chunk() {
                    Ok(chunk) => self.buffer.extend(chunk.samples),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        self.ended = true;
                        ramp.sonic.flush();
                        break;
                    }
                }
            }
            let taken = ramp.queue(self.buffer.make_contiguous());
            self.buffer.drain(..taken);
        }
        play(&mut ramp.sonic, &mut self.owed, self.ended, out)
    }

    /// Fills `out` (interleaved stereo) with the next samples; silence where none are ready.
    /// Returns how many samples were real sound.
    pub fn read(&mut self, out: &mut [f32]) -> usize {
        while self.buffer.len() < out.len() + self.owed && !self.ended {
            match self.next_chunk() {
                Ok(chunk) => self.buffer.extend(chunk.samples),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => self.ended = true,
            }
        }
        let skip = self.owed.min(self.buffer.len());
        self.buffer.drain(..skip);
        self.owed -= skip;
        let n = self.buffer.len().min(out.len());
        for (o, s) in out.iter_mut().zip(self.buffer.drain(..n)) {
            *o = s;
        }
        out[n..].fill(0.0);
        if !self.ended {
            self.owed += out.len() - n;
        }
        n
    }
}

/// Fills `out` with the sound Sonic has ready, after dropping what is `owed` (see
/// [`AudioSource`]); silence where there is none. Returns how many samples were real sound.
fn play(sonic: &mut Sonic, owed: &mut usize, ended: bool, out: &mut [f32]) -> usize {
    let mut skip = vec![0f32; (*owed).min(sonic.samples_available())];
    let skipped = sonic.read_output_into(&mut skip);
    *owed -= skipped.min(*owed);
    let n = sonic.read_output_into(out);
    out[n..].fill(0.0);
    if !ended {
        *owed += out.len() - n;
    }
    n
}

/// A clip's speed ramp on its way through Sonic, kept in step with the picture (#290). Sonic
/// turns whole pitch periods and keeps some media back until more comes, so no step of a ramp
/// sounds for exactly as long as it shows. This counts the media Sonic got and the sound it made,
/// gives it the media only up to the next change of the speed, and picks each step's speed so
/// that the step ends on time, whatever the steps before it were off by.
struct RampSound {
    sonic: Sonic,
    speed: Speed,
    source_span_us: i64,
    /// Where the sound starts: how much of its media the clip has played there
    /// (`played_offset_at`), and how far into the clip that is on the timeline.
    media_from_us: i64,
    clip_from_us: i64,
    /// Media frames given to Sonic.
    queued: usize,
    /// Frames of sound Sonic made of them.
    made: usize,
    /// The media frame from which on the next speed holds; `None` after the last change.
    change: Option<usize>,
}

impl RampSound {
    /// The sound of `clip` from `from_us` (timeline time) on.
    fn new(clip: &RenderClip, from_us: i64) -> Self {
        let mut ramp = Self {
            sonic: Sonic::new(SAMPLE_RATE, CHANNELS),
            speed: clip.speed.clone(),
            source_span_us: clip.source_span_us,
            media_from_us: clip.played_offset_at(from_us),
            clip_from_us: from_us - clip.start_us,
            queued: 0,
            made: 0,
            change: None,
        };
        ramp.start_step(0);
        ramp
    }

    /// Gives Sonic the media of this step that is in `samples`, and returns how many of them it
    /// took. The next step starts once Sonic has played this one.
    fn queue(&mut self, samples: &[f32]) -> usize {
        let mut frames = samples.len() / CHANNELS;
        if let Some(change) = self.change {
            // With what Sonic keeps back on top, or it would never play up to the change.
            let until = change + self.sonic.max_pending_input_frames();
            frames = frames.min(until.saturating_sub(self.queued));
        }
        let taken = frames * CHANNELS;
        let ready = self.sonic.frames_available();
        self.sonic.queue_input(&samples[..taken]);
        self.queued += frames;
        self.made += self.sonic.frames_available() - ready;
        let played = self.queued - self.sonic.pending_input_frames();
        if self.change.is_some_and(|change| played >= change) {
            self.start_step(played);
        }
        taken
    }

    /// Sets the speed from the media frame `played` on: the media left up to the next change, in
    /// the time left until the picture is there.
    fn start_step(&mut self, played: usize) {
        let (speed, span_us) = (&self.speed, self.source_span_us);
        let speed_at = |us| SpeedCurve::media_speed_at(speed, span_us, us);
        let next_us = |us| SpeedCurve::next_speed_change_us(speed, span_us, us);
        let rate = SAMPLE_RATE as i64;

        let at_us = self.media_from_us + (played as i64 * 1_000_000 + rate / 2) / rate;
        let own = speed_at(at_us);
        // Steps of the same speed side by side are one.
        let change_us = std::iter::successors(next_us(at_us), |us| next_us(*us))
            .find(|us| speed_at(*us) != own);
        self.change =
            change_us.map(|us| (((us - self.media_from_us) * rate + 999_999) / 1_000_000) as usize);

        // The last step ends with the clip's media.
        let end_us = change_us.unwrap_or(span_us);
        let media_us = (end_us - at_us) as f64;
        let shown_us = SpeedCurve::timeline_offset(speed, span_us, end_us) - self.clip_from_us;
        let left_us = shown_us as f64 - self.made as f64 * 1e6 / rate as f64;
        let on_time = (media_us / left_us.max(1.0)).clamp(0.5 * own, 2.0 * own);
        // A step that is on time as it is keeps its own speed: at 1x Sonic then copies it. So does
        // what comes after the clip's media.
        let keep = media_us <= 0.0 || (on_time - own).abs() <= 0.001 * own;
        self.sonic
            .set_speed(if keep { own } else { on_time } as f32);
    }
}

/// Sends the sound of `stream` from `start_us` on: the first sample sent is the one heard there.
/// Small chunks are sent together ([`CHUNK_FRAMES`]).
fn decode(
    path: &Path,
    demuxer: Demuxer,
    stream: usize,
    start_us: i64,
    tx: &SyncSender<Result<AudioChunk, MediaError>>,
) -> Result<(), MediaError> {
    let mut gathered = AudioChunk::default();
    let mut result = Ok(());
    for chunk in SoundReader::new(path, demuxer, stream, start_us, None)? {
        match chunk {
            Ok(chunk) if gathered.samples.is_empty() => gathered = chunk,
            Ok(chunk) => gathered.samples.extend(chunk.samples),
            // The reader gives nothing more, and what came before is still sent.
            Err(e) => result = Err(e),
        }
        if gathered.frames() >= CHUNK_FRAMES && tx.send(Ok(std::mem::take(&mut gathered))).is_err()
        {
            return Ok(());
        }
    }
    if !gathered.samples.is_empty() {
        // Nobody is left to hear it when this fails.
        let _ = tx.send(Ok(gathered));
    }
    result
}

/// Mixes a render timeline's sound from a playhead on.
pub struct PreviewMixer {
    blocking: bool,
    timeline: Arc<RenderTimeline>,
    /// The timeline time the mixer started at.
    from_us: i64,
    /// Frames mixed since then. The time is counted from them: the export asks for a video
    /// frame's sound at a time, often no whole number of microseconds, and what is cut off each
    /// would add up (#290).
    mixed: i64,
    playing: HashMap<String, (AudioSource, Option<RampSound>, ClipGain, i64)>,
    scratch: Vec<f32>,
    /// A file that couldn't be read to where its clip needs it, and why: the export fails on it,
    /// the preview goes on in silence (#432).
    unreadable: Option<(PathBuf, String)>,
}

impl PreviewMixer {
    pub fn new(timeline: Arc<RenderTimeline>, time_us: i64) -> Self {
        Self {
            blocking: false,
            timeline,
            from_us: time_us,
            mixed: 0,
            playing: HashMap::new(),
            scratch: Vec::new(),
            unreadable: None,
        }
    }

    /// A mixer for the export: it waits for every clip's sound instead of playing silence.
    pub fn for_export(timeline: Arc<RenderTimeline>, time_us: i64) -> Self {
        Self {
            blocking: true,
            ..Self::new(timeline, time_us)
        }
    }

    /// Restarts at `time_us`, on a possibly changed timeline.
    pub fn seek(&mut self, timeline: Arc<RenderTimeline>, time_us: i64) {
        self.timeline = timeline;
        self.from_us = time_us;
        self.mixed = 0;
        self.playing.clear();
    }

    /// The timeline time of the next sample to mix.
    pub fn time_us(&self) -> i64 {
        self.from_us + self.mixed * 1_000_000 / SAMPLE_RATE as i64
    }

    /// [`Self::mix`] for the export, which fails instead of going on in silence when a clip's
    /// file can't be read to where the clip needs it (#432).
    pub fn mix_for_export(&mut self, frames: usize) -> Result<Vec<f32>, ExportError> {
        let sound = self.mix(frames);
        match self.unreadable.take() {
            Some((file, error)) => Err(ExportError::Clip { file, error }),
            None => Ok(sound),
        }
    }

    /// The next `frames` of sound (interleaved stereo).
    pub fn mix(&mut self, frames: usize) -> Vec<f32> {
        let mut out = vec![0f32; frames * CHANNELS];
        let start = self.time_us();
        self.mixed += frames as i64;
        let end = self.time_us();
        let timeline = self.timeline.clone();
        let mut wanted = Vec::new();
        for layer in timeline.layers.iter().filter(|l| !l.muted) {
            for clip in layer
                .clips
                .iter()
                .filter(|c| c.start_us < end && c.end_us() > start)
            {
                if let Some(path) = sound_of(clip) {
                    wanted.push((clip, path));
                }
            }
        }
        self.playing
            .retain(|id, _| wanted.iter().any(|(c, _)| &c.id == id));
        for (clip, path) in wanted {
            let entry = match self.playing.get_mut(&clip.id) {
                Some(e) => e,
                None => {
                    // Starts where the playhead is in the clip (or at its start).
                    let from = start.max(clip.start_us);
                    let media = sound_time_us(clip, from);
                    let opened = if self.blocking {
                        AudioSource::open_blocking(path.clone(), media)
                    } else {
                        AudioSource::open(path.clone(), media)
                    };
                    let source = match opened {
                        Ok(source) => source,
                        // No sound, or no decoder for it, stays silent.
                        Err(e) => {
                            if e.unreadable() {
                                self.unreadable = Some((path, e.to_string()));
                            }
                            continue;
                        }
                    };
                    let mut gain = ClipGain::new(
                        clip.audio.volume,
                        clip.audio.fade_in_us,
                        clip.audio.fade_out_us,
                        clip.duration_us,
                    )
                    .with_normalize_db(clip.audio.normalize_db())
                    .with_ducks(clip.ducks.clone());
                    gain.configure(SAMPLE_RATE as i32);
                    let ramp = clip
                        .speed
                        .ramp
                        .is_some()
                        .then(|| RampSound::new(clip, from));
                    self.playing
                        .entry(clip.id.clone())
                        .or_insert((source, ramp, gain, from))
                }
            };
            let (source, ramp, gain, next_us) = entry;
            // Where in this block the clip starts and ends.
            let first = (((*next_us).max(start) - start) * SAMPLE_RATE as i64 / 1_000_000) as usize;
            // A clip that goes on past the block fills it: `end` is a whole microsecond, and
            // counted back from it the block's last frame can be missing.
            let last = if clip.end_us() >= end {
                frames
            } else {
                ((clip.end_us() - start) * SAMPLE_RATE as i64 / 1_000_000) as usize
            };
            let (first, last) = (first.min(frames), last.min(frames));
            if last <= first {
                continue;
            }
            self.scratch.resize((last - first) * CHANNELS, 0.0);
            let read = match ramp {
                Some(ramp) => source.read_ramp(&mut self.scratch, ramp),
                None => source.read_at(&mut self.scratch, clip.speed.rate as f32),
            };
            // Short of what the clip needs, and not because the sound ends there.
            if read < self.scratch.len()
                && let Some(e) = &source.error
            {
                self.unreadable = Some((path, e.to_string()));
            }
            for (i, frame) in self
                .scratch
                .as_chunks_mut::<CHANNELS>()
                .0
                .iter_mut()
                .enumerate()
            {
                let t = start + (first + i) as i64 * 1_000_000 / SAMPLE_RATE as i64 - clip.start_us;
                gain.apply(frame, t);
                let o = (first + i) * CHANNELS;
                out[o] += frame[0];
                out[o + 1] += frame[1];
            }
            *next_us = start + last as i64 * 1_000_000 / SAMPLE_RATE as i64;
        }
        // The master: keep the sum inside full scale.
        for s in &mut out {
            *s = s.clamp(-1.0, 1.0);
        }
        out
    }
}

/// The file a clip's sound comes from, if it plays sound: forwards, at any speed or ramp, its
/// cleaned or noise-reduced voice once that is made (#38, #39), else the sound decoded ahead
/// (#268), else its media's own, each lined up with the media from its start; reversed (#22),
/// its sound made back to front once that is made, silent until then (the mobile
/// `soundSource`). A clip that holds a frame or is turned all the way down plays no sound, as in
/// `Project::is_heard`.
fn sound_of(clip: &RenderClip) -> Option<PathBuf> {
    if clip.audio.volume <= 0.0 || clip.speed.ramp.is_none() && clip.speed.rate <= 0.0 {
        return None;
    }
    if clip.speed.reverse {
        return clip.reversed_sound_path.clone();
    }
    let media = match &clip.source {
        RenderSource::Video {
            path,
            has_audio: true,
            ..
        } => path,
        RenderSource::Audio { path, .. } => path,
        _ => return None,
    };
    Some(
        clip.voice_path
            .as_ref()
            .or(clip.decoded_sound_path.as_ref())
            .unwrap_or(media)
            .clone(),
    )
}

/// Where in the file of [`sound_of`] `clip` plays at `time_us` (timeline time): its media time;
/// reversed (#22), how much of the stretch it has played, as the reversed sound starts at the
/// clip's last moment and plays forwards too (the mobile `playedOffsetAt`).
fn sound_time_us(clip: &RenderClip, time_us: i64) -> i64 {
    if clip.speed.reverse {
        clip.played_offset_at(time_us)
    } else {
        in_point(clip) + clip.source_offset_at(time_us)
    }
}

fn in_point(clip: &RenderClip) -> i64 {
    match &clip.source {
        RenderSource::Video { in_point_us, .. } | RenderSource::Audio { in_point_us, .. } => {
            *in_point_us
        }
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sound_reader::tests::media;

    /// The preview does not wait for sound, and its queue holds 16 chunks: the sound of a file
    /// with one frame in each packet is queued in larger ones (#334).
    #[test]
    fn small_chunks_are_queued_together() {
        let file = media("bursts-still.mov");
        let demuxer = Demuxer::open(&file).unwrap();
        let stream = demuxer.best_stream(StreamKind::Audio).unwrap();
        // Room for a chunk of each of its 35,280 packets.
        let (tx, rx) = sync_channel(40_000);
        decode(&file, demuxer, stream, 0, &tx).unwrap();
        drop(tx);
        let sent: Vec<AudioChunk> = rx.iter().map(Result::unwrap).collect();
        let (_, before_last) = sent.split_last().expect("sound is sent");
        let short = before_last.iter().find(|chunk| chunk.frames() < 1_024);
        assert!(
            short.is_none(),
            "a chunk of {:?} frames",
            short.map(AudioChunk::frames)
        );

        let reader = SoundReader::open(&file, 0, None).unwrap().unwrap();
        let read: Vec<f32> = reader.flat_map(|chunk| chunk.unwrap().samples).collect();
        let sent: Vec<f32> = sent.into_iter().flat_map(|chunk| chunk.samples).collect();
        // 1.6 s.
        assert_eq!(sent.len() / CHANNELS, 76_800);
        assert!(
            sent == read,
            "{} samples sent of {}",
            sent.len(),
            read.len()
        );
    }

    /// Bullet over 5 s of media: 50 steps, from 1x down to 0.1x at 1.2 s and up again from 3.8 s.
    fn bullet() -> RampSound {
        let mut clip = RenderClip::new("c", 0, 0, RenderSource::audio(PathBuf::new(), 0));
        clip.source_span_us = 5_000_000;
        clip.speed.ramp = Some("bullet".into());
        clip.speed.ramp_steps = 50;
        RampSound::new(&clip, 0)
    }

    /// The speed the step at `media_ms` gets, against its own, when the sound comes to it
    /// `late_ms` behind its picture.
    fn steered(ramp: &mut RampSound, media_ms: i64, late_ms: i64) -> f64 {
        let (speed, span_us) = (&ramp.speed, ramp.source_span_us);
        let own = SpeedCurve::media_speed_at(speed, span_us, media_ms * 1000);
        let shown_us = SpeedCurve::timeline_offset(speed, span_us, media_ms * 1000);
        ramp.made = ((shown_us + late_ms * 1000) * 48 / 1000) as usize;
        ramp.start_step(media_ms as usize * 48);
        f64::from(ramp.sonic.speed()) / own
    }

    #[test]
    fn a_step_makes_good_what_the_sound_is_off_by() {
        let mut ramp = bullet();
        // A step on the way down, and the last one, which ends with the media.
        for media_ms in [500, 4900] {
            assert_eq!(steered(&mut ramp, media_ms, 0) as f32, 1.0, "{media_ms}");
            assert!(steered(&mut ramp, media_ms, 10) > 1.05, "{media_ms}");
            assert!(steered(&mut ramp, media_ms, -10) < 0.95, "{media_ms}");
        }
        // The long one at 0.1x takes 26 s: 10 ms are too little to leave its speed for.
        assert_eq!(steered(&mut ramp, 1200, 10) as f32, 1.0);
        assert!(steered(&mut ramp, 1200, 100) > 1.003);
    }

    /// Sonic crawls near 0 and skips the sound far above 4x, so a step that is short for what it
    /// has to make good leaves the rest to the next.
    #[test]
    fn a_step_plays_at_half_to_double_its_speed() {
        let mut ramp = bullet();
        assert!((steered(&mut ramp, 500, 100_000) - 2.0).abs() < 1e-6);
        assert!((steered(&mut ramp, 500, -400) - 0.5).abs() < 1e-6);
    }

    /// The steps at 0.1x are one, up to 3.8 s, and the last one has no change after it.
    #[test]
    fn a_step_ends_where_the_speed_changes() {
        let mut ramp = bullet();
        for (media_ms, change_ms) in [(0, Some(100)), (1250, Some(3800)), (4950, None)] {
            ramp.start_step(media_ms * 48);
            assert_eq!(
                ramp.change,
                change_ms.map(|ms: usize| ms * 48),
                "{media_ms}"
            );
        }
    }
}

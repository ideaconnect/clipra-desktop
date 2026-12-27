//! The preview's sound: every clip that plays sound gets a decode thread from its media time,
//! and the mixer sums the clips of the layers that are not muted, each through its
//! [`ClipGain`] (volume, fades, normalization, ducking), into the engine's format
//! (docs/architecture.md, section 7).

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};

use clipra_audio::Sonic;
use clipra_media::{
    AudioChunk, AudioDecoder, CHANNELS, Demuxer, MediaError, SAMPLE_RATE, StreamKind,
};
use clipra_model::Speed;
use clipra_model::speed_curve::SpeedCurve;

use crate::render::clip_gain::ClipGain;
use crate::render::timeline::{RenderClip, RenderSource, RenderTimeline};

/// Decoded chunks queued ahead per source.
const CHUNKS_AHEAD: usize = 16;

/// How far before its start a source begins to decode. A decoder needs what came before to give
/// a packet whole: the first one after a seek comes half faded in from AAC, or not at all (FFmpeg
/// 9.0; up to 128 ms), Opus asks for 80 ms, and a frame of an MP3 at a low bitrate has parts in
/// the five before it (130 ms).
const PREROLL_US: i64 = 200_000;

/// A first chunk this little after the start is on time: Matroska rounds times to milliseconds,
/// so there one chunk can seem to begin up to 1 ms after the one before it ended.
const ON_TIME_US: i64 = 1_000;

/// One file's sound from a media time, decoded on its own thread.
pub struct AudioSource {
    chunks: Receiver<AudioChunk>,
    buffer: VecDeque<f32>,
    ended: bool,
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

    fn next_chunk(&self) -> Result<AudioChunk, TryRecvError> {
        if self.blocking {
            self.chunks.recv().map_err(|_| TryRecvError::Disconnected)
        } else {
            self.chunks.try_recv()
        }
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
                if let Err(e) = decode(demuxer, stream, start_us, &tx) {
                    log::warn!("audio source {}: {e}", path.display());
                }
            })
            .expect("start an audio decode thread");
        Ok(Self {
            chunks: rx,
            buffer: VecDeque::new(),
            ended: false,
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
        let sonic = self
            .sonic
            .get_or_insert_with(|| Sonic::new(SAMPLE_RATE, CHANNELS));
        if (speed - self.speed).abs() > 1e-4 {
            sonic.set_speed(speed);
            self.speed = speed;
        }
        let wanted = out.len() + self.owed;
        while sonic.frames_available() * CHANNELS < wanted && !self.ended {
            let next = if self.blocking {
                self.chunks.recv().map_err(|_| TryRecvError::Disconnected)
            } else {
                self.chunks.try_recv()
            };
            match next {
                Ok(chunk) => sonic.queue_input(&chunk.samples),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.ended = true;
                    sonic.flush();
                }
            }
        }
        play(sonic, &mut self.owed, self.ended, out)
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

/// Silence from `from_us` to `to_us` (media time), a second at a time: the sound of a long file can
/// start hours in.
fn silence(from_us: i64, to_us: i64) -> impl Iterator<Item = AudioChunk> {
    let second = SAMPLE_RATE as i64;
    let frames = (to_us - from_us) * second / 1_000_000;
    (0..frames)
        .step_by(SAMPLE_RATE as usize)
        .map(move |at| AudioChunk {
            pts_us: from_us + at * 1_000_000 / second,
            samples: vec![0.0; (frames - at).min(second) as usize * CHANNELS],
        })
}

/// Sends the sound of `stream` from `start_us` on: the first sample sent is the one heard there.
fn decode(
    mut demuxer: Demuxer,
    stream: usize,
    start_us: i64,
    tx: &SyncSender<AudioChunk>,
) -> Result<(), MediaError> {
    let mut decoder = AudioDecoder::new(&demuxer, stream)?;
    if start_us > PREROLL_US {
        demuxer.seek(stream, start_us - PREROLL_US)?;
    }
    let mut first = true;
    let mut packets_from_us = None;
    let mut eof = false;
    loop {
        if !eof {
            match demuxer.read()? {
                Some(p) if p.stream_index() == stream => {
                    let at_us = demuxer.packet_time_us(&p);
                    packets_from_us = packets_from_us.or(at_us);
                    let sent = decoder.send(Some(&p));
                    // A damaged packet before the start is none of this sound.
                    if at_us.is_none_or(|us| us >= start_us) {
                        sent?;
                    }
                }
                Some(_) => continue,
                None => {
                    decoder.send(None)?;
                    eof = true;
                }
            }
        }
        loop {
            let mut chunk = match decoder.receive() {
                Ok(Some(c)) => c,
                Ok(None) => break,
                Err(MediaError::Eof) => return Ok(()),
                Err(e) => return Err(e),
            };
            // Drop what comes before the start, to the nearest frame: `pts_us` is rounded too.
            let end_us = chunk.pts_us + chunk.duration_us();
            if end_us <= start_us {
                continue;
            }
            if chunk.pts_us < start_us {
                let early = (start_us - chunk.pts_us) * SAMPLE_RATE as i64;
                let skip = ((early + 500_000) / 1_000_000) as usize * CHANNELS;
                chunk.samples.drain(..skip.min(chunk.samples.len()));
                chunk.pts_us = start_us;
            }
            // The file's sound can start later than its picture. An MP3's doesn't, though its first
            // chunk is 25 ms in: that much of its first packet is the encoder's padding.
            let late = packets_from_us.is_some_and(|us| us > 0);
            if std::mem::take(&mut first) && late && chunk.pts_us > start_us + ON_TIME_US {
                for silent in silence(start_us, chunk.pts_us) {
                    if tx.send(silent).is_err() {
                        return Ok(());
                    }
                }
            }
            if tx.send(chunk).is_err() {
                return Ok(());
            }
        }
    }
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
                        AudioSource::open_blocking(path, media)
                    } else {
                        AudioSource::open(path, media)
                    };
                    let Ok(source) = opened else {
                        continue;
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
            match ramp {
                Some(ramp) => source.read_ramp(&mut self.scratch, ramp),
                None => source.read_at(&mut self.scratch, clip.speed.rate as f32),
            };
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
/// `soundSource`).
fn sound_of(clip: &RenderClip) -> Option<PathBuf> {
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

    #[test]
    fn silence_comes_in_pieces_and_fills_the_gap() {
        let pieces: Vec<_> = silence(500_000, 3_000_000)
            .map(|chunk| (chunk.pts_us, chunk.frames()))
            .collect();
        assert_eq!(
            pieces,
            [(500_000, 48_000), (1_500_000, 48_000), (2_500_000, 24_000)]
        );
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

//! A video source: one decode thread for one media file, which seeks, decodes a few frames
//! ahead and hands out the frame due at a media time (docs/architecture.md, section 6).
//!
//! Frames reach the GPU without a copy when Vulkan Video decodes them, or are uploaded when the
//! software decoder does (ADR 0004). A seek flushes the decoder and decodes from the key frame
//! before the time, dropping frames until it; those well before it that no other frame refers to
//! are not decoded at all. A seek just ahead (a frame step, a short scrub forward) keeps the frames
//! decoded and decodes on from them, without going back to the key frame. So does a seek to the
//! time the last one asked for, unless playback has gone past it: a frozen frame has one media
//! time, so a scan asks for it at every tick (#414). A seek that lands on a key frame showing
//! after the time (B-frames) goes back to the key frame before it, and so does a seek from which
//! no picture comes: the file ends first (#345), or is damaged there (#325). While a jump is on
//! its way the preview goes on showing the frame from before it, until a nearer one comes (#392).
//!
//! A reversed clip (#22) reads its file one of two other ways ([`Playback`]): its media back to
//! front, a stretch at a time ([`crate::backwards`]), or the copy of it laid out back to front
//! (#229, `reversed::ReversedVideos`), forwards, its frames given the media's times. Either way
//! the source speaks in media time, as the mobile `VideoFrameSource` and `ReversedFrameSource`
//! do, and its frames come in falling media time.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use clipra_gpu::SharedDevice;
use clipra_media::{Demuxer, HwDevice, MediaError, StreamKind, VideoDecoder};

pub use crate::backwards::Kept;
use crate::backwards::further_back;
use crate::video_import::{FrameImporter, GpuFrame};

/// How many decoded frames wait ahead of the playhead.
const AHEAD: usize = 4;
/// How far past the frames decoded a seek decodes on rather than going back to the key frame
/// before it: at most this much decoding instead of up to a whole GOP.
const DECODE_ON_US: i64 = 500_000;
/// How far before the time asked for a seek looks for a picture, when none comes from where it
/// landed: the export waits for this picture, so the search can't take the whole file (#325).
const LOOK_BACK_US: i64 = 10_000_000;

/// The frame times of a copy laid out back to front are whole microseconds of its own frame
/// rate and its muxer's time scale, a few off the media's, which would miss a frame that the
/// media has exactly at the time (mobile `VideoFrameSource.MIRROR_ROUNDING_US`).
pub const MIRROR_ROUNDING_US: i64 = 200;

/// How a source reads its file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Playback {
    /// Forwards, as recorded.
    Forwards,
    /// Back to front (#22): a stretch at a time, each decoded forwards from its key frame and
    /// handed out last frame first, while the stretch before it decodes.
    Backwards(Kept),
    /// A copy laid out back to front (#229), forwards: its frame at `t` holds the media's frame
    /// at `mirror_us - t`. The source still speaks in the media's time.
    Mirrored { mirror_us: i64 },
}

/// The file a video clip's frames come from, and how it is read
/// ([`crate::frame_builder::clip_read`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipRead {
    pub path: PathBuf,
    pub playback: Playback,
}

pub(crate) enum Command {
    /// Decode from this file time, for the seek that made `generation` the source's.
    Seek(i64, u64),
    /// Decode on to this file time: the frames decoded so far come before it.
    Forward(i64),
    Stop,
}

#[derive(Default)]
pub(crate) struct Shared {
    pub(crate) frames: VecDeque<GpuFrame>,
    /// A frame from before the last jump, which the preview shows until a nearer one comes
    /// ([`VideoSource::frame_and_final`], #392). It counts for nothing else: whether a frame is
    /// ready or due is told by `frames` alone.
    kept: Option<GpuFrame>,
    /// Bumped by each seek; frames decoded for an older seek are dropped.
    pub(crate) generation: u64,
    /// The time last asked for, by opening or a seek (media time). The decoder is on its way to
    /// it until no better frame comes for it ([`Self::is_final`]): at the file's end none is ever
    /// settled.
    heading_us: i64,
    /// Whether the decoder leaves out the frames on its way that no other refers to. Not from a
    /// jump back before it was there until the next one to a later time ([`VideoSource::seek`]).
    leaves_out: bool,
    /// The time of the first packet read since the decoder was last sent somewhere, its key
    /// frame's; `None` until it is read. A jump back to no earlier than that is on the decoder's
    /// way ([`VideoSource::seek`]).
    from_us: Option<i64>,
    pub(crate) ended: bool,
    pub(crate) error: Option<String>,
    /// Why this seek ended without a picture, the file being damaged (#325). Unlike `error`, the
    /// thread lives on, and the next seek clears it.
    pub(crate) damaged: Option<String>,
    /// `Some` when the frames come in falling media time (a reversed clip): the frame shown is
    /// then the first that is not after the time asked for, give or take this much.
    pub(crate) falling: Option<i64>,
    /// How many frames the decoder has put out, shown or not: what reading the file cost.
    pub(crate) decoded: u64,
    /// How many frames reading back to front keeps at most (0 otherwise).
    pub(crate) slots: usize,
}

impl Shared {
    /// Gives back the frames before the one showing at `time_us`; whether any went.
    fn pass(&mut self, time_us: i64, queue: &wgpu::Queue) -> bool {
        let mut passed = false;
        loop {
            let done = match self.falling {
                // The last one due, not only the next: one with a wrong time, minutes late, would
                // hold up those behind it (#355).
                None => self.frames.iter().skip(1).any(|f| time(f) <= time_us),
                Some(rounding) => {
                    self.frames.len() > 1 && time(&self.frames[0]) > time_us + rounding
                }
            };
            if !done {
                return passed;
            }
            let old = self.frames.pop_front().expect("two frames or more");
            old.release_after(queue);
            passed = true;
        }
    }

    /// Whether the frame showing at `time_us` can't change any more: one past it is decoded.
    fn settled(&self, time_us: i64) -> bool {
        let Some(last) = self.frames.back() else {
            return false;
        };
        match self.falling {
            None => time(last) > time_us,
            Some(rounding) => time(last) <= time_us + rounding,
        }
    }

    /// Whether no better frame comes for `time_us`: it is settled, or the file ended or failed.
    fn is_final(&self, time_us: i64) -> bool {
        self.settled(time_us) || self.ended || self.error.is_some()
    }

    /// Gives back the queued frames, for a jump to `time_us` that starts anew. One is kept: the
    /// nearer of the first in the queue and the one kept before. The first counts also when no draw
    /// has shown it: in a scan a frame can come and go between two draws.
    fn clear(&mut self, time_us: i64, queue: &wgpu::Queue) {
        if let Some(first) = self.frames.pop_front() {
            let nearer = match &self.kept {
                Some(kept) => distance(&first, time_us) <= distance(kept, time_us),
                None => true,
            };
            let other = if nearer {
                self.kept.replace(first)
            } else {
                Some(first)
            };
            if let Some(other) = other {
                other.release_after(queue);
            }
        }
        for f in self.frames.drain(..) {
            f.release_after(queue);
        }
    }

    /// Whether the kept frame shows at `time_us`: the frame due is still to come, and the queue has
    /// none that is at least as near.
    fn shows_kept(&self, time_us: i64) -> bool {
        let Some(kept) = &self.kept else {
            return false;
        };
        !self.is_final(time_us)
            && self
                .frames
                .front()
                .is_none_or(|f| distance(kept, time_us) < distance(f, time_us))
    }
}

fn time(frame: &GpuFrame) -> i64 {
    frame.pts_us.unwrap_or(i64::MIN)
}

/// How far `frame` is from `time_us`, before or after it.
fn distance(frame: &GpuFrame, time_us: i64) -> u64 {
    time(frame).abs_diff(time_us)
}

/// Decodes one file's video on its own thread.
pub struct VideoSource {
    commands: Sender<Command>,
    shared: Arc<(Mutex<Shared>, Condvar)>,
    thread: Option<JoinHandle<()>>,
    gpu: Arc<SharedDevice>,
    playback: Playback,
}

impl VideoSource {
    /// Starts decoding `path` forwards from `start_us` (media time).
    pub fn open(
        path: PathBuf,
        start_us: i64,
        gpu: Arc<SharedDevice>,
        hw: Option<Arc<HwDevice>>,
        importer: Arc<FrameImporter>,
    ) -> Result<Self, MediaError> {
        Self::open_as(path, Playback::Forwards, start_us, gpu, hw, importer)
    }

    /// Starts decoding a clip's file as [`ClipRead`] says, from `start_us` (media time).
    pub fn open_read(
        read: &ClipRead,
        start_us: i64,
        gpu: Arc<SharedDevice>,
        hw: Option<Arc<HwDevice>>,
        importer: Arc<FrameImporter>,
    ) -> Result<Self, MediaError> {
        Self::open_as(
            read.path.clone(),
            read.playback,
            start_us,
            gpu,
            hw,
            importer,
        )
    }

    /// Starts decoding `path` the `playback` way from `start_us` (media time).
    pub fn open_as(
        path: PathBuf,
        playback: Playback,
        start_us: i64,
        gpu: Arc<SharedDevice>,
        hw: Option<Arc<HwDevice>>,
        importer: Arc<FrameImporter>,
    ) -> Result<Self, MediaError> {
        // Fail early on files that cannot be opened.
        let demuxer = Demuxer::open(&path)?;
        let stream = demuxer
            .best_stream(StreamKind::Video)
            .ok_or_else(|| MediaError::Unsupported("no video stream".into()))?;
        let rotation = demuxer.stream_info(stream).rotation;
        let (commands, rx) = channel();
        commands
            .send(Command::Seek(file_time(playback, start_us), 0))
            .ok();
        let shared = Shared {
            heading_us: start_us,
            leaves_out: true,
            falling: match playback {
                Playback::Forwards => None,
                Playback::Backwards(_) => Some(0),
                Playback::Mirrored { .. } => Some(MIRROR_ROUNDING_US),
            },
            ..Shared::default()
        };
        let shared = Arc::new((Mutex::new(shared), Condvar::new()));
        let thread_shared = shared.clone();
        let thread_gpu = gpu.clone();
        let thread = std::thread::Builder::new()
            .name("video source".into())
            .spawn(move || {
                let result = match playback {
                    Playback::Backwards(kept) => crate::backwards::decode(
                        demuxer,
                        (stream, rotation),
                        rx,
                        &thread_shared,
                        &thread_gpu,
                        hw,
                        &importer,
                        kept,
                    ),
                    Playback::Forwards | Playback::Mirrored { .. } => decode_loop(
                        demuxer,
                        (stream, rotation),
                        rx,
                        &thread_shared,
                        &thread_gpu,
                        hw,
                        &importer,
                        playback,
                    ),
                };
                if let Err(e) = &result {
                    log::warn!("decoding {} failed: {e}", path.display());
                }
                let (lock, cv) = &*thread_shared;
                let mut s = lock.lock().unwrap();
                if let Err(e) = result {
                    s.error = Some(e.to_string());
                }
                s.ended = true;
                cv.notify_all();
            })
            .expect("start a decode thread");
        Ok(Self {
            commands,
            shared,
            thread: Some(thread),
            gpu,
            playback,
        })
    }

    /// How the source reads its file.
    pub fn playback(&self) -> Playback {
        self.playback
    }

    /// Jumps to `time_us` (media time): drops what is queued, but for the frame that the preview
    /// shows meanwhile ([`Self::frame_and_final`]), and decodes from there. Read forwards, a jump
    /// to the frames queued or a little past them (a frame step) keeps the queue and decodes on.
    /// So does one to the time the last one asked for, unless playback has gone past it, also
    /// while no frame has come for it: a frozen frame has one media time, so a scan asks for it
    /// at every tick (#414).
    ///
    /// Not so a jump back while the last one is still on its way: the frame due can be one that
    /// was left out for the later time (#364). It goes back to the key frame, and from there no
    /// frame is left out, so that the next jumps back (a scan, a drag) can decode on: if each of
    /// them went back, none would get there before the next. They do so from the key frame's first
    /// packet on, before any frame has come and however far the time still is (#392): in 4K, or
    /// in software, the first frame takes longer than a scan's step.
    pub fn seek(&self, time_us: i64) {
        let (lock, cv) = &*self.shared;
        let mut s = lock.lock().unwrap();
        let forwards = self.playback == Playback::Forwards;
        // Back before the last jump was there.
        let turns_back = forwards && time_us < s.heading_us && !s.is_final(s.heading_us);
        let forward = forwards
            && !(turns_back && s.leaves_out)
            && s.error.is_none()
            && s.frames.front().is_none_or(|f| time(f) <= time_us)
            // The same time again (#414), on the way from the key frame (#392), or a little past
            // the frames queued.
            && (time_us == s.heading_us
                || turns_back && s.from_us.is_some_and(|from| from <= time_us)
                || s.frames
                    .back()
                    .is_some_and(|f| time_us - time(f) <= DECODE_ON_US));
        if turns_back {
            s.leaves_out = false;
        } else if time_us > s.heading_us {
            s.leaves_out = true;
        }
        s.heading_us = time_us;
        if forward {
            while s.frames.len() > 1 && time(&s.frames[1]) <= time_us {
                let old = s.frames.pop_front().unwrap();
                old.release_after(&self.gpu.queue);
            }
            cv.notify_all();
            drop(s);
            // Also when the frame due is queued: it replaces a target sent before, which would
            // take frames after this one for frames before it.
            self.commands.send(Command::Forward(time_us)).ok();
            return;
        }
        s.generation += 1;
        s.clear(time_us, &self.gpu.queue);
        s.from_us = None;
        s.ended = false;
        s.damaged = None;
        let generation = s.generation;
        cv.notify_all();
        drop(s);
        self.commands
            .send(Command::Seek(file_time(self.playback, time_us), generation))
            .ok();
    }

    /// The frame showing at `time_us` (media time): the last one whose time is not after it.
    /// Older frames (later ones, played back to front) are given back to the decoder. `None`
    /// while the first frame after a seek is still decoding: never the one from before the seek
    /// that the preview shows then ([`Self::frame_and_final`]).
    pub fn frame_at(&self, time_us: i64) -> Option<GpuFrameRef<'_>> {
        let (lock, cv) = &*self.shared;
        let mut s = lock.lock().unwrap();
        if s.pass(time_us, &self.gpu.queue) {
            cv.notify_all();
        }
        (!s.frames.is_empty()).then(|| GpuFrameRef {
            guard: s,
            kept: false,
        })
    }

    /// What the preview shows at `time_us`, and whether no better frame comes: the one showing
    /// ([`Self::frame_at`]) is settled, or the file ended or failed, as [`Self::wait_for`] waits
    /// for. Both are read under one lock, which the frame holds: asked before or after it, the
    /// second can be about another frame, and asked while the frame is held, it would wait for
    /// ever.
    ///
    /// After a jump that is a frame from before it ([`GpuFrameRef::is_kept`]) until one at least as
    /// near to `time_us` has come, or it is certain that none does (#392). Not only until the first
    /// one comes, a key frame far back: each step of a scan would show that and run forward to
    /// the playhead.
    pub fn frame_and_final(&self, time_us: i64) -> (Option<GpuFrameRef<'_>>, bool) {
        let (lock, cv) = &*self.shared;
        let mut s = lock.lock().unwrap();
        if s.pass(time_us, &self.gpu.queue) {
            cv.notify_all();
        }
        let is_final = s.is_final(time_us);
        let kept = s.shows_kept(time_us);
        if !kept && let Some(old) = s.kept.take() {
            old.release_after(&self.gpu.queue);
        }
        let any = kept || !s.frames.is_empty();
        (any.then(|| GpuFrameRef { guard: s, kept }), is_final)
    }

    /// Waits until the frame showing at `time_us` (media time) is settled: a later frame is
    /// decoded too (an earlier one, played back to front), or the stream ended. Older frames are
    /// given back on the way. For readers that must show exactly the frame due (the export,
    /// tests); the preview takes what is there and draws again until it is settled
    /// ([`Self::frame_and_final`]). Returns whether a frame is ready.
    pub fn wait_for(&self, time_us: i64, timeout: std::time::Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        let (lock, cv) = &*self.shared;
        let mut s = lock.lock().unwrap();
        loop {
            if s.pass(time_us, &self.gpu.queue) {
                cv.notify_all();
            }
            if s.is_final(time_us) {
                return !s.frames.is_empty();
            }
            let now = std::time::Instant::now();
            if now >= deadline {
                return false;
            }
            s = cv.wait_timeout(s, deadline - now).unwrap().0;
        }
    }

    /// The frame showing at `time_us` (media time), once it is certain ([`Self::wait_for`]); the
    /// newest frame there is when `timeout` passes first. For the export.
    pub fn frame_for(&self, time_us: i64, timeout: std::time::Duration) -> Option<GpuFrameRef<'_>> {
        self.wait_for(time_us, timeout);
        self.frame_at(time_us)
    }

    /// Waits until a frame for the current seek is ready (or the stream ended).
    pub fn wait_ready(&self, timeout: std::time::Duration) -> bool {
        let (lock, cv) = &*self.shared;
        let s = lock.lock().unwrap();
        let (s, _) = cv
            .wait_timeout_while(s, timeout, |s| s.frames.is_empty() && !s.ended)
            .unwrap();
        !s.frames.is_empty()
    }

    /// Why decoding stopped, when it failed: for good, or until the next seek where the file is
    /// damaged.
    pub fn error(&self) -> Option<String> {
        let s = self.shared.0.lock().unwrap();
        s.error.clone().or_else(|| s.damaged.clone())
    }

    /// Why the frame showing at `time_us` (media time) isn't certain and never will be: the source
    /// failed for good before a later one came (#423). `None` where the file is only damaged or has
    /// ended: what there is shows then.
    pub fn failed_before(&self, time_us: i64) -> Option<String> {
        let s = self.shared.0.lock().unwrap();
        s.error.clone().filter(|_| !s.settled(time_us))
    }

    /// How many frames the decoder has put out, shown or not: what reading the file cost (the
    /// mobile `decodedFrames`).
    pub fn decoded_frames(&self) -> u64 {
        self.shared.0.lock().unwrap().decoded
    }

    /// How many frames reading back to front keeps at most; 0 for the other ways.
    pub fn slots(&self) -> usize {
        self.shared.0.lock().unwrap().slots
    }
}

/// Where in the file a media time is.
fn file_time(playback: Playback, time_us: i64) -> i64 {
    match playback {
        Playback::Forwards | Playback::Backwards(_) => time_us,
        // The media's last frame at or before a time is the copy's first frame at or after the
        // mirrored time.
        Playback::Mirrored { mirror_us } => mirror_us - time_us - MIRROR_ROUNDING_US,
    }
}

/// A frame borrowed from the source (holds its lock, so keep it short).
pub struct GpuFrameRef<'a> {
    guard: std::sync::MutexGuard<'a, Shared>,
    kept: bool,
}

impl GpuFrameRef<'_> {
    /// Whether it is a frame from before the last jump, which stands in until a nearer one comes
    /// ([`VideoSource::frame_and_final`]). Who asks whether the new place shows passes over it.
    pub fn is_kept(&self) -> bool {
        self.kept
    }
}

impl std::ops::Deref for GpuFrameRef<'_> {
    type Target = GpuFrame;
    fn deref(&self) -> &GpuFrame {
        if self.kept {
            self.guard.kept.as_ref().expect("a frame kept")
        } else {
            &self.guard.frames[0]
        }
    }
}

impl std::ops::DerefMut for GpuFrameRef<'_> {
    fn deref_mut(&mut self) -> &mut GpuFrame {
        if self.kept {
            self.guard.kept.as_mut().expect("a frame kept")
        } else {
            &mut self.guard.frames[0]
        }
    }
}

impl Drop for VideoSource {
    fn drop(&mut self) {
        self.commands.send(Command::Stop).ok();
        {
            let (lock, cv) = &*self.shared;
            // A panic with a frame in hand has poisoned the lock. A second one here, while the
            // first unwinds, would end the process.
            let mut s = lock.lock().unwrap_or_else(|e| e.into_inner());
            s.generation += 1;
            cv.notify_all();
        }
        if let Some(t) = self.thread.take() {
            t.join().ok();
        }
        let mut s = self.shared.0.lock().unwrap_or_else(|e| e.into_inner());
        let kept = s.kept.take();
        for f in kept.into_iter().chain(s.frames.drain(..)) {
            f.release_after(&self.gpu.queue);
        }
    }
}

/// Decodes forwards. A `Playback::Mirrored` file is a copy laid out back to front: each frame is
/// given the media time it holds, `mirror_us` less its own.
#[allow(clippy::too_many_arguments)]
fn decode_loop(
    mut demuxer: Demuxer,
    (stream, rotation): (usize, i32),
    commands: Receiver<Command>,
    shared: &Arc<(Mutex<Shared>, Condvar)>,
    gpu: &Arc<SharedDevice>,
    hw: Option<Arc<HwDevice>>,
    importer: &FrameImporter,
    playback: Playback,
) -> Result<(), MediaError> {
    let mut decoder = VideoDecoder::new(&demuxer, stream, hw.as_deref())?;
    // The time of the last command read, until a frame past it came. Another jump can have come since,
    // also one that decodes on from here: what depends on the time goes by the newest one's,
    // `heading_us`, read under the lock (#392).
    let mut target: Option<i64> = None;
    let mut generation = 0u64;
    let mut eof = false;
    // Where the demuxer was last sent, until the first frame from there came.
    let mut landing: Option<i64> = None;
    // Whether the next packet is the first from there.
    let mut starts = false;
    loop {
        // Commands: the newest seek wins.
        loop {
            match commands.try_recv() {
                Ok(Command::Seek(t, of)) => {
                    demuxer.seek(stream, t)?;
                    decoder.flush();
                    landing = Some(t);
                    starts = true;
                    target = Some(t);
                    eof = false;
                    generation = of;
                }
                Ok(Command::Forward(t)) => target = Some(t),
                Ok(Command::Stop) | Err(TryRecvError::Disconnected) => return Ok(()),
                Err(TryRecvError::Empty) => break,
            }
        }
        // Wait for room ahead.
        {
            let (lock, cv) = &**shared;
            let s = lock.lock().unwrap();
            let s = cv
                .wait_timeout_while(s, std::time::Duration::from_millis(20), |s| {
                    s.frames.len() >= AHEAD && s.generation == generation
                })
                .unwrap()
                .0;
            if s.frames.len() >= AHEAD && s.generation == generation {
                continue;
            }
        }
        if !eof {
            match demuxer.read()? {
                Some(p) if p.stream_index() == stream => {
                    // By the newest jump's time, as below, and read under one lock with whether
                    // any is left out. A jump back and one to a later time can both have come since
                    // the last command was read: left out for its target, the frame due would be
                    // missing (#364).
                    let before = {
                        let mut s = shared.0.lock().unwrap();
                        if starts && s.generation == generation {
                            s.from_us = demuxer.packet_time_us(&p);
                        }
                        starts = false;
                        (target.is_some() && s.leaves_out)
                            .then(|| file_time(playback, s.heading_us))
                    };
                    let before = before.filter(|&t| demuxer.another_shows_by(&p, t));
                    decoder.skip_before(&p, before);
                    decoder.send(Some(&p))?
                }
                Some(_) => continue,
                None => {
                    decoder.send(None)?;
                    eof = true;
                }
            }
        }
        loop {
            let frame = match decoder.receive() {
                Ok(Some(f)) => f,
                Ok(None) => break,
                // The end of the file, or nothing there can be decoded.
                Err(e @ (MediaError::Eof | MediaError::Damaged)) => {
                    let (lock, cv) = &**shared;
                    let mut s = lock.lock().unwrap();
                    // No picture came from where the seek landed: look further back.
                    let t = file_time(playback, s.heading_us);
                    if s.generation == generation
                        && let Some(asked) = landing
                        && asked > (t - LOOK_BACK_US).max(0)
                    {
                        drop(s);
                        let back = further_back(asked.min(t), t).max(t - LOOK_BACK_US);
                        demuxer.seek(stream, back)?;
                        decoder.flush();
                        landing = Some(back);
                        starts = true;
                        eof = false;
                        break;
                    }
                    // The end of what an older seek read says nothing of the newer one's.
                    if s.generation == generation {
                        s.ended = true;
                        s.damaged = matches!(e, MediaError::Damaged).then(|| e.to_string());
                    }
                    drop(s);
                    cv.notify_all();
                    // Wait for a seek or stop; past the end there is nothing to decode on to.
                    loop {
                        match commands.recv() {
                            Ok(Command::Seek(t, of)) => {
                                demuxer.seek(stream, t)?;
                                decoder.flush();
                                landing = Some(t);
                                starts = true;
                                target = Some(t);
                                eof = false;
                                generation = of;
                                break;
                            }
                            Ok(Command::Forward(_)) => {}
                            Ok(Command::Stop) | Err(_) => return Ok(()),
                        }
                    }
                    break;
                }
                Err(e) => return Err(e),
            };
            let pts = frame.pts_us().unwrap_or(0);
            // Frames before the seek target are skipped, except the one just before it, which
            // shows at the target.
            let mut gpu_frame = importer
                .import(frame)
                .map_err(|e| MediaError::Unsupported(e.to_string()))?;
            gpu_frame.rotation = rotation;
            if let Playback::Mirrored { mirror_us } = playback {
                gpu_frame.pts_us = Some(mirror_us - pts);
            }
            let (lock, cv) = &**shared;
            let mut s = lock.lock().unwrap();
            let t = file_time(playback, s.heading_us);
            // The key frame a seek found can show after the target: the demuxer goes by decoding
            // times, and with B-frames a key frame is decoded a few frames before it shows. Then
            // the frame due comes from the key frame before it: go back further.
            if let Some(asked) = landing.take()
                && s.generation == generation
                && pts > t
                && asked > 0
            {
                drop(s);
                gpu_frame.release_after(&gpu.queue);
                let back = further_back(asked.min(t), pts);
                demuxer.seek(stream, back)?;
                decoder.flush();
                landing = Some(back);
                starts = true;
                eof = false;
                continue;
            }
            s.decoded += 1;
            if s.generation != generation {
                gpu_frame.release_after(&gpu.queue);
                continue;
            }
            if target.is_some() {
                // Not past the newest jump's time: after one back to before this frame, the one
                // before it is due, and stays.
                if pts <= t {
                    // Keep only the latest frame at or before the target.
                    for f in s.frames.drain(..) {
                        f.release_after(&gpu.queue);
                    }
                } else {
                    target = None;
                }
            }
            s.frames.push_back(gpu_frame);
            cv.notify_all();
            drop(s);
            // wgpu frees the pictures given back only when it looks at what the GPU has
            // finished, and on the way to the target nothing else may (#347).
            if target.is_some() {
                let _ = gpu.device.poll(wgpu::PollType::Poll);
            }
        }
    }
}

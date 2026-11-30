//! A video source: one decode thread for one media file, which seeks, decodes a few frames
//! ahead and hands out the frame due at a media time (docs/architecture.md, section 6).
//!
//! Frames reach the GPU without a copy when Vulkan Video decodes them, or are uploaded when the
//! software decoder does (ADR 0004). A seek flushes the decoder and decodes from the key frame
//! before the time, dropping frames until it; the frames before it that no other frame refers to
//! are not decoded at all. A seek just ahead (a frame step, a short scrub forward) keeps the frames
//! decoded and decodes on from them, without going back to the key frame. A seek that lands on a
//! key frame showing after the time (B-frames) goes back to the key frame before it.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use clipra_gpu::SharedDevice;
use clipra_media::{Demuxer, HwDevice, MediaError, StreamKind, VideoDecoder};

use crate::video_import::{FrameImporter, GpuFrame, upload_frame};

/// How many decoded frames wait ahead of the playhead.
const AHEAD: usize = 4;
/// How far past the frames decoded a seek decodes on rather than going back to the key frame
/// before it: at most this much decoding instead of up to a whole GOP.
const DECODE_ON_US: i64 = 500_000;

enum Command {
    Seek(i64),
    /// Decode on to this time: the frames decoded so far come before it.
    Forward(i64),
    Stop,
}

#[derive(Default)]
struct Shared {
    frames: VecDeque<GpuFrame>,
    /// Bumped by each seek; frames decoded for an older seek are dropped.
    generation: u64,
    ended: bool,
    error: Option<String>,
}

/// Decodes one file's video on its own thread.
pub struct VideoSource {
    commands: Sender<Command>,
    shared: Arc<(Mutex<Shared>, Condvar)>,
    thread: Option<JoinHandle<()>>,
    gpu: Arc<SharedDevice>,
}

impl VideoSource {
    /// Starts decoding `path` from `start_us` (media time).
    pub fn open(
        path: PathBuf,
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
        commands.send(Command::Seek(start_us)).ok();
        let shared = Arc::new((Mutex::new(Shared::default()), Condvar::new()));
        let thread_shared = shared.clone();
        let thread_gpu = gpu.clone();
        let thread = std::thread::Builder::new()
            .name("video source".into())
            .spawn(move || {
                let result = decode_loop(
                    demuxer,
                    (stream, rotation),
                    rx,
                    &thread_shared,
                    &thread_gpu,
                    hw,
                    &importer,
                );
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
        })
    }

    /// Jumps to `time_us` (media time): drops what is queued and decodes from there. A jump to
    /// the frames queued or a little past them (a frame step) keeps the frame showing until the
    /// one due comes, and decodes on.
    pub fn seek(&self, time_us: i64) {
        let (lock, cv) = &*self.shared;
        let mut s = lock.lock().unwrap();
        let pts = |f: &GpuFrame| f.pts_us.unwrap_or(i64::MIN);
        let forward = s.error.is_none()
            && s.frames.front().is_some_and(|f| pts(f) <= time_us)
            && s.frames
                .back()
                .is_some_and(|f| time_us - pts(f) <= DECODE_ON_US);
        if forward {
            while s.frames.len() > 1 && pts(&s.frames[1]) <= time_us {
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
        for f in s.frames.drain(..) {
            f.release_after(&self.gpu.queue);
        }
        s.ended = false;
        cv.notify_all();
        drop(s);
        self.commands.send(Command::Seek(time_us)).ok();
    }

    /// The frame showing at `time_us` (media time): the last one whose time is not after it.
    /// Older frames are given back to the decoder. `None` while the first frame after a seek is
    /// still decoding.
    pub fn frame_at(&self, time_us: i64) -> Option<GpuFrameRef<'_>> {
        let (lock, cv) = &*self.shared;
        let mut s = lock.lock().unwrap();
        while s.frames.len() > 1 && s.frames[1].pts_us.unwrap_or(i64::MIN) <= time_us {
            let old = s.frames.pop_front().unwrap();
            old.release_after(&self.gpu.queue);
            cv.notify_all();
        }
        if s.frames.is_empty() {
            return None;
        }
        Some(GpuFrameRef { guard: s })
    }

    /// Waits until the frame showing at `time_us` (media time) is settled: a later frame is
    /// decoded too, or the stream ended. Older frames are given back on the way. For readers
    /// that must show exactly the frame due (the export, tests); the preview takes what is
    /// there. Returns whether a frame is ready.
    pub fn wait_for(&self, time_us: i64, timeout: std::time::Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        let (lock, cv) = &*self.shared;
        let mut s = lock.lock().unwrap();
        loop {
            while s.frames.len() > 1 && s.frames[1].pts_us.unwrap_or(i64::MIN) <= time_us {
                let old = s.frames.pop_front().unwrap();
                old.release_after(&self.gpu.queue);
                cv.notify_all();
            }
            let later = s
                .frames
                .back()
                .is_some_and(|f| f.pts_us.unwrap_or(i64::MIN) > time_us);
            if later || s.ended || s.error.is_some() {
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

    pub fn error(&self) -> Option<String> {
        self.shared.0.lock().unwrap().error.clone()
    }
}

/// A frame borrowed from the source's queue (holds its lock, so keep it short).
pub struct GpuFrameRef<'a> {
    guard: std::sync::MutexGuard<'a, Shared>,
}

impl std::ops::Deref for GpuFrameRef<'_> {
    type Target = GpuFrame;
    fn deref(&self) -> &GpuFrame {
        &self.guard.frames[0]
    }
}

impl std::ops::DerefMut for GpuFrameRef<'_> {
    fn deref_mut(&mut self) -> &mut GpuFrame {
        &mut self.guard.frames[0]
    }
}

impl Drop for VideoSource {
    fn drop(&mut self) {
        self.commands.send(Command::Stop).ok();
        {
            let (lock, cv) = &*self.shared;
            let mut s = lock.lock().unwrap();
            s.generation += 1;
            cv.notify_all();
        }
        if let Some(t) = self.thread.take() {
            t.join().ok();
        }
        let mut s = self.shared.0.lock().unwrap();
        for f in s.frames.drain(..) {
            f.release_after(&self.gpu.queue);
        }
    }
}

fn decode_loop(
    mut demuxer: Demuxer,
    (stream, rotation): (usize, i32),
    commands: Receiver<Command>,
    shared: &Arc<(Mutex<Shared>, Condvar)>,
    gpu: &Arc<SharedDevice>,
    hw: Option<Arc<HwDevice>>,
    importer: &FrameImporter,
) -> Result<(), MediaError> {
    let mut decoder = VideoDecoder::new(&demuxer, stream, hw.as_deref())?;
    let mut target: Option<i64> = None;
    let mut generation = 0u64;
    let mut eof = false;
    // Where the demuxer was last sent, until the first frame from there came.
    let mut landing: Option<i64> = None;
    loop {
        // Commands: the newest seek wins.
        loop {
            match commands.try_recv() {
                Ok(Command::Seek(t)) => {
                    demuxer.seek(stream, t)?;
                    decoder.flush();
                    landing = Some(t);
                    target = Some(t);
                    eof = false;
                    generation = shared.0.lock().unwrap().generation;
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
                    // On the way to a seek's frame, the frames that show before it.
                    let before = target.is_some_and(|t| {
                        decoder
                            .packet_span_us(&p)
                            .is_some_and(|(_, until)| until <= t)
                    });
                    decoder.skip_non_reference(before);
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
                Err(MediaError::Eof) => {
                    let (lock, cv) = &**shared;
                    {
                        let mut s = lock.lock().unwrap();
                        // Not when a seek came meanwhile: its frames are still to come.
                        if s.generation == generation {
                            s.ended = true;
                        }
                    }
                    cv.notify_all();
                    // Wait for a seek or stop; past the end there is nothing to decode on to.
                    loop {
                        match commands.recv() {
                            Ok(Command::Seek(t)) => {
                                demuxer.seek(stream, t)?;
                                decoder.flush();
                                landing = Some(t);
                                target = Some(t);
                                eof = false;
                                generation = shared.0.lock().unwrap().generation;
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
            // The key frame a seek found can show after the target: the demuxer goes by decoding
            // times, and with B-frames a key frame is decoded a few frames before it shows. Then
            // the frame due comes from the key frame before it: go back further.
            if let Some(asked) = landing.take()
                && let Some(t) = target
                && pts > t
                && asked > 0
            {
                let back = (asked - (2 * (pts - asked)).max(200_000)).max(0);
                demuxer.seek(stream, back)?;
                decoder.flush();
                landing = Some(back);
                eof = false;
                continue;
            }
            // Frames before the seek target are skipped, except the one just before it, which
            // shows at the target.
            let mut gpu_frame = if frame.is_vulkan() {
                importer
                    .import(frame)
                    .map_err(|e| MediaError::Unsupported(e.to_string()))?
            } else {
                upload_frame(gpu, &frame).map_err(|e| MediaError::Unsupported(e.to_string()))?
            };
            gpu_frame.rotation = rotation;
            let (lock, cv) = &**shared;
            let mut s = lock.lock().unwrap();
            if s.generation != generation {
                gpu_frame.release_after(&gpu.queue);
                continue;
            }
            if let Some(t) = target {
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
        }
    }
}

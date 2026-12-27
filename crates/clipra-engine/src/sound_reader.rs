//! Where a file's sound is in its media: one reader for all that listen to it (#290, #303). The
//! mixer, Auto captions, waveforms, speech, beats and loudness read through [`SoundReader`], so
//! each finds a sound where it is heard.
//!
//! Two take only a part of it: a proxy (`proxy`) reads its picture and its sound from one
//! demuxer and follows [`LateStart`]; a reversed sound (`reversed`) trims what
//! [`SoundReader::decoded`] gives by its own rules.

use std::path::Path;

use clipra_media::{
    AudioChunk, AudioDecoder, CHANNELS, Demuxer, MediaError, SAMPLE_RATE, StreamKind,
};

const RATE: i64 = SAMPLE_RATE as i64;

/// How far before its start a sound begins to be decoded. A decoder needs what came before to
/// give a packet whole: the first one after a seek comes half faded in from AAC, or not at all
/// (FFmpeg 9.0; up to 128 ms), Opus asks for 80 ms, and a frame of an MP3 at a low bitrate has
/// parts in the five before it (130 ms).
const PREROLL_US: i64 = 200_000;

/// A first chunk this little after the start is on time: Matroska rounds times to milliseconds,
/// so there one chunk can seem to begin up to 1 ms after the one before it ended.
const ON_TIME_US: i64 = 1_000;

/// A file's sound from a moment of its media on, decoded as it is read: the first sample given
/// is the one heard there. Ends at the first error.
pub(crate) struct SoundReader {
    demuxer: Demuxer,
    decoder: AudioDecoder,
    stream: usize,
    from_us: i64,
    to_us: Option<i64>,
    start: LateStart,
    /// The silence still to give before `waiting`.
    silence: Silence,
    waiting: Option<AudioChunk>,
    ended: bool,
}

impl SoundReader {
    /// The sound of the file at `path` from `from_us` to `to_us` of its media (`None`: to its
    /// end), or `None` when it has none.
    pub(crate) fn open(
        path: &Path,
        from_us: i64,
        to_us: Option<i64>,
    ) -> Result<Option<Self>, MediaError> {
        let demuxer = Demuxer::open(path)?;
        let Some(stream) = demuxer.best_stream(StreamKind::Audio) else {
            return Ok(None);
        };
        Self::new(demuxer, stream, from_us, to_us).map(Some)
    }

    /// The sound of `stream` of an open file.
    pub(crate) fn new(
        mut demuxer: Demuxer,
        stream: usize,
        from_us: i64,
        to_us: Option<i64>,
    ) -> Result<Self, MediaError> {
        let decoder = AudioDecoder::new(&demuxer, stream)?;
        if from_us > PREROLL_US {
            demuxer.seek(stream, from_us - PREROLL_US)?;
        }
        Ok(Self {
            demuxer,
            decoder,
            stream,
            from_us,
            to_us,
            start: LateStart::new(from_us),
            silence: Silence::default(),
            waiting: None,
            ended: false,
        })
    }

    /// The next chunk as the decoder gives it, from before the start on and past the end; `None`
    /// at the end of the file.
    pub(crate) fn decoded(&mut self) -> Result<Option<AudioChunk>, MediaError> {
        loop {
            match self.decoder.receive() {
                Ok(Some(chunk)) => return Ok(Some(chunk)),
                Ok(None) => self.feed()?,
                Err(MediaError::Eof) => return Ok(None),
                Err(e) => return Err(e),
            }
        }
    }

    /// Gives the decoder the next packet of the sound.
    fn feed(&mut self) -> Result<(), MediaError> {
        while let Some(packet) = self.demuxer.read()? {
            if packet.stream_index() != self.stream {
                continue;
            }
            let at_us = self.demuxer.packet_time_us(&packet);
            self.start.packet(at_us);
            let sent = self.decoder.send(Some(&packet));
            // A damaged packet before the start is none of this sound.
            return if at_us.is_none_or(|us| us >= self.from_us) {
                sent
            } else {
                Ok(())
            };
        }
        self.decoder.send(None)
    }

    fn read(&mut self) -> Result<Option<AudioChunk>, MediaError> {
        if let Some(silent) = self.silence.next() {
            return Ok(Some(silent));
        }
        if let Some(chunk) = self.waiting.take() {
            return Ok(Some(chunk));
        }
        while let Some(mut chunk) = self.decoded()? {
            if chunk.pts_us + chunk.duration_us() <= self.from_us {
                continue;
            }
            if let Some(to_us) = self.to_us {
                let left = (to_us - chunk.pts_us) * RATE / 1_000_000;
                if left <= 0 {
                    return Ok(None);
                }
                chunk.samples.truncate(left as usize * CHANNELS);
            }
            // Drop what comes before the start, to the nearest frame: `pts_us` is rounded too.
            if chunk.pts_us < self.from_us {
                let early = (self.from_us - chunk.pts_us) * RATE;
                let skip = ((early + 500_000) / 1_000_000) as usize * CHANNELS;
                chunk.samples.drain(..skip.min(chunk.samples.len()));
                chunk.pts_us = self.from_us;
            }
            self.silence = self.start.silence_before(chunk.pts_us);
            let Some(silent) = self.silence.next() else {
                return Ok(Some(chunk));
            };
            self.waiting = Some(chunk);
            return Ok(Some(silent));
        }
        Ok(None)
    }
}

impl Iterator for SoundReader {
    type Item = Result<AudioChunk, MediaError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.ended {
            return None;
        }
        let next = self.read().transpose();
        self.ended = !matches!(next, Some(Ok(_)));
        next
    }
}

/// Tells how much silence goes before the first chunk of a sound: a file's sound can start later
/// than its picture, and is then heard later as well.
pub(crate) struct LateStart {
    from_us: i64,
    /// The time of the first packet.
    packets_from_us: Option<i64>,
    started: bool,
}

impl LateStart {
    /// For a sound that is read from `from_us` of its media on.
    pub(crate) fn new(from_us: i64) -> Self {
        Self {
            from_us,
            packets_from_us: None,
            started: false,
        }
    }

    /// Takes note of a packet that goes to the decoder, by its time.
    pub(crate) fn packet(&mut self, at_us: Option<i64>) {
        self.packets_from_us = self.packets_from_us.or(at_us);
    }

    /// The silence before the chunk at `pts_us`; none but before the first. An MP3 doesn't start
    /// late, though its first chunk is 25 ms in: that much of its first packet is the encoder's
    /// padding.
    pub(crate) fn silence_before(&mut self, pts_us: i64) -> Silence {
        let first = !std::mem::replace(&mut self.started, true);
        let late = self.packets_from_us.is_some_and(|us| us > 0);
        if first && late && pts_us > self.from_us + ON_TIME_US {
            Silence::between(self.from_us, pts_us)
        } else {
            Silence::default()
        }
    }
}

/// Silence for a stretch of media time, a second at a time: the sound of a long file can start
/// hours in.
#[derive(Default)]
pub(crate) struct Silence {
    from_us: i64,
    frames: i64,
    given: i64,
}

impl Silence {
    fn between(from_us: i64, to_us: i64) -> Self {
        Self {
            from_us,
            frames: (to_us - from_us) * RATE / 1_000_000,
            given: 0,
        }
    }
}

impl Iterator for Silence {
    type Item = AudioChunk;

    fn next(&mut self) -> Option<AudioChunk> {
        let frames = (self.frames - self.given).min(RATE);
        if frames <= 0 {
            return None;
        }
        let pts_us = self.from_us + self.given * 1_000_000 / RATE;
        self.given += frames;
        Some(AudioChunk {
            pts_us,
            samples: vec![0.0; frames as usize * CHANNELS],
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::path::PathBuf;

    pub(crate) fn media(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/media")
            .join(name)
    }

    /// Asserts that `heard`, what `who` reads of `tone-late.mp4` from `from_us` on, has its tone
    /// where it is in the file: 0.3 s in.
    pub(crate) fn assert_late(who: &str, heard: &[f32], from_us: i64) {
        let at = heard.iter().position(|s| s.abs() > 0.05);
        let at_us = at.expect("the tone is heard") as i64 * 1000 / 48;
        let off_us = at_us - (300_000 - from_us);
        assert!(
            off_us.abs() < 2_000,
            "{who} from {from_us}: {off_us} us late"
        );
    }

    /// Asserts that `heard` begins with a tone of 0.3 at its full level, 5 ms at a time for the
    /// first 100.
    pub(crate) fn assert_whole(who: &str, heard: &[f32]) {
        let quiet = heard[..4_800]
            .chunks(240)
            .position(|part| part.iter().all(|s| s.abs() < 0.25));
        assert_eq!(quiet, None, "{who}: a quiet 5 ms, counted from the start");
    }

    #[test]
    fn silence_comes_in_pieces_and_fills_the_gap() {
        let pieces: Vec<_> = Silence::between(500_000, 3_000_000)
            .map(|chunk| (chunk.pts_us, chunk.frames()))
            .collect();
        assert_eq!(
            pieces,
            [(500_000, 48_000), (1_500_000, 48_000), (2_500_000, 24_000)]
        );
    }

    /// The silence is the reader's first chunk and the sound goes on where it ends.
    #[test]
    fn a_late_sound_has_silence_before_it() {
        let reader = SoundReader::open(&media("tone-late.mp4"), 0, None).unwrap();
        let chunks: Vec<_> = reader.unwrap().map(Result::unwrap).collect();
        let (silent, sound) = (&chunks[0], &chunks[1]);
        assert_eq!(silent.pts_us, 0);
        assert!(silent.samples.iter().all(|s| *s == 0.0));
        assert!((silent.duration_us() - sound.pts_us).abs() < 100);
        assert!(sound.samples.iter().any(|s| *s != 0.0));
    }

    /// Only the first chunk can be late: a gap between two is not filled (#307).
    #[test]
    fn only_the_first_chunk_has_silence_before_it() {
        let mut start = LateStart::new(0);
        start.packet(Some(300_000));
        start.packet(Some(321_000));
        assert_eq!(
            start.silence_before(300_000).next().unwrap().frames(),
            14_400
        );
        assert!(start.silence_before(900_000).next().is_none());
    }
}

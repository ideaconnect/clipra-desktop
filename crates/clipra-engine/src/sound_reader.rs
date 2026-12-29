//! Where a file's sound is in its media: one reader for all that listen to it (#290, #303). The
//! mixer, Auto captions, waveforms, speech, beats, loudness and voice cleanup read through
//! [`SoundReader`], so each finds a sound where it is heard, after a gap or a damaged packet too
//! (#307).
//!
//! Two take only a part of it: a proxy (`proxy`) reads its picture and its sound from one
//! demuxer and follows [`Gaps`] and [`Damage`]; a reversed sound (`reversed`) trims what
//! [`SoundReader::decoded`] gives by its own rules and follows [`Gaps`].

use std::path::{Path, PathBuf};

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

/// How far a sound may fall behind its file's times before silence makes it good. A phone was seen
/// to write times up to 31 ms off, and silence at each of those would click. From 45 ms on, a sound
/// is noticed to be early (ITU-R BT.1359).
const GAP_US: i64 = 40_000;

/// A file's sound from a moment of its media on, decoded as it is read: the first sample given
/// is the one heard there. What is missing or damaged is silent, and what follows it is heard at
/// its time.
pub(crate) struct SoundReader {
    demuxer: Demuxer,
    decoder: AudioDecoder,
    stream: usize,
    from_us: i64,
    to_us: Option<i64>,
    gaps: Gaps,
    damage: Damage,
    /// Whether the decoder has given any sound.
    heard: bool,
    /// Whether a packet of the sound from the start on was read, or one without a time.
    reached: bool,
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
        Self::new(path, demuxer, stream, from_us, to_us).map(Some)
    }

    /// The sound of `stream` of the file at `path`, open already.
    pub(crate) fn new(
        path: &Path,
        mut demuxer: Demuxer,
        stream: usize,
        from_us: i64,
        to_us: Option<i64>,
    ) -> Result<Self, MediaError> {
        let mut decoder = AudioDecoder::new(&demuxer, stream)?;
        // A seek finds nothing in a file whose times stand still: it is read from its start, and
        // what comes before the clip is dropped (#359).
        if from_us > PREROLL_US && !demuxer.times_stand_still(stream) {
            demuxer.seek(stream, from_us - PREROLL_US)?;
        }
        // From after the end that the file names, there are only its own times to go by.
        if from_us > demuxer.duration_us() {
            decoder.flush();
        }
        Ok(Self {
            demuxer,
            decoder,
            stream,
            from_us,
            to_us,
            gaps: Gaps::new(from_us),
            damage: Damage::new(path),
            heard: false,
            reached: false,
            silence: Silence::default(),
            waiting: None,
            ended: false,
        })
    }

    /// The next chunk as the decoder gives it, from before the start on and past the end; `None`
    /// at the end of the file. Damaged packets are passed over, but a sound of which nothing can
    /// be decoded ends with their error, unless all that was read of it is before the start
    /// (#333).
    pub(crate) fn decoded(&mut self) -> Result<Option<AudioChunk>, MediaError> {
        loop {
            match self.decoder.receive() {
                Ok(Some(chunk)) => {
                    self.heard = true;
                    return Ok(Some(chunk));
                }
                Ok(None) => self.feed()?,
                Err(MediaError::Eof) => {
                    let error = self.damage.first.take();
                    let error = error.filter(|_| self.reached && !self.heard);
                    return error.map_or(Ok(None), Err);
                }
                Err(e) => self.damage.pass_over(e),
            }
        }
    }

    /// Gives the decoder the next packet of the sound, or tells it that there are no more.
    fn feed(&mut self) -> Result<(), MediaError> {
        let packet = loop {
            match self.demuxer.read()? {
                Some(packet) if packet.stream_index() != self.stream => {}
                packet => break packet,
            }
        };
        if let Some(packet) = &packet {
            let at_us = self.demuxer.packet_time_us(packet);
            self.reached |= at_us.is_none_or(|at_us| at_us >= self.from_us);
        }
        if let Err(e) = self.decoder.send(packet.as_ref()) {
            self.damage.pass_over(e);
        }
        Ok(())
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
            self.silence = self.gaps.silence_before(chunk.pts_us, chunk.frames());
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

/// The packets of a file's sound that can't be decoded. Each is passed over, whether the decoder
/// refuses it at once or tells of it a packet later (FLAC), and the first goes to the log.
pub(crate) struct Damage {
    file: PathBuf,
    first: Option<MediaError>,
}

impl Damage {
    pub(crate) fn new(file: &Path) -> Self {
        Self {
            file: file.to_path_buf(),
            first: None,
        }
    }

    pub(crate) fn pass_over(&mut self, error: MediaError) {
        if self.first.is_none() {
            let file = self.file.display();
            log::warn!("{file}: a part of the sound is damaged and left out: {error}");
            self.first = Some(error);
        }
    }
}

/// Tells how much silence goes before each chunk of a sound, so that it is heard at its time: a
/// file's sound can start later than its picture, and packets can be missing or damaged.
///
/// A chunk's time is held against all that was given before it, not against the end of the chunk
/// before: in times that wobble, each step forward would be made good and none taken back.
pub(crate) struct Gaps {
    from_us: i64,
    /// The frames given since then, silence too. The length of a chunk in microseconds is cut off,
    /// which adds up to 56 ms in an hour.
    given: i64,
}

impl Gaps {
    /// For a sound that is read from `from_us` of its media on.
    pub(crate) fn new(from_us: i64) -> Self {
        Self { from_us, given: 0 }
    }

    /// The silence before the next chunk, of `frames` at `pts_us`.
    pub(crate) fn silence_before(&mut self, pts_us: i64, frames: usize) -> Silence {
        let until_us = self.from_us + self.given * 1_000_000 / RATE;
        let most_us = if self.given == 0 { ON_TIME_US } else { GAP_US };
        let silence = if pts_us > until_us + most_us {
            Silence::between(until_us, pts_us)
        } else {
            Silence::default()
        };
        self.given += silence.frames + frames as i64;
        silence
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
#[path = "../tests/common/bursts.rs"]
pub(crate) mod bursts;

#[cfg(test)]
// The unit tests make only some of its copies.
#[allow(dead_code)]
#[path = "../../clipra-media/tests/common/wrong_time.rs"]
pub(crate) mod wrong_time;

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

    /// `source` with `count` bytes from `at` on overwritten, in a file of its own.
    pub(crate) fn overwritten(source: &Path, at: usize, count: usize) -> PathBuf {
        let mut bytes = std::fs::read(source).unwrap();
        for (i, byte) in bytes[at..at + count].iter_mut().enumerate() {
            *byte = (i * 37 + 11) as u8;
        }
        let name = source.file_name().unwrap().to_string_lossy();
        let file = format!("clipra-damaged-{}-{name}", crate::library::new_id());
        let file = std::env::temp_dir().join(file);
        std::fs::write(&file, bytes).unwrap();
        file
    }

    /// 10 s of speech as FLAC, whose decoder tells of a damaged packet when it is asked for the
    /// sound, not when it gets the packet; and a copy with such packets in its middle.
    pub(crate) fn speech() -> (PathBuf, PathBuf) {
        let whole = media("../golden/voice/speech.flac");
        let middle = std::fs::metadata(&whole).unwrap().len() as usize / 2;
        let damaged = overwritten(&whole, middle, 600);
        (whole, damaged)
    }

    /// Asserts that `heard`, what `who` reads of a damaged file, ends as the `whole` one does and
    /// when it does: the last second is the same, a frame earlier or later at most.
    pub(crate) fn assert_same_end(who: &str, heard: &[f32], whole: &[f32]) {
        let (frames, of) = (heard.len(), whole.len());
        assert!(frames.abs_diff(of) <= 1, "{who}: {frames} frames, not {of}");
        let last = of - 48_000;
        let same = (last - 1..=last + 1).any(|from| {
            let mut pairs = heard[from..].iter().zip(&whole[last..]);
            pairs.all(|(a, b)| (a - b).abs() < 1e-3)
        });
        assert!(same, "{who}: another sound in the last second");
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

    /// All that a reader gives of `file` from `from_us` to `to_us`, or its error.
    fn all_of(
        file: &Path,
        from_us: i64,
        to_us: Option<i64>,
    ) -> Result<Vec<AudioChunk>, MediaError> {
        SoundReader::open(file, from_us, to_us)
            .unwrap()
            .unwrap()
            .collect()
    }

    /// A damaged packet before the clip is not the clip's error (#333).
    #[test]
    fn a_clip_after_a_damaged_last_packet_has_no_sound_and_no_error() {
        let source = media("bursts-gap.mp4");
        // The data ends where the `moov` box begins: 4 bytes of its size, then its name.
        let bytes = std::fs::read(&source).unwrap();
        let moov = bytes.windows(4).rposition(|name| name == b"moov").unwrap();
        let file = overwritten(&source, moov - 8, 4);
        for to_us in [None, Some(3_900_000)] {
            let read = all_of(&file, 3_400_000, to_us);
            assert!(
                read.as_ref().is_ok_and(Vec::is_empty),
                "to {to_us:?}: {read:?}"
            );
        }
        std::fs::remove_file(file).ok();
    }

    #[test]
    fn a_sound_that_is_all_damage_is_an_error_from_any_start() {
        let tone = media("tone-440-44k.m4a");
        let bytes = std::fs::read(&tone).unwrap();
        let data = bytes.windows(4).position(|name| name == b"mdat").unwrap();
        let size = u32::from_be_bytes(bytes[data - 4..data].try_into().unwrap()) as usize;
        let file = overwritten(&tone, data + 4, size - 8);
        for from_us in [0, 100_000, 500_000] {
            let read = all_of(&file, from_us, None);
            assert!(read.is_err(), "from {from_us}: {read:?}");
        }
        std::fs::remove_file(file).ok();
    }

    /// The time of the next packet of the sound that the demuxer of a reader of `name` from
    /// `from_us` gives.
    fn lands_at_us(name: &str, from_us: i64) -> i64 {
        let mut reader = SoundReader::open(&media(name), from_us, None)
            .unwrap()
            .unwrap();
        loop {
            let packet = reader.demuxer.read().unwrap().expect("a packet is left");
            if packet.stream_index() == reader.stream {
                return reader.demuxer.packet_time_us(&packet).unwrap();
            }
        }
    }

    /// Only a file whose times stand still is read from its start (#359). The others are still
    /// sought, to 250 ms before the clip at most: no other test would notice the seek gone.
    #[test]
    fn a_file_with_times_is_sought() {
        for (name, from_us) in [
            ("tone-440-44k.m4a", 900_000),
            ("tone-ms.mkv", 900_000),
            ("bursts-16k.mp3", 1_500_000),
            ("bursts-gap.mkv", 2_000_000),
            ("speech-english-16k.wav", 20_000_000),
        ] {
            let early_us = from_us - lands_at_us(name, from_us);
            assert!(
                (0..=250_000).contains(&early_us),
                "{name}: {early_us} us before the clip"
            );
        }
        assert_eq!(lands_at_us("bursts-still.mov", 1_000_000), 0);
    }

    /// How long a chunk of AAC is, in ms.
    const CHUNK_MS: f64 = 1_024.0 / 48.0;

    /// The silences, in ms, before chunks of AAC that start at `times_ms`.
    fn silences_ms(times_ms: impl Iterator<Item = f64>) -> Vec<i64> {
        let mut gaps = Gaps::new(0);
        times_ms
            .map(|ms| gaps.silence_before((ms * 1e3) as i64, 1_024).frames / 48)
            .filter(|ms| *ms > 0)
            .collect()
    }

    #[test]
    fn the_first_chunk_is_late_from_1_ms_on_and_the_others_from_40() {
        let second = CHUNK_MS;
        assert!(silences_ms([0.9, second].into_iter()).is_empty());
        assert_eq!(silences_ms([2.0, 2.0 + second].into_iter()), [2]);
        assert!(silences_ms([0.0, second + 39.0].into_iter()).is_empty());
        assert_eq!(silences_ms([0.0, second + 41.0].into_iter()), [41]);
    }

    /// Lengths cut off to whole microseconds would be 56 ms short by the end.
    #[test]
    fn an_hour_without_a_gap_gets_no_silence() {
        let times = (0..168_750).map(|n| f64::from(n) * CHUNK_MS);
        assert!(silences_ms(times).is_empty());
    }

    /// As a phone wrote them: 10 ms late, and now and then 20.6 ms more.
    #[test]
    fn times_that_wobble_get_no_silence() {
        let late = |n: i32| match n {
            0 => 0.0,
            n if n % 11 == 5 => 30.6,
            _ => 10.0,
        };
        let times = (0..2_000).map(|n| f64::from(n) * CHUNK_MS + late(n));
        assert!(silences_ms(times).is_empty());
    }

    /// One lost packet is shorter than the limit, but the next one is not forgotten.
    #[test]
    fn single_lost_packets_add_up() {
        let kept = (0..1_200).filter(|n| n % 12 != 5);
        let silent: i64 = silences_ms(kept.map(|n| f64::from(n) * CHUNK_MS))
            .iter()
            .sum();
        let lost = (100.0 * CHUNK_MS) as i64;
        assert!(
            (lost - 45..=lost).contains(&silent),
            "{silent} ms of silence for {lost}"
        );
    }

    /// The silence before one stands for the others too: the sound is not later each time.
    #[test]
    fn chunks_with_a_late_time_are_made_good_once() {
        let late = |n: i32| if n % 100 == 50 { 60.0 } else { 0.0 };
        let times = (0..1_000).map(|n| f64::from(n) * CHUNK_MS + late(n));
        assert_eq!(silences_ms(times), [60]);
    }
}

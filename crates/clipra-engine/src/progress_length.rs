//! How far through a video a job over all its pictures is (#453).

use clipra_media::Demuxer;

/// When the picture of a video ends, from the file's start, which a job's progress over it is
/// measured against; 0 when no length is known.
#[derive(Clone, Copy)]
pub(crate) struct ProgressLength(i64);

impl ProgressLength {
    /// By the picture `stream`'s own length, which counts from its first picture, else `asset_us`,
    /// the length the import measured, else the file's. The file's comes last: a Matroska file
    /// that starts late says when it ends, not how long it is.
    pub(crate) fn of(demuxer: &Demuxer, stream: usize, asset_us: i64) -> Self {
        let info = demuxer.stream_info(stream);
        Self(if info.duration_us > 0 {
            info.start_us + info.duration_us
        } else if asset_us > 0 {
            asset_us
        } else {
            demuxer.duration_us()
        })
    }

    /// How far `time_us`, from the file's start, is on the way there, 0 to 1; 0 when no length is
    /// known.
    pub(crate) fn share(self, time_us: i64) -> f32 {
        if self.0 <= 0 {
            return 0.0;
        }
        (time_us as f64 / self.0 as f64).clamp(0.0, 1.0) as f32
    }
}

#[cfg(test)]
mod tests {
    use clipra_media::StreamKind;

    use super::*;
    use crate::sound_reader::tests::media;
    use crate::sound_reader::wrong_time::{unfinished, written};

    #[test]
    fn the_length_is_the_pictures_else_the_imports_else_the_files() {
        let unfinished_file = written(unfinished(&media("frame-numbers.mkv")));
        for (path, asset_us, share) in [
            (unfinished_file.clone(), 3_000_000, 0.5),
            (unfinished_file.clone(), 0, 0.0),
            // It says that it is 103 s long, and plays 3 s.
            (media("late-100s.mkv"), 3_000_000, 0.5),
            (media("late-100s.mkv"), 0, 1.5 / 103.0),
            // 1 s of picture, 3 s of sound.
            (media("bursts-gap.mp4"), 3_000_000, 1.0),
            // 3 s of picture, which starts 21 ms after the sound.
            (media("frame-numbers.mts"), 0, 1.5 / 3.021_333),
        ] {
            let demuxer = Demuxer::open(&path).unwrap();
            let stream = demuxer.best_stream(StreamKind::Video).unwrap();
            let got = ProgressLength::of(&demuxer, stream, asset_us).share(1_500_000);
            assert!(
                (got - share).abs() < 0.001,
                "{path:?}, {asset_us} us: {got}, not {share}"
            );
        }
        std::fs::remove_file(unfinished_file).ok();
    }
}

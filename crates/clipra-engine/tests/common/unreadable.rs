//! A file that can't be read from some place on, without a stand-in (#423, #432).

use std::path::{Path, PathBuf};

/// `name`, 3 s of `tests/media` in fragments of a second, with the first packet of the second
/// fragment given a size no file has, written into `dir`: from 1 s on FFmpeg answers "Cannot
/// allocate memory". The files are
///
/// - `frame-numbers-fragments.mp4`, the pictures of `golden/frame-numbers.mp4` (60 a second):
///   `ffmpeg -i frame-numbers.mp4 -c copy -movflags frag_keyframe+empty_moov+default_base_moof
///   -bitexact frame-numbers-fragments.mp4`;
/// - `tone-fragments.m4a`, a tone of 440 Hz: `ffmpeg -f lavfi -i
///   "sine=frequency=440:sample_rate=48000:duration=3" -c:a aac -b:a 48k -frag_duration 1000000
///   -movflags empty_moov+default_base_moof -bitexact tone-fragments.m4a`.
pub fn unreadable_from_1s(dir: &Path, name: &str) -> PathBuf {
    let whole = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/media")
        .join(name);
    let mut bytes = std::fs::read(whole).unwrap();
    // A fragment's `trun` box lists its packets: 20 bytes past the name, the first one's size.
    let (at, _) = bytes
        .windows(4)
        .enumerate()
        .filter(|(_, name)| *name == b"trun")
        .nth(1)
        .expect("a second fragment");
    bytes[at + 20..at + 24].fill(0xff);
    let path = dir.join(format!("unreadable-{name}"));
    std::fs::write(&path, bytes).unwrap();
    path
}

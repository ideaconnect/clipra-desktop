//! A video that can't be read from some place on, without a stand-in (#423).

use std::path::{Path, PathBuf};

/// `golden/frame-numbers.mp4` (3 s at 60 pictures a second) in fragments of a second, with the
/// first packet of the second fragment given a size no file has, written into `dir`: from 1 s
/// on FFmpeg answers "Cannot allocate memory". The fragments are from
/// `ffmpeg -i frame-numbers.mp4 -c copy -movflags frag_keyframe+empty_moov+default_base_moof
/// -bitexact frame-numbers-fragments.mp4`.
pub fn unreadable_from_1s(dir: &Path) -> PathBuf {
    let whole =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/media/frame-numbers-fragments.mp4");
    let mut bytes = std::fs::read(whole).unwrap();
    // A fragment's `trun` box lists its packets: 20 bytes past the name, the first one's size.
    let (at, _) = bytes
        .windows(4)
        .enumerate()
        .filter(|(_, name)| *name == b"trun")
        .nth(1)
        .expect("a second fragment");
    bytes[at + 20..at + 24].fill(0xff);
    let path = dir.join("unreadable.mp4");
    std::fs::write(&path, bytes).unwrap();
    path
}

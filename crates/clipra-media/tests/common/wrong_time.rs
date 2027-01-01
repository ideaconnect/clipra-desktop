//! Copies of `tests/media/bursts-gap.mkv` with one wrong time, or another length (#333). Its
//! audio clusters start at [`CLUSTER_MS`]. Copies with a wrong time of a picture (#355) are made
//! of it and of `tests/media/frame-numbers.mts`, and those with a wrong time inside the file's
//! length (#376) of it, of `tests/media/frame-numbers.mkv`, whose clusters start at every half
//! second, and of `tests/media/frame-numbers-between.mkv`, whose clusters can start and end between
//! two B-frames.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// When each cluster starts, in ms.
pub const CLUSTER_MS: [u16; 8] = [0, 384, 704, 1_322, 1_706, 2_090, 2_474, 2_858];

/// The clusters whose time the tests make wrong. Cluster 0's time is one byte long, and cluster 3
/// follows the gap: nothing tells how long that was.
pub const LATE_CLUSTERS: [usize; 6] = [1, 2, 4, 5, 6, 7];

/// Where `needle` first is in `bytes`.
fn find(bytes: &[u8], needle: &[u8]) -> usize {
    bytes
        .windows(needle.len())
        .position(|w| w == needle)
        .unwrap_or_else(|| panic!("no {needle:02x?} in the file"))
}

/// The file at `path` with cluster `cluster` 32.768 s late: the top bit of its time, the two
/// bytes after `e7 82`.
pub fn late_stretch(path: &Path, cluster: usize) -> Vec<u8> {
    let mut bytes = std::fs::read(path).unwrap();
    let [high, low] = CLUSTER_MS[cluster].to_be_bytes();
    let at = find(&bytes, &[0xe7, 0x82, high, low]);
    bytes[at + 2] |= 0x80;
    bytes
}

/// The file at `path` with its first (`packet` 0) or second (1) packet of sound 16.384 s late.
/// The first one holds only the encoder's padding, so the second is the first sound.
pub fn late_packet(path: &Path, packet: usize) -> Vec<u8> {
    let mut bytes = std::fs::read(path).unwrap();
    // A block of track 2: its number, its time after the cluster's in two bytes, its flags.
    let at = find(&bytes, &[0x82, 0x00, [0x00, 0x15][packet], 0x80]);
    bytes[at + 1] |= 0x40;
    bytes
}

/// The pictures of `bursts-gap.mkv` whose time the tests make wrong, at 30 a second: each with
/// its block, which is its track, its time after the cluster's in two bytes, and its flags.
/// Picture 15 is a key frame and 29 the last.
pub const LATE_PICTURES: [(usize, [u8; 4]); 4] = [
    (4, [0x81, 0x00, 0x85, 0x00]),
    (10, [0x81, 0x01, 0x4d, 0x00]),
    (15, [0x81, 0x00, 0x74, 0x80]),
    (29, [0x81, 0x01, 0x07, 0x00]),
];

/// The file at `path` with the picture of `block` ([`LATE_PICTURES`]) 16.384 s late.
pub fn late_picture(path: &Path, block: [u8; 4]) -> Vec<u8> {
    let mut bytes = std::fs::read(path).unwrap();
    let at = find(&bytes, &block);
    bytes[at + 1] |= 0x40;
    bytes
}

/// Where each packet of the picture starts in the bytes of `frame-numbers.mts`, in decoding
/// order. From there, bytes 9 to 13 hold the time it shows at: `0x0e` in byte 9 is its top
/// three bits (hours), `0x04` in byte 11 is 0.728 s and `0x02` there 0.364 s.
pub fn picture_packets(bytes: &[u8]) -> Vec<usize> {
    bytes
        .windows(4)
        .enumerate()
        .filter(|(_, w)| *w == [0x00, 0x00, 0x01, 0xe0])
        .map(|(at, _)| at)
        .collect()
}

/// The file at `path` saying that it is `ms` long (0: saying nothing).
pub fn said_length(path: &Path, ms: f64) -> Vec<u8> {
    let mut bytes = std::fs::read(path).unwrap();
    // `Duration`, a big-endian `f64` of 8 bytes, in ms.
    let at = find(&bytes, &[0x44, 0x89, 0x88]) + 3;
    bytes[at..at + 8].copy_from_slice(&ms.to_be_bytes());
    bytes
}

/// The file at `path` as a recording that was never finished, as when the recorder is killed: it
/// says no length, and the list of its places (`Cues`), which is written last, is not there (#448).
pub fn unfinished(path: &Path) -> Vec<u8> {
    let mut bytes = said_length(path, 0.0);
    // The last one: `SeekHead` names it further up.
    let cues = [0x1c, 0x53, 0xbb, 0x6b];
    let at = bytes.windows(4).rposition(|w| w == cues);
    bytes.truncate(at.expect("no `Cues` in the file"));
    bytes
}

/// The file at `path` saying that it is 40 s long, with each cluster of `late` as late as it says:
/// (when the cluster starts, by how much it is moved), in ms. No time is after the file's end. One
/// moved by `0 - ms` in wrapping numbers is that much too early.
pub fn late_inside(path: &Path, late: &[(u16, u16)]) -> Vec<u8> {
    let mut bytes = said_length(path, 40_000.0);
    // The last first, as a moved one can say what a later one does.
    for &(start_ms, late_ms) in late.iter().rev() {
        let [high, low] = start_ms.to_be_bytes();
        let at = find(&bytes, &[0xe7, 0x82, high, low]) + 2;
        bytes[at..at + 2].copy_from_slice(&start_ms.wrapping_add(late_ms).to_be_bytes());
    }
    bytes
}

/// `bytes` of a Matroska file with every time in it `times` as late, 16 at most.
pub fn slower(mut bytes: Vec<u8>, times: u32) -> Vec<u8> {
    // `TimestampScale`, what one is in ns: 1 ms.
    let at = find(&bytes, &[0x2a, 0xd7, 0xb1, 0x83, 0x0f, 0x42, 0x40]) + 4;
    bytes[at..at + 3].copy_from_slice(&(times * 1_000_000).to_be_bytes()[1..]);
    bytes
}

/// `bytes` in a Matroska file of their own.
pub fn written(bytes: Vec<u8>) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let name = format!("clipra-wrong-time-{}-{n}.mkv", std::process::id());
    let path = std::env::temp_dir().join(name);
    std::fs::write(&path, bytes).unwrap();
    path
}

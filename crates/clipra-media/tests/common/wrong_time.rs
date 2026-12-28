//! Copies of `tests/media/bursts-gap.mkv` with one wrong time, or another length (#333). Its
//! audio clusters start at [`CLUSTER_MS`].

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

/// The file at `path` saying that it is `ms` long (0: saying nothing).
pub fn said_length(path: &Path, ms: f64) -> Vec<u8> {
    let mut bytes = std::fs::read(path).unwrap();
    // `Duration`, a big-endian `f64` of 8 bytes, in ms.
    let at = find(&bytes, &[0x44, 0x89, 0x88]) + 3;
    bytes[at..at + 8].copy_from_slice(&ms.to_be_bytes());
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

//! Copies of a test video with damaged packets (#325).

use std::ops::Range;
use std::path::Path;

/// The bytes of the MP4 at `path`, whose one track is its picture, with the packets `which`
/// (counted in decoding order) overwritten.
pub fn damaged(path: &Path, which: Range<usize>) -> Vec<u8> {
    let mut bytes = std::fs::read(path).unwrap();
    // One track: its packets lie one after another in `mdat`, and `stsz` lists their sizes:
    // version and flags, 0 as they differ, how many there are, then each.
    let after = |name: &[u8]| bytes.windows(4).position(|w| w == name).unwrap() + 4;
    let (sizes, mut at) = (after(b"stsz"), after(b"mdat"));
    let word = |bytes: &[u8], at: usize| {
        u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize
    };
    let count = word(&bytes, sizes + 8);
    assert!(which.end <= count, "{count} packets");
    for i in 0..count {
        let size = word(&bytes, sizes + 12 + 4 * i);
        if which.contains(&i) {
            bytes[at..at + size].fill(0xff);
        }
        at += size;
    }
    bytes
}

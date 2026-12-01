//! The media id (ADR 0003): SHA-256 over the file size as decimal text, the first megabyte and
//! the last megabyte. Stable for the same file wherever it lives, and the same as the mobile
//! `MediaInspector.fingerprint`, so a project from the phone relinks to the same files here.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use sha2::{Digest, Sha256};

/// Bytes read from each end of the file.
const SAMPLE_BYTES: u64 = 1 << 20;

/// The fingerprint of the file at `path`, and its size in bytes.
pub fn fingerprint(path: &Path) -> io::Result<(String, u64)> {
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    fingerprint_reader(&mut file, size)
}

/// The fingerprint of `size` bytes readable from `reader`.
pub fn fingerprint_reader<R: Read + Seek>(reader: &mut R, size: u64) -> io::Result<(String, u64)> {
    let mut digest = Sha256::new();
    digest.update(size.to_string().as_bytes());
    let mut buffer = vec![0u8; SAMPLE_BYTES as usize];
    for position in [0, size.saturating_sub(SAMPLE_BYTES)] {
        reader.seek(SeekFrom::Start(position))?;
        let mut filled = 0;
        while filled < buffer.len() {
            let n = reader.read(&mut buffer[filled..])?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        digest.update(&buffer[..filled]);
    }
    let hex = digest
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok((hex, size))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn small_files_are_read_twice() {
        // Under a megabyte, both samples are the whole file: sha256("5" + "hello" + "hello").
        let (id, size) = fingerprint_reader(&mut Cursor::new(b"hello".to_vec()), 5).unwrap();
        assert_eq!(size, 5);
        let mut expected = Sha256::new();
        expected.update(b"5hellohello");
        let expected: String = expected
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(id, expected);
    }

    #[test]
    fn large_files_use_both_ends() {
        let mut data = vec![0u8; 3 << 20];
        data[0] = 1;
        let (a, _) = fingerprint_reader(&mut Cursor::new(data.clone()), data.len() as u64).unwrap();
        data[(1 << 20) + 5] = 9; // the middle is not sampled
        let (b, _) = fingerprint_reader(&mut Cursor::new(data.clone()), data.len() as u64).unwrap();
        assert_eq!(a, b);
        *data.last_mut().unwrap() = 7;
        let (c, _) = fingerprint_reader(&mut Cursor::new(data.clone()), data.len() as u64).unwrap();
        assert_ne!(a, c);
    }
}

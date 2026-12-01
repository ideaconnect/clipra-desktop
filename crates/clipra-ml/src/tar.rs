//! Reads a tar stream (ustar), enough for DeepFilterNet's model archive: regular files with
//! their names and sizes. Ported from the mobile `TarReader.kt`.

use std::io::{self, Read};

const BLOCK: usize = 512;

/// Calls `on_file` for each regular file of `input` with its name, its size and a reader of
/// exactly its bytes. Whatever `on_file` leaves unread is skipped.
pub(crate) fn read<R, E, F>(mut input: R, mut on_file: F) -> Result<(), E>
where
    R: Read,
    E: From<io::Error>,
    F: FnMut(&str, u64, &mut dyn Read) -> Result<(), E>,
{
    let mut header = [0u8; BLOCK];
    loop {
        if !read_block(&mut input, &mut header)? {
            return Ok(());
        }
        if header.iter().all(|&b| b == 0) {
            return Ok(());
        }
        let name = format!("{}{}", prefix(&header), text(&header, 0, 100));
        let size = octal(&header, 124, 12)?;
        let kind = header[156];
        let mut data = Limited {
            input: &mut input,
            left: size,
        };
        if kind == b'0' || kind == 0 {
            on_file(&name, size, &mut data)?;
        }
        data.skip_rest()?;
        let padding = (BLOCK as u64 - size % BLOCK as u64) % BLOCK as u64;
        skip_fully(&mut input, padding)?;
    }
}

fn prefix(header: &[u8; BLOCK]) -> String {
    let magic = text(header, 257, 6);
    let prefix = if magic.starts_with("ustar") {
        text(header, 345, 155)
    } else {
        String::new()
    };
    if prefix.is_empty() {
        prefix
    } else {
        format!("{prefix}/")
    }
}

fn text(header: &[u8; BLOCK], from: usize, length: usize) -> String {
    let field = &header[from..from + length];
    let end = field.iter().position(|&b| b == 0).unwrap_or(length);
    String::from_utf8_lossy(&field[..end]).into_owned()
}

fn octal(header: &[u8; BLOCK], from: usize, length: usize) -> io::Result<u64> {
    let text = text(header, from, length);
    let digits = text.trim();
    if digits.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(digits, 8).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Bad tar size: {digits}"),
        )
    })
}

/// False at a clean end of stream; an error when a block is cut short.
fn read_block(input: &mut impl Read, block: &mut [u8; BLOCK]) -> io::Result<bool> {
    let mut read = 0;
    while read < block.len() {
        let n = match input.read(&mut block[read..]) {
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if n == 0 {
            if read == 0 {
                return Ok(false);
            }
            return Err(truncated("Truncated tar header"));
        }
        read += n;
    }
    Ok(true)
}

fn skip_fully(input: &mut impl Read, count: u64) -> io::Result<()> {
    let copied = io::copy(&mut input.take(count), &mut io::sink())?;
    if copied < count {
        return Err(truncated("Truncated tar entry"));
    }
    Ok(())
}

fn truncated(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::UnexpectedEof, message)
}

/// One entry's bytes, without consuming the rest of the archive.
struct Limited<'a, R: Read> {
    input: &'a mut R,
    left: u64,
}

impl<R: Read> Limited<'_, R> {
    fn skip_rest(&mut self) -> io::Result<()> {
        skip_fully(self.input, self.left)?;
        self.left = 0;
        Ok(())
    }
}

impl<R: Read> Read for Limited<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.left == 0 || buf.is_empty() {
            return Ok(0);
        }
        let max = buf
            .len()
            .min(usize::try_from(self.left).unwrap_or(usize::MAX));
        let n = self.input.read(&mut buf[..max])?;
        if n == 0 {
            return Err(truncated("Truncated tar entry"));
        }
        self.left -= n as u64;
        Ok(n)
    }
}

/// A minimal ustar archive of regular files, for tests.
#[cfg(test)]
pub(crate) fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut tar = Vec::new();
    for (name, data) in files {
        let mut header = [0u8; BLOCK];
        header[..name.len()].copy_from_slice(name.as_bytes());
        let size = format!("{:011o}", data.len());
        header[124..124 + size.len()].copy_from_slice(size.as_bytes());
        header[156] = b'0';
        header[257..262].copy_from_slice(b"ustar");
        tar.extend_from_slice(&header);
        tar.extend_from_slice(data);
        tar.resize(tar.len() + (BLOCK - data.len() % BLOCK) % BLOCK, 0);
    }
    tar.resize(tar.len() + 2 * BLOCK, 0);
    tar
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(tar: &[u8]) -> io::Result<Vec<(String, Vec<u8>)>> {
        let mut found = Vec::new();
        read(
            tar,
            |name: &str, size, data: &mut dyn Read| -> io::Result<()> {
                let mut bytes = Vec::new();
                data.read_to_end(&mut bytes)?;
                assert_eq!(size, bytes.len() as u64);
                found.push((name.to_owned(), bytes));
                Ok(())
            },
        )?;
        Ok(found)
    }

    #[test]
    fn reads_each_file_with_its_bytes() {
        let big: Vec<u8> = (0..1500u32).map(|i| (i % 251) as u8).collect();
        let tar = archive(&[("a/one.txt", b"one"), ("a/big.bin", &big), ("empty", b"")]);
        let found = entries(&tar).unwrap();
        assert_eq!(
            vec![
                ("a/one.txt".to_owned(), b"one".to_vec()),
                ("a/big.bin".to_owned(), big),
                ("empty".to_owned(), Vec::new()),
            ],
            found
        );
    }

    #[test]
    fn unread_entries_are_skipped() {
        let tar = archive(&[("skip", &[7u8; 700]), ("keep", b"kept")]);
        let mut kept = Vec::new();
        read(
            &tar[..],
            |name: &str, _, data: &mut dyn Read| -> io::Result<()> {
                if name == "keep" {
                    data.read_to_end(&mut kept)?;
                }
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(b"kept".to_vec(), kept);
    }

    #[test]
    fn the_ustar_prefix_is_part_of_the_name() {
        let mut tar = archive(&[("enc.onnx", b"x")]);
        tar[345..355].copy_from_slice(b"tmp/export");
        let found = entries(&tar).unwrap();
        assert_eq!("tmp/export/enc.onnx", found[0].0);
    }

    #[test]
    fn a_truncated_archive_is_an_error() {
        let tar = archive(&[("file", &[1u8; 1000])]);
        assert!(entries(&tar[..800]).is_err());
        assert!(entries(&tar[..100]).is_err());
    }

    #[test]
    fn folders_and_links_are_not_files() {
        let mut tar = archive(&[("dir/", b""), ("file", b"f")]);
        tar[156] = b'5';
        let found = entries(&tar).unwrap();
        assert_eq!(vec![("file".to_owned(), b"f".to_vec())], found);
    }
}

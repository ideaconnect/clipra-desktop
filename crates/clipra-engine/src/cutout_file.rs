//! The person masks of one media (#50), made once and kept in the cache: for each frame a
//! 256 x 256 grid of confidences (0 to 255) that the pixel shows a person, with the frame's media
//! time and the share of the picture people take. The file format is the mobile one
//! (`CutoutMasks.kt`): "CLPM", version, grid side; the zlib-deflated frames; the index (count,
//! then per frame time, offset, length, coverage); the index's offset and "CLPM" again. All
//! numbers big-endian.

use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Mutex;

use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;

use crate::partial_file::PartialFile;
use crate::render::media::{CutoutMasks, MASK_SIZE};

const MAGIC: u32 = 0x434C_504D; // "CLPM"
const VERSION: u32 = 1;
const HEADER_BYTES: u64 = 12;
const FOOTER_BYTES: u64 = 12;
const ENTRY_BYTES: u64 = 21;
/// A person counts as found from about 2 % of the picture (5 of 255).
const FOUND: u8 = 5;

/// Masks read from a file; frames are inflated on demand.
#[derive(Debug)]
pub struct MaskFile {
    file: Mutex<File>,
    times: Vec<i64>,
    offsets: Vec<u64>,
    lengths: Vec<u32>,
    coverages: Vec<u8>,
}

impl MaskFile {
    /// The masks in `path`, or `None` when there are none or the file cannot be read.
    pub fn open(path: &Path) -> Option<Self> {
        let mut file = File::open(path).ok()?;
        let len = file.metadata().ok()?.len();
        let u32_at = |f: &mut File| -> Option<u32> {
            let mut b = [0u8; 4];
            f.read_exact(&mut b).ok()?;
            Some(u32::from_be_bytes(b))
        };
        if u32_at(&mut file)? != MAGIC
            || u32_at(&mut file)? != VERSION
            || u32_at(&mut file)? as usize != MASK_SIZE
        {
            return None;
        }
        file.seek(SeekFrom::Start(len.checked_sub(FOOTER_BYTES)?))
            .ok()?;
        let mut b8 = [0u8; 8];
        file.read_exact(&mut b8).ok()?;
        let index_at = u64::from_be_bytes(b8);
        if u32_at(&mut file)? != MAGIC {
            return None;
        }
        file.seek(SeekFrom::Start(index_at)).ok()?;
        let count = u32_at(&mut file)? as u64;
        if count == 0 || index_at + 4 + count * ENTRY_BYTES + FOOTER_BYTES != len {
            return None;
        }
        let mut entries = vec![0u8; (count * ENTRY_BYTES) as usize];
        file.read_exact(&mut entries).ok()?;
        let (mut times, mut offsets, mut lengths, mut coverages) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for e in entries.as_chunks::<{ ENTRY_BYTES as usize }>().0 {
            times.push(i64::from_be_bytes(e[0..8].try_into().ok()?));
            offsets.push(u64::from_be_bytes(e[8..16].try_into().ok()?));
            lengths.push(u32::from_be_bytes(e[16..20].try_into().ok()?));
            coverages.push(e[20]);
        }
        Some(Self {
            file: Mutex::new(file),
            times,
            offsets,
            lengths,
            coverages,
        })
    }
}

impl CutoutMasks for MaskFile {
    fn times_us(&self) -> &[i64] {
        &self.times
    }

    fn found(&self) -> bool {
        self.coverages.iter().any(|&c| c >= FOUND)
    }

    fn frame(&self, index: usize, out: &mut [u8]) {
        assert_eq!(out.len(), MASK_SIZE * MASK_SIZE);
        let mut compressed = vec![0u8; self.lengths[index] as usize];
        {
            let mut file = self.file.lock().unwrap();
            if file.seek(SeekFrom::Start(self.offsets[index])).is_err()
                || file.read_exact(&mut compressed).is_err()
            {
                out.fill(0);
                return;
            }
        }
        if ZlibDecoder::new(&compressed[..]).read_exact(out).is_err() {
            out.fill(0);
        }
    }
}

/// Writes masks frame by frame into a part file, which [`MaskWriter::finish`] puts in place.
pub struct MaskWriter {
    out: BufWriter<File>,
    /// Below `out`, as fields are dropped in order: the file is closed before it is deleted.
    part: PartialFile,
    written: u64,
    times: Vec<i64>,
    offsets: Vec<u64>,
    lengths: Vec<u32>,
    coverages: Vec<u8>,
}

impl MaskWriter {
    pub fn create(target: &Path) -> std::io::Result<Self> {
        let part = PartialFile::beside(target)?;
        let mut out = BufWriter::new(File::create(part.path())?);
        out.write_all(&MAGIC.to_be_bytes())?;
        out.write_all(&VERSION.to_be_bytes())?;
        out.write_all(&(MASK_SIZE as u32).to_be_bytes())?;
        Ok(Self {
            out,
            part,
            written: HEADER_BYTES,
            times: Vec::new(),
            offsets: Vec::new(),
            lengths: Vec::new(),
            coverages: Vec::new(),
        })
    }

    /// Adds the mask of the frame at `time_us`; frames come in time order.
    pub fn add(&mut self, time_us: i64, mask: &[u8]) -> std::io::Result<()> {
        assert_eq!(mask.len(), MASK_SIZE * MASK_SIZE);
        assert!(
            self.times.last().is_none_or(|&last| time_us > last),
            "frames in time order"
        );
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(mask)?;
        let compressed = encoder.finish()?;
        self.out.write_all(&compressed)?;
        self.times.push(time_us);
        self.offsets.push(self.written);
        self.lengths.push(compressed.len() as u32);
        let person = mask.iter().filter(|&&v| v >= 128).count();
        self.coverages.push((person * 255 / mask.len()) as u8);
        self.written += compressed.len() as u64;
        Ok(())
    }

    /// Throws the unfinished file away (a stopped or failed run leaves no file), as dropping
    /// the writer does.
    pub fn discard(self) {}

    /// Writes the index and puts the file in place.
    pub fn finish(mut self) -> std::io::Result<()> {
        self.out
            .write_all(&(self.times.len() as u32).to_be_bytes())?;
        for i in 0..self.times.len() {
            self.out.write_all(&self.times[i].to_be_bytes())?;
            self.out.write_all(&self.offsets[i].to_be_bytes())?;
            self.out.write_all(&self.lengths[i].to_be_bytes())?;
            self.out.write_all(&[self.coverages[i]])?;
        }
        self.out.write_all(&self.written.to_be_bytes())?;
        self.out.write_all(&MAGIC.to_be_bytes())?;
        self.out.flush()?;
        self.part.keep()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::partial_file::tests::names_in;

    /// Two Clipra windows can cut out one media at once (#308).
    #[test]
    fn two_writers_of_one_file_leave_each_other_alone() {
        let dir = std::env::temp_dir().join(format!("clipra-masks-{}", crate::library::new_id()));
        let path = dir.join("m.masks");
        let nobody = vec![0u8; MASK_SIZE * MASK_SIZE];
        let person = vec![255u8; MASK_SIZE * MASK_SIZE];
        let read_back = |times: &[i64], mask: &[u8]| {
            let masks = MaskFile::open(&path).unwrap();
            assert_eq!(masks.times_us(), times);
            let mut out = vec![7u8; MASK_SIZE * MASK_SIZE];
            masks.frame(1, &mut out);
            assert_eq!(out, mask);
        };
        let mut one = MaskWriter::create(&path).unwrap();
        let mut two = MaskWriter::create(&path).unwrap();
        one.add(0, &person).unwrap();
        two.add(0, &nobody).unwrap();
        one.add(33_333, &person).unwrap();
        two.add(40_000, &nobody).unwrap();
        one.finish().unwrap();
        read_back(&[0, 33_333], &person);
        two.finish().unwrap();
        read_back(&[0, 40_000], &nobody);

        // One that is thrown away takes only its own file with it.
        let stopped = MaskWriter::create(&path).unwrap();
        let mut going = MaskWriter::create(&path).unwrap();
        going.add(0, &person).unwrap();
        stopped.discard();
        going.add(50_000, &person).unwrap();
        going.finish().unwrap();
        read_back(&[0, 50_000], &person);
        assert_eq!(names_in(&dir), ["m.masks"]);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn writes_and_reads_masks() {
        let path =
            std::env::temp_dir().join(format!("clipra-masks-{}.masks", crate::library::new_id()));
        let mut writer = MaskWriter::create(&path).unwrap();
        let empty = vec![0u8; MASK_SIZE * MASK_SIZE];
        let mut person = empty.clone();
        person[..MASK_SIZE * 64].fill(255);
        writer.add(0, &empty).unwrap();
        writer.add(33_333, &person).unwrap();
        writer.finish().unwrap();

        let masks = MaskFile::open(&path).unwrap();
        assert_eq!(masks.times_us(), [0, 33_333]);
        assert!(masks.found());
        let mut out = vec![7u8; MASK_SIZE * MASK_SIZE];
        assert_eq!(masks.frame_at(40_000, &mut out), 1);
        assert_eq!(out, person);
        assert_eq!(masks.frame_at(10, &mut out), 0);
        assert_eq!(out, empty);
        std::fs::remove_file(path).ok();
    }
}

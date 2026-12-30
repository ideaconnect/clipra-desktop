//! What an H.264 packet says about the picture that it starts with (ITU-T H.264, sections 7.3, 7.4
//! and 9.1).

/// How many bytes the length before each NAL unit has, as the stream's `extradata` says: an MP4's
/// or a Matroska file's (an `avcC` box). `None` where start codes part the units, as in a
/// transport stream.
pub(crate) fn length_bytes(extradata: &[u8]) -> Option<usize> {
    match extradata {
        [1, _, _, _, sizes, _, ..] => Some(usize::from(sizes & 3) + 1),
        _ => None,
    }
}

/// Whether the first picture of `packet` refers to earlier ones: a slice of it is predicted (P, B
/// or SP). At such a picture a decoder can start only where the encoder spreads its key frames
/// over several pictures (intra refresh), and shows nothing before it has them all. `None` when
/// the packet has no slice of a known type: it says nothing of a picture. `length_bytes` is what
/// [`length_bytes`] says of the stream.
///
/// A packet can hold both fields of a picture. The second one may refer to the first, so it
/// doesn't count.
pub(crate) fn needs_earlier(packet: &[u8], length_bytes: Option<usize>) -> Option<bool> {
    let mut sliced = false;
    for unit in Units(packet, length_bytes) {
        let Some((first_mb, slice_type)) = slice(unit) else {
            continue;
        };
        // Another picture's first slice.
        if sliced && first_mb == 0 {
            return Some(false);
        }
        // 0 to 4 are P, B, I, SP and SI, and 5 to 9 the same where the whole picture is of it.
        match slice_type {
            0 | 1 | 3 | 5 | 6 | 8 => return Some(true),
            2 | 4 | 7 | 9 => sliced = true,
            _ => {}
        }
    }
    sliced.then_some(false)
}

/// The NAL units of a packet, up to one that doesn't fit into it.
struct Units<'a>(&'a [u8], Option<usize>);

impl<'a> Iterator for Units<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<&'a [u8]> {
        let Self(left, length_bytes) = self;
        let (unit, rest) = match *length_bytes {
            Some(bytes) => {
                let (length, rest) = left.split_at_checked(bytes)?;
                let length = length.iter().fold(0, |n, &b| n << 8 | usize::from(b));
                rest.split_at_checked(length)?
            }
            None => {
                let start_code = |data: &[u8]| data.windows(3).position(|w| w == [0, 0, 1]);
                let unit = &left[start_code(left)? + 3..];
                unit.split_at(start_code(unit).unwrap_or(unit.len()))
            }
        };
        *left = rest;
        Some(unit)
    }
}

/// The first two numbers of the header of the slice in `unit`: the macroblock it starts with
/// (`first_mb_in_slice`) and `slice_type`. `None` when it holds something else.
fn slice(unit: &[u8]) -> Option<(u64, u64)> {
    let (header, data) = unit.split_first()?;
    // A slice, the first part of one stored in three, and one of an IDR picture.
    if !matches!(header & 0x1f, 1 | 2 | 5) {
        return None;
    }
    // Both take 42 bits at most. A byte that only keeps the data from looking like a start code
    // can't come among them: that takes a picture of four million macroblocks.
    let mut bytes = [0; 8];
    let length = data.len().min(8);
    bytes[..length].copy_from_slice(&data[..length]);
    let mut bits = u64::from_be_bytes(bytes);
    Some((exp_golomb(&mut bits)?, exp_golomb(&mut bits)?))
}

/// Takes the number that `bits` starts with, from the top: as many zeros as it has bits after its
/// first 1, then those, one more than the number (`ue(v)`).
fn exp_golomb(bits: &mut u64) -> Option<u64> {
    let zeros = bits.leading_zeros();
    if zeros > 31 {
        return None;
    }
    let length = 2 * zeros + 1;
    let number = (*bits >> (64 - length)) - 1;
    *bits <<= length;
    Some(number)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::demux::{Demuxer, StreamKind};

    /// The packets of the picture in `tests/{file}`, whether each is a key packet, and
    /// [`length_bytes`] of it.
    fn packets(file: &str) -> (Vec<(Vec<u8>, bool)>, Option<usize>) {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests")
            .join(file);
        let mut demuxer = Demuxer::open(&path).unwrap();
        let stream = demuxer.best_stream(StreamKind::Video).unwrap();
        // SAFETY: the parameters and each packet live as long as they are read here.
        let bytes = |data: *const u8, size: i32| unsafe {
            std::slice::from_raw_parts(data, size as usize).to_vec()
        };
        let extradata = unsafe {
            let params = &*(*demuxer.stream(stream)).codecpar;
            bytes(params.extradata, params.extradata_size)
        };
        let mut packets = Vec::new();
        while let Some(packet) = demuxer.read().unwrap() {
            if packet.stream_index() == stream {
                let raw = unsafe { &*packet.ptr };
                packets.push((bytes(raw.data, raw.size), packet.is_key()));
            }
        }
        (packets, length_bytes(&extradata))
    }

    /// The key packets, counted from 0, whose picture needs earlier ones.
    fn key_packets_that_need_earlier(
        packets: &[(Vec<u8>, bool)],
        length_bytes: Option<usize>,
    ) -> Vec<usize> {
        (0..packets.len())
            .filter(|&n| packets[n].1 && needs_earlier(&packets[n].0, length_bytes) == Some(true))
            .collect()
    }

    /// `packet` with its NAL units after start codes, of three and four bytes in turn, in place of
    /// their lengths.
    fn with_start_codes(packet: &[u8], length_bytes: Option<usize>) -> Vec<u8> {
        let units = Units(packet, length_bytes).enumerate();
        units
            .flat_map(|(n, unit)| [&[0, 0, 0, 1][n % 2..], unit].concat())
            .collect()
    }

    /// #415: with intra refresh a key packet is an I picture only where the encoder found a new
    /// scene. A file with whole key frames has no other ones, whether a packet is a picture or a
    /// field of one, and however its units are parted.
    #[test]
    fn key_packets_of_intra_refresh_need_earlier_pictures() {
        for (file, keys, need) in [
            (
                "media/frame-numbers-refresh.mp4",
                12,
                &[62, 94, 124, 158][..],
            ),
            ("golden/frame-numbers.mp4", 3, &[]),
            ("media/field-pictures.mp4", 2, &[]),
        ] {
            let (mut packets, lengths) = packets(file);
            assert_eq!(lengths, Some(4), "{file}");
            assert_eq!(packets.iter().filter(|p| p.1).count(), keys, "{file}");
            let found = key_packets_that_need_earlier(&packets, lengths);
            assert_eq!(found, need, "{file}");
            for (packet, _) in &mut packets {
                *packet = with_start_codes(packet, lengths);
            }
            let found = key_packets_that_need_earlier(&packets, None);
            assert_eq!(found, need, "{file} with start codes");
        }
        let (packets, lengths) = packets("media/frame-numbers.mts");
        assert_eq!(lengths, None, "a transport stream");
        assert_eq!(packets.iter().filter(|p| p.1).count(), 3);
        assert!(key_packets_that_need_earlier(&packets, lengths).is_empty());
        // Its other pictures do, but for none that a camera could start with.
        assert_eq!(needs_earlier(&packets[1].0, lengths), Some(true));
    }

    /// A NAL unit of type `kind` that starts with the numbers of a slice's header, and more of it.
    fn unit(kind: u8, first_mb: u64, slice_type: u64) -> Vec<u8> {
        let mut bits = String::new();
        for number in [first_mb, slice_type] {
            let length = (number + 1).ilog2() as usize;
            bits += &format!("{}{:b}", "0".repeat(length), number + 1);
        }
        // What follows them doesn't matter.
        bits += &"1".repeat(16 - bits.len() % 8);
        let mut unit = vec![0x60 | kind];
        for byte in bits.as_bytes().chunks(8) {
            unit.push(byte.iter().fold(0, |n, bit| n << 1 | (bit - b'0')));
        }
        unit
    }

    const SLICE: u8 = 1;
    const IDR: u8 = 5;
    const SEI: u8 = 6;
    const DELIMITER: u8 = 9;

    /// Whether the first picture in a packet of `units` needs earlier ones: the same with lengths
    /// of any size and with start codes.
    fn needs(units: &[Vec<u8>]) -> Option<bool> {
        let parted = [1, 2, 3, 4].map(|bytes| {
            let packet: Vec<u8> = units
                .iter()
                .flat_map(|unit| [&unit.len().to_be_bytes()[8 - bytes..], unit].concat())
                .collect();
            needs_earlier(&packet, Some(bytes))
        });
        let codes: Vec<u8> = units
            .iter()
            .flat_map(|unit| [&[0, 0, 1], &unit[..]].concat())
            .collect();
        let needs = needs_earlier(&codes, None);
        assert_eq!(parted, [needs; 4], "{units:x?}");
        needs
    }

    /// Of a slice's header only the types that refer to other pictures count: P, B and SP.
    #[test]
    fn p_and_b_slices_need_earlier_pictures() {
        for slice_type in 0..10 {
            let expected = matches!(slice_type % 5, 0 | 1 | 3);
            let picture = [
                unit(DELIMITER, 0, 0),
                unit(SEI, 0, 0),
                unit(SLICE, 0, slice_type),
            ];
            assert_eq!(needs(&picture), Some(expected), "slice type {slice_type}");
        }
        assert_eq!(needs(&[unit(IDR, 0, 7)]), Some(false));
    }

    /// #426: a packet without a slice of a known type says nothing of a picture.
    #[test]
    fn a_packet_without_a_known_slice_says_nothing() {
        assert_eq!(needs(&[unit(SEI, 0, 0)]), None, "an SEI alone");
        assert_eq!(needs(&[unit(SLICE, 0, 10)]), None, "slice type 10");
        assert_eq!(needs(&[unit(DELIMITER, 0, 0)]), None, "no slice");
        assert_eq!(needs(&[]), None, "nothing");
    }

    /// An encoder can code the rows it refreshes as I slices and the others as P slices.
    #[test]
    fn a_p_slice_after_an_i_slice_of_one_picture_counts() {
        let with_p = [unit(SLICE, 0, 2), unit(SLICE, 60, 0)];
        assert_eq!(needs(&with_p), Some(true));
        let with_b = [unit(SLICE, 0, 2), unit(SLICE, 30, 2), unit(SLICE, 60, 1)];
        assert_eq!(needs(&with_b), Some(true));
        // The last macroblock of the largest picture there is, which takes the most bits.
        let last_p = [unit(SLICE, 0, 2), unit(SLICE, 139_263, 8)];
        assert_eq!(needs(&last_p), Some(true));
        let last_i = [unit(SLICE, 0, 2), unit(SLICE, 139_263, 9)];
        assert_eq!(needs(&last_i), Some(false));
    }

    /// A camera can put the two fields of a key frame in one packet, an I field and a P field that
    /// refers to it.
    #[test]
    fn a_second_field_in_the_packet_does_not_count() {
        let i_then_p = [unit(SLICE, 0, 2), unit(SLICE, 0, 0)];
        assert_eq!(needs(&i_then_p), Some(false));
        let idr_then_p = [unit(IDR, 0, 7), unit(SLICE, 0, 5)];
        assert_eq!(needs(&idr_then_p), Some(false));
        let fields = [(0, 2), (40, 2), (0, 0), (40, 0)].map(|(mb, kind)| unit(SLICE, mb, kind));
        assert_eq!(needs(&fields), Some(false));
        // The first one does.
        assert_eq!(needs(&[unit(SLICE, 0, 0), unit(SLICE, 0, 0)]), Some(true));
    }

    /// A packet that breaks off or holds anything is read as far as it goes.
    #[test]
    fn a_damaged_packet_is_no_trouble() {
        let (packets, lengths) = packets("media/frame-numbers-refresh.mp4");
        let packet = &packets[62].0;
        for end in 0..packet.len() {
            // Its slice is the last unit.
            assert_eq!(needs_earlier(&packet[..end], lengths), None, "{end} bytes");
            needs_earlier(&with_start_codes(packet, lengths)[..end], None);
        }
        for byte in [0, 0xff] {
            for lengths in [None, Some(1), Some(4)] {
                assert_eq!(
                    needs_earlier(&[byte; 100], lengths),
                    None,
                    "{byte:#x}, {lengths:?}"
                );
            }
        }
        // A slice whose numbers never end.
        let endless = [0, 0, 1, 0x61, 0, 0, 3, 0, 0, 3, 0, 0];
        assert_ne!(needs_earlier(&endless, None), Some(true));
        assert_eq!(length_bytes(&[]), None);
        assert_eq!(
            length_bytes(&[1, 100, 0, 12]),
            None,
            "an avcC that breaks off"
        );
        assert_eq!(length_bytes(&[0, 0, 0, 1, 0x67, 0x64]), None);
        assert_eq!(length_bytes(&[1, 100, 0, 12, 0xfd, 0xe1]), Some(2));
    }
}

//! The coded picture size of an AV1 stream, from the sequence header in its `av1C` record.
//!
//! Hardware AV1 encoders code pictures in blocks of their own size: RADV codes a 1080-line
//! picture as 1088 lines, which the Vulkan specification allows. FFmpeg's decoders show the coded
//! size, so the export writes it to the file with a crop of the padding (an MP4 `clap` box),
//! which players apply.

/// Reads bits most significant first.
struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Bits<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, at: 0 }
    }

    fn bit(&mut self) -> Option<u32> {
        let byte = *self.data.get(self.at / 8)?;
        let bit = (byte >> (7 - self.at % 8)) & 1;
        self.at += 1;
        Some(u32::from(bit))
    }

    /// `f(n)` of the AV1 specification.
    fn f(&mut self, n: u32) -> Option<u32> {
        let mut value = 0u32;
        for _ in 0..n {
            value = (value << 1) | self.bit()?;
        }
        Some(value)
    }

    /// `uvlc()` of the AV1 specification.
    fn uvlc(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.bit()? == 0 {
            zeros += 1;
            if zeros >= 32 {
                return Some(u32::MAX);
            }
        }
        Some(self.f(zeros)? + (1 << zeros) - 1)
    }
}

/// `leb128()` of the AV1 specification: the value and the bytes it took.
fn leb128(data: &[u8]) -> Option<(usize, usize)> {
    let mut value = 0usize;
    for (i, byte) in data.iter().take(8).enumerate() {
        value |= usize::from(byte & 0x7f) << (7 * i);
        if byte & 0x80 == 0 {
            return Some((value, i + 1));
        }
    }
    None
}

/// The maximum frame size (width, height) in a sequence header OBU's payload.
fn sequence_header_size(payload: &[u8]) -> Option<(u32, u32)> {
    let mut b = Bits::new(payload);
    let _profile = b.f(3)?;
    let _still_picture = b.f(1)?;
    let reduced = b.f(1)? == 1;
    if reduced {
        let _level = b.f(5)?;
    } else {
        let timing_info = b.f(1)? == 1;
        let mut decoder_model_info = false;
        let mut buffer_delay_length = 0;
        if timing_info {
            let _num_units_in_display_tick = b.f(32)?;
            let _time_scale = b.f(32)?;
            if b.f(1)? == 1 {
                let _num_ticks_per_picture_minus_1 = b.uvlc()?;
            }
            decoder_model_info = b.f(1)? == 1;
            if decoder_model_info {
                buffer_delay_length = b.f(5)? + 1;
                let _num_units_in_decoding_tick = b.f(32)?;
                let _buffer_removal_time_length_minus_1 = b.f(5)?;
                let _frame_presentation_time_length_minus_1 = b.f(5)?;
            }
        }
        let initial_display_delay = b.f(1)? == 1;
        let operating_points = b.f(5)? + 1;
        for _ in 0..operating_points {
            let _idc = b.f(12)?;
            let level = b.f(5)?;
            if level > 7 {
                let _tier = b.f(1)?;
            }
            if decoder_model_info && b.f(1)? == 1 {
                let _decoder_buffer_delay = b.f(buffer_delay_length)?;
                let _encoder_buffer_delay = b.f(buffer_delay_length)?;
                let _low_delay_mode = b.f(1)?;
            }
            if initial_display_delay && b.f(1)? == 1 {
                let _initial_display_delay_minus_1 = b.f(4)?;
            }
        }
    }
    let width_bits = b.f(4)? + 1;
    let height_bits = b.f(4)? + 1;
    let width = b.f(width_bits)? + 1;
    let height = b.f(height_bits)? + 1;
    Some((width, height))
}

/// The coded picture size in an encoder's extradata: an `av1C` record, or the bare OBUs some
/// encoders give (FFmpeg's `av1_vulkan`). The maximum frame size of the sequence header; `None`
/// without one.
pub fn coded_size(extradata: &[u8]) -> Option<(u32, u32)> {
    // An `av1C` record starts with its marker bit; its OBUs follow four bytes in.
    let mut obus = match extradata.first() {
        Some(first) if first & 0x80 != 0 => extradata.get(4..)?,
        Some(_) => extradata,
        None => return None,
    };
    while !obus.is_empty() {
        let header = obus[0];
        let kind = (header >> 3) & 0x0f;
        let extension = header & 0x04 != 0;
        let has_size = header & 0x02 != 0;
        let mut at = 1 + usize::from(extension);
        let size = if has_size {
            let (size, taken) = leb128(obus.get(at..)?)?;
            at += taken;
            size
        } else {
            obus.len() - at
        };
        let payload = obus.get(at..at + size)?;
        // OBU_SEQUENCE_HEADER
        if kind == 1 {
            return sequence_header_size(payload);
        }
        obus = &obus[at + size..];
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes bits most significant first, for building test headers.
    #[derive(Default)]
    struct Writer {
        bytes: Vec<u8>,
        bits: usize,
    }

    impl Writer {
        fn put(&mut self, value: u32, n: u32) {
            for i in (0..n).rev() {
                if self.bits.is_multiple_of(8) {
                    self.bytes.push(0);
                }
                let bit = ((value >> i) & 1) as u8;
                *self.bytes.last_mut().unwrap() |= bit << (7 - self.bits % 8);
                self.bits += 1;
            }
        }
    }

    /// An `av1C` record holding a sequence header for `width` x `height`, with timing info and
    /// two operating points so the parse walks the optional parts.
    fn av1c(width: u32, height: u32) -> Vec<u8> {
        let mut h = Writer::default();
        h.put(0, 3); // seq_profile
        h.put(0, 1); // still_picture
        h.put(0, 1); // reduced_still_picture_header
        h.put(1, 1); // timing_info_present_flag
        h.put(1, 32); // num_units_in_display_tick
        h.put(30, 32); // time_scale
        h.put(1, 1); // equal_picture_interval
        h.put(1, 1); // uvlc 0
        h.put(0, 1); // decoder_model_info_present_flag
        h.put(1, 1); // initial_display_delay_present_flag
        h.put(1, 5); // operating_points_cnt_minus_1: two
        for level in [9, 4] {
            h.put(0, 12); // operating_point_idc
            h.put(level, 5);
            if level > 7 {
                h.put(0, 1); // seq_tier
            }
            h.put(1, 1); // initial_display_delay_present_for_this_op
            h.put(3, 4);
        }
        h.put(11, 4); // frame_width_bits_minus_1: 12 bits
        h.put(11, 4); // frame_height_bits_minus_1: 12 bits
        h.put(width - 1, 12);
        h.put(height - 1, 12);
        h.put(0, 7); // the rest, then padding
        let payload = h.bytes;
        let mut record = vec![0x81, 0x00, 0x0c, 0x00];
        // A temporal delimiter first, then the sequence header.
        record.extend([0x12, 0x00]);
        record.push((1 << 3) | 0x02);
        record.push(payload.len() as u8);
        record.extend(payload);
        record
    }

    #[test]
    fn reads_the_coded_size() {
        assert_eq!(coded_size(&av1c(1920, 1088)), Some((1920, 1088)));
        assert_eq!(coded_size(&av1c(3840, 2160)), Some((3840, 2160)));
        assert_eq!(coded_size(&[0x81, 0, 0, 0]), None);
        assert_eq!(coded_size(&[]), None);
    }

    /// What `av1_vulkan` on RADV gives for a 640 x 360 picture: a bare sequence header OBU
    /// coding it at 640 x 368.
    #[test]
    fn reads_a_bare_sequence_header() {
        let extradata = [
            0x0a, 0x0e, 0x00, 0x00, 0x00, 0x24, 0xc4, 0xff, 0x6f, 0x00, 0x84, 0x04, 0x04, 0x04,
            0x04, 0x10,
        ];
        assert_eq!(coded_size(&extradata), Some((640, 368)));
    }
}

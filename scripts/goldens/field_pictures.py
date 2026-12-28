#!/usr/bin/env python3
"""Makes tests/media/field-pictures.mp4 (#328): an H.264 video whose pictures are stored as two
fields, each in a packet of its own, as AVCHD cameras store them.

No free encoder writes field pictures (libx264 codes interlaced video as whole pictures), so the
H.264 is written here, bit by bit (ITU-T H.264, sections 7.3 and 7.4), and FFmpeg only puts it
into the MP4:

- 26 pictures, 16x32, 25 a second, in two groups of 13. Picture n is one grey, luma 20 + 8n and
  chroma 128, in both of its fields, so a picture made of fields of two pictures shows it.
- Main profile, level 2.1, CAVLC, no MBAFF. A field is one slice of one macroblock, stored as its
  samples (I_PCM), so nothing is predicted and every field decodes alone.
- Decoding order in a group: 0 3 1 2 6 4 5 9 7 8 12 10 11, each as a top and then a bottom field
  after an access unit delimiter. Pictures 0, 3, 6, 9 and 12 are references; no picture needs the
  others, so they are the ones a jump can leave undecoded. The first field of picture 0 is an IDR.
- Packet N is decoded at N x 20 ms and lasts 20 ms. Picture n shows at (n + 1) x 40 ms, its
  second field 20 ms later.

Run from anywhere: python3 scripts/goldens/field_pictures.py. Needs the ffmpeg program (on the
developer's machine, never part of Clipra; the file is made once and committed) and nothing
outside Python's standard library.
"""

import os
import subprocess
import sys
import tempfile

OUT = os.path.join(
    os.path.dirname(os.path.abspath(__file__)), "../../tests/media/field-pictures.mp4"
)

GROUPS = 2
# The pictures of a group in decoding order, and those that others may refer to.
ORDER = [0, 3, 1, 2, 6, 4, 5, 9, 7, 8, 12, 10, 11]
REFERENCES = {0, 3, 6, 9, 12}

FRAME_NUM_BITS = 4
POC_BITS = 6

# The types of NAL units (table 7-1).
SLICE, IDR, SPS, PPS, DELIMITER = 1, 5, 7, 8, 9


class Bits:
    """A string of bits, written with the descriptors of section 7.2."""

    def __init__(self):
        self.bits = []

    def u(self, count, value):
        assert 0 <= value < 1 << count, (count, value)
        self.bits += [value >> k & 1 for k in reversed(range(count))]

    def ue(self, value):
        """Exp-Golomb, unsigned (section 9.1)."""
        length = (value + 1).bit_length()
        self.u(2 * length - 1, value + 1)

    def se(self, value):
        """Exp-Golomb, signed (section 9.1.1)."""
        self.ue(2 * value - 1 if value > 0 else -2 * value)

    def align(self):
        self.bits += [0] * (-len(self.bits) % 8)

    def trailing(self):
        """A stop bit, and zeros up to a whole byte."""
        self.u(1, 1)
        self.align()

    def data(self):
        assert len(self.bits) % 8 == 0
        return bytes(
            int("".join(map(str, self.bits[i : i + 8])), 2) for i in range(0, len(self.bits), 8)
        )


def nal(ref_idc, kind, bits):
    """A NAL unit after its start code, with the bytes that keep start codes out of its data."""
    out, zeros = bytearray(), 0
    for byte in bits.data():
        if zeros >= 2 and byte <= 3:
            out.append(3)
            zeros = 0
        out.append(byte)
        zeros = zeros + 1 if byte == 0 else 0
    return b"\0\0\0\1" + bytes([ref_idc << 5 | kind]) + bytes(out)


def delimiter():
    bits = Bits()
    bits.u(3, 0)  # primary_pic_type: I slices only
    bits.trailing()
    return nal(0, DELIMITER, bits)


def sequence_parameters():
    bits = Bits()
    bits.u(8, 77)  # profile_idc: Main
    bits.u(8, 0)  # constraint flags
    bits.u(8, 21)  # level_idc: 2.1, the lowest one with fields
    bits.ue(0)  # seq_parameter_set_id
    bits.ue(FRAME_NUM_BITS - 4)
    bits.ue(0)  # pic_order_cnt_type
    bits.ue(POC_BITS - 4)
    bits.ue(2)  # max_num_ref_frames
    bits.u(1, 0)  # gaps_in_frame_num_value_allowed_flag
    bits.ue(0)  # pic_width_in_mbs_minus1: 16 pixels
    bits.ue(0)  # pic_height_in_map_units_minus1: 16 lines a field, 32 a picture
    bits.u(1, 0)  # frame_mbs_only_flag
    bits.u(1, 0)  # mb_adaptive_frame_field_flag
    bits.u(1, 1)  # direct_8x8_inference_flag
    bits.u(1, 0)  # frame_cropping_flag
    bits.u(1, 1)  # vui_parameters_present_flag
    bits.u(1, 0)  # aspect_ratio_info_present_flag
    bits.u(1, 0)  # overscan_info_present_flag
    bits.u(1, 0)  # video_signal_type_present_flag
    bits.u(1, 0)  # chroma_loc_info_present_flag
    bits.u(1, 0)  # timing_info_present_flag
    bits.u(1, 0)  # nal_hrd_parameters_present_flag
    bits.u(1, 0)  # vcl_hrd_parameters_present_flag
    bits.u(1, 0)  # pic_struct_present_flag
    bits.u(1, 1)  # bitstream_restriction_flag
    bits.u(1, 1)  # motion_vectors_over_pic_boundaries_flag
    bits.ue(0)  # max_bytes_per_pic_denom
    bits.ue(0)  # max_bits_per_mb_denom
    bits.ue(0)  # log2_max_mv_length_horizontal
    bits.ue(0)  # log2_max_mv_length_vertical
    bits.ue(1)  # max_num_reorder_frames: one picture is decoded before those it shows after
    bits.ue(2)  # max_dec_frame_buffering
    bits.trailing()
    return nal(3, SPS, bits)


def picture_parameters():
    bits = Bits()
    bits.ue(0)  # pic_parameter_set_id
    bits.ue(0)  # seq_parameter_set_id
    bits.u(1, 0)  # entropy_coding_mode_flag: CAVLC
    bits.u(1, 0)  # bottom_field_pic_order_in_frame_present_flag
    bits.ue(0)  # num_slice_groups_minus1
    bits.ue(0)  # num_ref_idx_l0_default_active_minus1
    bits.ue(0)  # num_ref_idx_l1_default_active_minus1
    bits.u(1, 0)  # weighted_pred_flag
    bits.u(2, 0)  # weighted_bipred_idc
    bits.se(0)  # pic_init_qp_minus26
    bits.se(0)  # pic_init_qs_minus26
    bits.se(0)  # chroma_qp_index_offset
    bits.u(1, 1)  # deblocking_filter_control_present_flag
    bits.u(1, 0)  # constrained_intra_pred_flag
    bits.u(1, 0)  # redundant_pic_cnt_present_flag
    bits.trailing()
    return nal(3, PPS, bits)


def field(group, picture, frame_num, bottom):
    """One field of `picture` of `group`: a slice with its only macroblock."""
    reference = picture in REFERENCES
    idr = picture == 0 and not bottom
    bits = Bits()
    bits.ue(0)  # first_mb_in_slice
    bits.ue(7)  # slice_type: I, as all of the picture
    bits.ue(0)  # pic_parameter_set_id
    bits.u(FRAME_NUM_BITS, frame_num)
    bits.u(1, 1)  # field_pic_flag
    bits.u(1, int(bottom))  # bottom_field_flag
    if idr:
        bits.ue(group % 2)  # idr_pic_id: another than the IDR before
    bits.u(POC_BITS, 2 * picture + int(bottom))  # pic_order_cnt_lsb
    if idr:
        bits.u(1, 0)  # no_output_of_prior_pics_flag
        bits.u(1, 0)  # long_term_reference_flag
    elif reference:
        bits.u(1, 0)  # adaptive_ref_pic_marking_mode_flag
    bits.se(0)  # slice_qp_delta
    bits.ue(1)  # disable_deblocking_filter_idc: off
    bits.ue(25)  # mb_type: I_PCM
    bits.align()
    luma = 20 + 8 * (group * len(ORDER) + picture)
    for sample in [luma] * 256 + [128] * 128:
        bits.u(8, sample)
    bits.trailing()
    return nal(2 if reference else 0, IDR if idr else SLICE, bits)


def stream():
    """The video, and the number of each picture in decoding order."""
    data, shown = b"", []
    for group in range(GROUPS):
        frame_num = 0
        for picture in ORDER:
            for bottom in (False, True):
                data += delimiter()
                if picture == 0 and not bottom:
                    data += sequence_parameters() + picture_parameters()
                data += field(group, picture, frame_num, bottom)
            shown.append(group * len(ORDER) + picture)
            frame_num += picture in REFERENCES
    return data, shown


def main():
    data, shown = stream()
    # Packet N is a field of picture `number`. The times are in fields, a fiftieth of a second.
    number = "+".join("%d*eq(floor(N/2),%d)" % (n, k) for k, n in enumerate(shown))
    times = "setts=dts=N/50/TB:pts=(2*(%s+1)+mod(N\\,2))/50/TB:duration=1/50/TB" % (
        number.replace(",", "\\,")
    )
    with tempfile.TemporaryDirectory() as work:
        raw = os.path.join(work, "fields.h264")
        with open(raw, "wb") as f:
            f.write(data)
        subprocess.run(
            ["ffmpeg", "-v", "error", "-y", "-framerate", "50", "-f", "h264", "-i", raw]
            + ["-c", "copy", "-bsf:v", times, "-video_track_timescale", "90000"]
            + ["-bitexact", OUT],
            check=True,
        )
    print("made", os.path.normpath(OUT))


if __name__ == "__main__":
    sys.exit(main())

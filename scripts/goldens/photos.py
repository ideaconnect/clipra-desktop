#!/usr/bin/env python3
"""Makes the photo test files (#84) in tests/media: one small picture in every type the import
dialog offers under Photos, beside the existing photo.png.

- photo.jpg, photo.webp, photo.bmp, photo.tif, photo.gif, photo.avif: FFmpeg's `testsrc2`
  pattern, 64x48, one frame each.
- photo-alpha.webp: 64x48 red, opaque on the left half and transparent on the right (lossy
  WebP with an alpha plane).
- photo.heic: the same 64x48 picture as one HEVC image item.
- photo-grid.heic: a 128x96 picture as a 2x2 grid of 64x64 HEVC tiles on a 128x128 canvas,
  with a 32x24 thumbnail item: the layout of a phone's HEIC, smaller.
- photo-rot.heic, photo-grid-rot.heic: the same two marked `irot` 1 (turn 90 degrees
  anticlockwise to show), as a portrait shot stored sideways is.
- photo-grid-reference.png: the grid's picture, 128x96, as PNG.
- photo-exif6.jpg, photo-exif5.jpg: photo.jpg's bytes with an EXIF block right after SOI whose
  orientation is 6 (turn 90 degrees clockwise to show) or 5 (turn 90 degrees clockwise, then
  mirror left to right), as a camera marks a portrait shot stored sideways (#110).
- photo-exif6.tif: photo-exif6.jpg's picture as TIFF, stored 64x48 with the same orientation.
- photo-anim.webp, photo-anim.png: three frames of the `testsrc2` pattern as an animated WebP and
  an animated PNG (#398).

The colour photos (#383) hold eight flat 32x32 patches, four across and two down (PATCHES), whose
numbers stand for other colours than sRGB's, by an ICC profile made here or by number:

- photo-patches.jpg: the patches with no profile.
- photo-p3.jpg, photo-adobe-rgb.jpg: its bytes with a Display P3 or Adobe RGB profile.
- photo-p3-exif6.jpg: photo-p3.jpg with EXIF orientation 6.
- photo-p3-exif6-mpf.jpg: photo-p3-exif6.jpg with photo.jpg behind it as a second picture, and an
  index of the two (Multi-Picture Format), as many cameras keep a preview in a JPEG (#398).
- photo-srgb.jpg, photo-inks.jpg: photo-patches.jpg with a profile of sRGB, or of CMYK inks (as a
  CMYK JPEG keeps one): both have to draw as photo-patches.jpg does.
- photo-p3-deep.png: the patches as a PNG of 16 bits a channel, half transparent, in Display P3.
- photo-p3-cicp.png: the patches as a PNG that names Display P3 by number (cICP), without a
  profile.
- photo-p3-mac.png: the patches as a PNG with a Display P3 profile (iCCP) and after it that
  number, as a Mac's screenshots have them.
- photo-p3.heic: one HEVC image item with a Display P3 profile.
- photo-p3-tiles.heic, photo-p3-grid.heic: a grid of two tiles with the profile on the tiles
  alone, and on the grid alone.
- photo-p3.avif: Display P3 by the number of its primaries, without a profile.

FFmpeg writes no HEIF, so the HEIF boxes (the ISO/IEC 23008-12 item layout) are written here:
the HEVC samples and their `hvcC` boxes are taken from MP4 files FFmpeg makes with libx265.

Run from anywhere: python3 scripts/goldens/photos.py. Needs the ffmpeg program with libx265,
libaom and libwebp (GPL tools on the developer's machine, never part of Clipra; the files are
made once and committed) and nothing outside Python's standard library.
"""

import os
import struct
import subprocess
import sys
import tempfile
import zlib

OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../tests/media")
SMALL = "testsrc2=s=64x48"
X265 = ["-c:v", "libx265", "-pix_fmt", "yuv420p", "-tag:v", "hvc1"]


def ffmpeg(*args):
    subprocess.run(["ffmpeg", "-v", "error", "-y", *args], check=True)


def boxes(data, start=0, end=None):
    """The boxes between `start` and `end`: (type, start, payload start, end)."""
    end = len(data) if end is None else end
    i = start
    while i + 8 <= end:
        size, kind = struct.unpack(">I4s", data[i : i + 8])
        head = 8
        if size == 1:
            size = struct.unpack(">Q", data[i + 8 : i + 16])[0]
            head = 16
        elif size == 0:
            size = end - i
        yield kind.decode("latin1"), i, i + head, i + size
        i += size


def find(data, path, start=0, end=None):
    """The first box along `path` ("moov/trak/mdia"), as (start, payload start, end)."""
    name, _, rest = path.partition("/")
    for kind, s, p, e in boxes(data, start, end):
        if kind == name:
            if not rest:
                return s, p, e
            # Full boxes and sample entries hold their children after a fixed header.
            skip = {"meta": 4, "stsd": 8, "hvc1": 78}.get(name, 0)
            return find(data, rest, p + skip, e)
    raise KeyError(path)


def samples(path):
    """The `hvcC` box and the samples of the first track of an MP4 file."""
    data = open(path, "rb").read()
    stbl = "moov/trak/mdia/minf/stbl"
    s, _, e = find(data, stbl + "/stsd/hvc1/hvcC")
    hvcc = data[s:e]
    _, p, _ = find(data, stbl + "/stsz")
    fixed, count = struct.unpack(">II", data[p + 4 : p + 12])
    if fixed:
        sizes = [fixed] * count
    else:
        sizes = list(struct.unpack(">%dI" % count, data[p + 12 : p + 12 + 4 * count]))
    _, p, _ = find(data, stbl + "/stco")
    n = struct.unpack(">I", data[p + 4 : p + 8])[0]
    chunks = struct.unpack(">%dI" % n, data[p + 8 : p + 8 + 4 * n])
    _, p, _ = find(data, stbl + "/stsc")
    m = struct.unpack(">I", data[p + 4 : p + 8])[0]
    stsc = [struct.unpack(">III", data[p + 8 + 12 * k : p + 20 + 12 * k]) for k in range(m)]
    out, k = [], 0
    for c in range(n):
        per = [row[1] for row in stsc if row[0] <= c + 1][-1]
        off = chunks[c]
        for _ in range(per):
            out.append(data[off : off + sizes[k]])
            off += sizes[k]
            k += 1
    return hvcc, out


def box(kind, payload):
    return struct.pack(">I4s", 8 + len(payload), kind.encode()) + payload


def full(kind, version, flags, payload):
    return box(kind, struct.pack(">I", (version << 24) | flags) + payload)


def ispe(width, height):
    return full("ispe", 0, 0, struct.pack(">II", width, height))


def heif(items, primary, props, assoc, refs, idat):
    """A HEIC file. items: (id, type, hidden, data in `mdat` or None, (offset, length) in
    `idat` or None); props: the property boxes; assoc: (item id, [(property index from 1,
    essential)]); refs: (reference type, from item, [to items])."""
    ftyp = box("ftyp", b"heic" + struct.pack(">I", 0) + b"mif1heic")
    infe = b"".join(
        full("infe", 2, 1 if hidden else 0, struct.pack(">HH4s", iid, 0, kind.encode()) + b"\0")
        for iid, kind, hidden, _, _ in items
    )
    iinf = full("iinf", 0, 0, struct.pack(">H", len(items)) + infe)
    pitm = full("pitm", 0, 0, struct.pack(">H", primary))
    hdlr = full("hdlr", 0, 0, struct.pack(">I4s12s", 0, b"pict", b"\0" * 12) + b"\0")
    iref = b""
    if refs:
        iref = full(
            "iref",
            0,
            0,
            b"".join(
                box(kind, struct.pack(">HH", src, len(dst)) + b"".join(struct.pack(">H", d) for d in dst))
                for kind, src, dst in refs
            ),
        )
    ipco = box("ipco", b"".join(props))
    ipma = full(
        "ipma",
        0,
        0,
        struct.pack(">I", len(assoc))
        + b"".join(
            struct.pack(">HB", iid, len(ps))
            + b"".join(struct.pack(">B", (0x80 if essential else 0) | index) for index, essential in ps)
            for iid, ps in assoc
        ),
    )
    iprp = box("iprp", ipco + ipma)
    idat_box = box("idat", idat) if idat else b""

    def iloc(base):
        rows, off = b"", base
        for iid, _, _, data, at in items:
            if data is not None:
                # Construction method 0: an extent of the file.
                rows += struct.pack(">HHHHII", iid, 0, 0, 1, off, len(data))
                off += len(data)
            else:
                # Construction method 1: an extent of `idat`.
                rows += struct.pack(">HHHHII", iid, 1, 0, 1, at[0], at[1])
        # Version 1: 4-byte offsets and lengths, no base offset, no extent index.
        return full("iloc", 1, 0, struct.pack(">BBH", 0x44, 0x00, len(items)) + rows)

    def meta(base):
        return full("meta", 0, 0, hdlr + pitm + iinf + iref + iloc(base) + iprp + idat_box)

    payload = b"".join(data for _, _, _, data, _ in items if data is not None)
    first = len(ftyp) + len(meta(0)) + 8
    return ftyp + meta(first) + box("mdat", payload)


def write(name, data):
    with open(os.path.join(OUT, name), "wb") as f:
        f.write(data)


def heic_files(work):
    single_mp4 = os.path.join(work, "hevc-single.mp4")
    tiles_mp4 = os.path.join(work, "hevc-tiles.mp4")
    thumb_mp4 = os.path.join(work, "hevc-thumb.mp4")
    ffmpeg("-f", "lavfi", "-i", SMALL, "-frames:v", "1", *X265, "-x265-params", "keyint=1:log-level=error", single_mp4)
    # One 128x128 frame (the 128x96 picture and black below it) cut into four 64x64 tiles, each
    # its own key frame.
    ffmpeg(
        "-f", "lavfi", "-i", "testsrc2=s=128x96,pad=128:128,untile=2x2", "-frames:v", "4", *X265,
        "-x265-params", "keyint=1:bframes=0:log-level=error", tiles_mp4,
    )
    ffmpeg(
        "-f", "lavfi", "-i", "testsrc2=s=128x96,scale=32:24", "-frames:v", "1", *X265,
        "-x265-params", "keyint=1:log-level=error", thumb_mp4,
    )
    irot = box("irot", bytes([1]))

    hvcc, single = samples(single_mp4)
    for name, extra in (("photo.heic", []), ("photo-rot.heic", [irot])):
        write(
            name,
            heif(
                items=[(1, "hvc1", False, single[0], None)],
                primary=1,
                props=[hvcc, ispe(64, 48), *extra],
                assoc=[(1, [(1, True), (2, False)] + [(3, True)] * len(extra))],
                refs=[],
                idat=b"",
            ),
        )

    tiles_hvcc, tiles = samples(tiles_mp4)
    thumb_hvcc, thumb = samples(thumb_mp4)
    assert len(tiles) == 4, len(tiles)
    # `grid`: version 0, 16-bit sizes, rows - 1, columns - 1, the picture's width and height.
    grid = struct.pack(">BBBBHH", 0, 0, 1, 1, 128, 96)
    items = [(10 + k, "hvc1", True, tiles[k], None) for k in range(4)] + [
        (20, "hvc1", False, thumb[0], None),
        (30, "grid", False, None, (0, len(grid))),
    ]
    for name, extra in (("photo-grid.heic", []), ("photo-grid-rot.heic", [irot])):
        write(
            name,
            heif(
                items=items,
                primary=30,
                props=[tiles_hvcc, ispe(64, 64), thumb_hvcc, ispe(32, 24), ispe(128, 96), *extra],
                assoc=[(10 + k, [(1, True), (2, False)]) for k in range(4)]
                + [(20, [(3, True), (4, False)]), (30, [(5, False)] + [(6, True)] * len(extra))],
                refs=[("dimg", 30, [10, 11, 12, 13]), ("thmb", 20, [30])],
                idat=grid,
            ),
        )


def exif_orientation(orientation):
    """A JPEG APP1 segment with an EXIF block that holds only IFD0's Orientation (tag 0x0112,
    SHORT, count 1): a big-endian TIFF header, one entry and no next IFD."""
    tiff = b"MM" + struct.pack(">HI", 42, 8)
    tiff += struct.pack(">H", 1) + struct.pack(">HHIH2x", 0x0112, 3, 1, orientation)
    tiff += struct.pack(">I", 0)
    payload = b"Exif\0\0" + tiff
    return b"\xff\xe1" + struct.pack(">H", 2 + len(payload)) + payload


def exif_files():
    jpeg = open(os.path.join(OUT, "photo.jpg"), "rb").read()
    assert jpeg[:2] == b"\xff\xd8", "photo.jpg starts with SOI"
    for orientation in (6, 5):
        write("photo-exif%d.jpg" % orientation, jpeg[:2] + exif_orientation(orientation) + jpeg[2:])
    # `-noautorotate` before the input keeps the picture as stored and the orientation on the
    # frame, which the TIFF encoder writes (as `-autorotate 0`, refused as an output option).
    ffmpeg(
        "-noautorotate", "-i", os.path.join(OUT, "photo-exif6.jpg"), "-pix_fmt", "rgb24",
        os.path.join(OUT, "photo-exif6.tif"),
    )


# The numbers in the colour photos' files (#383): what a photo in Display P3 or Adobe RGB holds.
PATCHES = [
    (255, 0, 0), (234, 51, 35), (117, 251, 76), (210, 118, 55),
    (128, 128, 128), (0, 0, 255), (0, 255, 0), (200, 150, 130),
]
SIDE = 32


def s15(*values):
    """Numbers as an ICC profile's s15Fixed16."""
    return b"".join(struct.pack(">i", round(v * 65536)) for v in values)


def xyz(values):
    """An ICC profile's XYZ tag."""
    return b"XYZ \0\0\0\0" + s15(*values)


def profile(space, pcs, tags):
    """An ICC profile, version 4.3, made here, so no one's rights come with it."""
    white = (0.9642, 1.0, 0.8249)

    def text(s):
        record = struct.pack(">II4sII", 1, 12, b"enUS", 2 * len(s), 28)
        return b"mluc\0\0\0\0" + record + s.encode("utf-16-be")

    tags = {b"desc": text("Clipra test"), b"cprt": text("CC0"), b"wtpt": xyz(white), **tags}
    table, body, start = b"", b"", 128 + 4 + 12 * len(tags)
    for kind, data in tags.items():
        data += b"\0" * (-len(data) % 4)
        table += kind + struct.pack(">II", start + len(body), len(data))
        body += data
    head = struct.pack(">I4xI4s4s4s12x4s28x", start + len(body), 0x04300000, b"mntr", space, pcs, b"acsp")
    return (head + s15(*white)).ljust(128, b"\0") + struct.pack(">I", len(tags)) + table + body


def rgb_profile(red, green, blue, curve):
    """A profile of RGB colours, by its primaries in XYZ (adapted to D50) and their curve."""
    primaries = {k: xyz(v) for k, v in ((b"rXYZ", red), (b"gXYZ", green), (b"bXYZ", blue))}
    return profile(b"RGB ", b"XYZ ", {**primaries, b"rTRC": curve, b"gTRC": curve, b"bTRC": curve})


SRGB_CURVE = b"para\0\0\0\0\0\3\0\0" + s15(2.4, 1 / 1.055, 0.055 / 1.055, 1 / 12.92, 0.04045)
P3 = rgb_profile(
    (0.51512, 0.24120, -0.00105), (0.29198, 0.69225, 0.04189), (0.15710, 0.06657, 0.78407), SRGB_CURVE
)
# Its curve is a power of 563 / 256.
ADOBE_RGB = rgb_profile(
    (0.60974, 0.31111, 0.01947), (0.20528, 0.62567, 0.06087), (0.14919, 0.06322, 0.74457),
    b"curv\0\0\0\0\0\0\0\1\x02\x33",
)
SRGB = rgb_profile(
    (0.43604, 0.22249, 0.01392), (0.38512, 0.71690, 0.09706), (0.14305, 0.06061, 0.71391), SRGB_CURVE
)
# Inks to Lab through a table of two steps an ink: the more ink, the darker.
INKS = profile(b"CMYK", b"Lab ", {
    b"A2B0": b"mft1\0\0\0\0\4\3\2\0" + s15(1, 0, 0, 0, 1, 0, 0, 0, 1) + bytes(range(256)) * 4
    + b"".join(bytes([255 - 60 * bin(k).count("1"), 128, 128]) for k in range(16)) + bytes(range(256)) * 3
})


def with_profile(jpeg, icc):
    """A JPEG with an ICC profile, in an APP2 segment right after SOI."""
    payload = b"ICC_PROFILE\0\1\1" + icc
    return jpeg[:2] + b"\xff\xe2" + struct.pack(">H", 2 + len(payload)) + payload + jpeg[2:]


def with_second(first, second):
    """A JPEG with a second one behind it: the Multi-Picture Format (CIPA DC-007), whose index is an
    APP2 segment, put right after SOI here."""
    # The index is a TIFF block: the version, how many pictures there are, and 16 bytes for each
    # (its kind, its size and where it starts, counted from the block's start, 0 for the first).
    ifd, entries = 8, 8 + 2 + 3 * 12 + 4
    length = 2 + 4 + entries + 2 * 16
    size = len(first) + 2 + length
    tiff = b"MM" + struct.pack(">HIH", 42, ifd, 3)
    tiff += struct.pack(">HHI4s", 0xB000, 7, 4, b"0100") + struct.pack(">HHII", 0xB001, 4, 1, 2)
    tiff += struct.pack(">HHII", 0xB002, 7, 2 * 16, entries) + struct.pack(">I", 0)
    tiff += struct.pack(">IIIHH", 0x030000, size, 0, 0, 0)
    tiff += struct.pack(">IIIHH", 0, len(second), size - (2 + 2 + 2 + 4), 0, 0)
    return first[:2] + b"\xff\xe2" + struct.pack(">H", length) + b"MPF\0" + tiff + first[2:] + second


def patch_rows():
    """The two rows of patches, each a list of the colours of one line of pixels."""
    return [[c for c in PATCHES[4 * row : 4 * row + 4] for _ in range(SIDE)] for row in range(2)]


def png(depth, colour_type, extra, pixel):
    """The patches as a PNG with the chunks `extra` (each its type and data) and each colour as
    `pixel` gives its bytes."""

    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    rows = b"".join((b"\0" + b"".join(pixel(c) for c in row)) * SIDE for row in patch_rows())
    header = struct.pack(">IIBBBBB", 4 * SIDE, 2 * SIDE, depth, colour_type, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + b"".join(chunk(*c) for c in extra)
        + chunk(b"IDAT", zlib.compress(rows, 9)) + chunk(b"IEND", b"")
    )


def color_files(work):
    raw = os.path.join(work, "patches.rgb")
    with open(raw, "wb") as f:
        for row in patch_rows():
            f.write(b"".join(bytes(c) for c in row) * SIDE)
    source = ["-f", "rawvideo", "-pix_fmt", "rgb24", "-s", "%dx%d" % (4 * SIDE, 2 * SIDE), "-i", raw]
    plain = os.path.join(OUT, "photo-patches.jpg")
    ffmpeg(*source, "-frames:v", "1", "-pix_fmt", "yuvj444p", "-q:v", "1", plain)
    jpeg = open(plain, "rb").read()
    write("photo-p3.jpg", with_profile(jpeg, P3))
    write("photo-p3-exif6.jpg", with_profile(jpeg[:2] + exif_orientation(6) + jpeg[2:], P3))
    first, second = (open(os.path.join(OUT, n), "rb").read() for n in ("photo-p3-exif6.jpg", "photo.jpg"))
    write("photo-p3-exif6-mpf.jpg", with_second(first, second))
    write("photo-adobe-rgb.jpg", with_profile(jpeg, ADOBE_RGB))
    write("photo-srgb.jpg", with_profile(jpeg, SRGB))
    # Its data is RGB as every decoder hands it over; only the profile is one of inks, as in a
    # CMYK JPEG.
    write("photo-inks.jpg", with_profile(jpeg, INKS))
    # 16 bits a channel with alpha 128.
    iccp = (b"iCCP", b"icc\0\0" + zlib.compress(P3))
    write("photo-p3-deep.png", png(16, 6, [iccp], lambda c: struct.pack(">4H", *(v * 257 for v in (*c, 128)))))
    # Display P3's primaries (12), sRGB's curve (13), RGB (0), full range (1).
    cicp = (b"cICP", bytes([12, 13, 0, 1]))
    write("photo-p3-cicp.png", png(8, 2, [cicp], bytes))
    write("photo-p3-mac.png", png(8, 2, [iccp, cicp], bytes))

    full_range = "scale=out_color_matrix=smpte170m:out_range=full,format=yuv420p"
    x265 = "keyint=1:bframes=0:log-level=error:range=full:colormatrix=smpte170m"
    single_mp4, tiles_mp4 = os.path.join(work, "colors.mp4"), os.path.join(work, "colors-tiles.mp4")
    ffmpeg(*source, "-frames:v", "1", "-vf", full_range, *X265, "-crf", "4", "-x265-params", x265, single_mp4)
    ffmpeg(
        *source, "-frames:v", "2", "-vf", "untile=2x1," + full_range, *X265, "-crf", "4",
        "-x265-params", x265, tiles_mp4,
    )
    colr = box("colr", b"prof" + P3)
    hvcc, single = samples(single_mp4)
    write("photo-p3.heic", heif(
        items=[(1, "hvc1", False, single[0], None)], primary=1, props=[hvcc, ispe(4 * SIDE, 2 * SIDE), colr],
        assoc=[(1, [(1, True), (2, False), (3, False)])], refs=[], idat=b"",
    ))
    # A grid of two tiles: the profile on the tiles alone, and on the grid alone.
    hvcc, tiles = samples(tiles_mp4)
    grid = struct.pack(">BBBBHH", 0, 0, 0, 1, 4 * SIDE, 2 * SIDE)
    for name, on_tiles, on_grid in (
        ("photo-p3-tiles.heic", [(4, False)], []),
        ("photo-p3-grid.heic", [], [(4, False)]),
    ):
        write(name, heif(
            items=[
                (10, "hvc1", True, tiles[0], None),
                (11, "hvc1", True, tiles[1], None),
                (30, "grid", False, None, (0, len(grid))),
            ],
            primary=30, props=[hvcc, ispe(2 * SIDE, 2 * SIDE), ispe(4 * SIDE, 2 * SIDE), colr],
            assoc=[(k, [(1, True), (2, False), *on_tiles]) for k in (10, 11)] + [(30, [(3, False), *on_grid])],
            refs=[("dimg", 30, [10, 11])], idat=grid,
        ))
    # Display P3 by number, without a profile.
    tags = "setparams=color_primaries=smpte432:color_trc=iec61966-2-1:colorspace=smpte170m:range=pc"
    ffmpeg(
        *source, "-frames:v", "1", "-vf", full_range + "," + tags,
        "-c:v", "libaom-av1", "-still-picture", "1", "-crf", "4", os.path.join(OUT, "photo-p3.avif"),
    )


def main():
    one = ["-f", "lavfi", "-i", SMALL, "-frames:v", "1"]
    for name in ("photo.jpg", "photo.bmp", "photo.gif"):
        ffmpeg(*one, os.path.join(OUT, name))
    # RGB, as cameras and scanners write TIFF (FFmpeg's own choice would be YCbCr 4:2:0).
    ffmpeg(*one, "-pix_fmt", "rgb24", os.path.join(OUT, "photo.tif"))
    ffmpeg(*one, "-c:v", "libwebp", os.path.join(OUT, "photo.webp"))
    ffmpeg(*one, "-c:v", "libaom-av1", "-still-picture", "1", os.path.join(OUT, "photo.avif"))
    ffmpeg(
        "-f", "lavfi", "-i", "color=c=red:s=64x48,format=rgba,geq=r='255':g='0':b='0':a='if(lt(X,32),255,0)'",
        "-frames:v", "1", "-c:v", "libwebp", "-lossless", "0", os.path.join(OUT, "photo-alpha.webp"),
    )
    # At one frame a second the three differ; at the default rate they are alike and the encoder
    # writes a still.
    three = ["-f", "lavfi", "-i", SMALL + ":r=1", "-frames:v", "3"]
    ffmpeg(*three, "-c:v", "libwebp_anim", os.path.join(OUT, "photo-anim.webp"))
    ffmpeg(*three, "-f", "apng", os.path.join(OUT, "photo-anim.png"))
    ffmpeg("-f", "lavfi", "-i", "testsrc2=s=128x96", "-frames:v", "1", os.path.join(OUT, "photo-grid-reference.png"))
    with tempfile.TemporaryDirectory() as work:
        heic_files(work)
        color_files(work)
    exif_files()
    print("made the photos in", os.path.normpath(OUT))


if __name__ == "__main__":
    sys.exit(main())

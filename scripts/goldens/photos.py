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
    ffmpeg("-f", "lavfi", "-i", "testsrc2=s=128x96", "-frames:v", "1", os.path.join(OUT, "photo-grid-reference.png"))
    with tempfile.TemporaryDirectory() as work:
        heic_files(work)
    exif_files()
    print("made the photos in", os.path.normpath(OUT))


if __name__ == "__main__":
    sys.exit(main())

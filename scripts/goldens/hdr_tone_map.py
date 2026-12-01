#!/usr/bin/env python3
"""Makes the HDR tone mapping goldens (#16): tests/golden/hdr/{pq,hlg}.mp4 and {pq,hlg}.png.

Each clip is the same test card, 160x96, 10-bit 4:2:0 BT.2020 HEVC, encoded losslessly by
libx265 (the ffmpeg program on the developer's machine; never part of Clipra), one second at
30 fps, tagged PQ or HLG. Each PNG is the SDR BT.709 picture Clipra should draw from it,
computed here from the clip's code values with the tone mapping of `crates/clipra-gpu/src/nv12.rs`
written again in double precision: an implementation of its own to check the shader against.

The card, in rows of 16 lines (light in cd/m2, BT.2020 primaries):

  0      grey steps: 0, 1, 5, 20, 50, 100, 203 (reference white), 400, 700, 1000
  1      colours inside BT.709 at SDR levels: the primaries and secondaries, skin, sky,
         foliage, warm white
  2, 3   a ramp of the signal from 0 to 1, left to right
  4      colours outside BT.709: BT.2020's primaries and secondaries and three mixes, near
         100 cd/m2
  5      the same colours bright, up to the 1000 cd/m2 peak

Run from anywhere: python3 scripts/goldens/hdr_tone_map.py. Needs ffmpeg with libx265 and
nothing outside Python's standard library.
"""

import math
import os
import struct
import subprocess
import sys
import zlib

WIDTH, HEIGHT, FPS, FRAMES = 160, 96, 30, 30
OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../tests/golden/hdr")

# SMPTE ST 2084 (PQ).
M1 = 2610 / 16384
M2 = 2523 / 4096 * 128
C1 = 3424 / 4096
C2 = 2413 / 4096 * 32
C3 = 2392 / 4096 * 32
# ITU-R BT.2100 (HLG).
HLG_A = 0.17883277
HLG_B = 1 - 4 * HLG_A
HLG_C = 0.5 - HLG_A * math.log(4 * HLG_A)
HLG_GAMMA = 1.2
# BT.2408's reference white and the assumed source peak, cd/m2.
WHITE = 203.0
PEAK = 1000.0
# Luma weights.
K2020 = (0.2627, 0.6780, 0.0593)
K709 = (0.2126, 0.7152, 0.0722)


def primaries_to_xyz(primaries, white=(0.3127, 0.3290)):
    """The RGB to XYZ matrix of chromaticities (D65)."""

    def xyz(x, y):
        return [x / y, 1.0, (1 - x - y) / y]

    cols = [xyz(*p) for p in primaries]
    p = [[cols[c][r] for c in range(3)] for r in range(3)]
    s = mat_vec(inverse(p), xyz(*white))
    return [[p[r][c] * s[c] for c in range(3)] for r in range(3)]


def inverse(a):
    (a0, a1, a2), (b0, b1, b2), (c0, c1, c2) = a
    det = a0 * (b1 * c2 - b2 * c1) - a1 * (b0 * c2 - b2 * c0) + a2 * (b0 * c1 - b1 * c0)
    return [
        [(b1 * c2 - b2 * c1) / det, (a2 * c1 - a1 * c2) / det, (a1 * b2 - a2 * b1) / det],
        [(b2 * c0 - b0 * c2) / det, (a0 * c2 - a2 * c0) / det, (a2 * b0 - a0 * b2) / det],
        [(b0 * c1 - b1 * c0) / det, (a1 * c0 - a0 * c1) / det, (a0 * b1 - a1 * b0) / det],
    ]


def mat_mul(a, b):
    return [[sum(a[r][k] * b[k][c] for k in range(3)) for c in range(3)] for r in range(3)]


def mat_vec(a, v):
    return [sum(a[r][k] * v[k] for k in range(3)) for r in range(3)]


XYZ_709 = primaries_to_xyz([(0.64, 0.33), (0.30, 0.60), (0.15, 0.06)])
XYZ_2020 = primaries_to_xyz([(0.708, 0.292), (0.170, 0.797), (0.131, 0.046)])
TO_709 = mat_mul(inverse(XYZ_709), XYZ_2020)
TO_2020 = inverse(TO_709)


def pq_light(e):
    """A PQ signal to light, 1.0 = 10000 cd/m2."""
    p = min(max(e, 0.0), 1.0) ** (1 / M2)
    return (max(p - C1, 0.0) / (C2 - C3 * p)) ** (1 / M1)


def pq_signal(light):
    y = max(light, 0.0) ** M1
    return ((C1 + C2 * y) / (1 + C3 * y)) ** M2


def hlg_scene(e):
    return e * e / 3 if e <= 0.5 else (math.exp((e - HLG_C) / HLG_A) + HLG_B) / 12


def hlg_oetf(scene):
    return math.sqrt(3 * scene) if scene <= 1 / 12 else HLG_A * math.log(12 * scene - HLG_B) + HLG_C


def eetf(e):
    """BT.2390's EETF from the source peak to reference white, on PQ signals."""
    source = pq_signal(PEAK / 10000)
    max_lum = pq_signal(WHITE / 10000) / source
    ks = 1.5 * max_lum - 0.5
    e1 = min(max(e / source, 0.0), 1.0)
    if e1 < ks:
        return e1 * source
    t = (e1 - ks) / (1 - ks)
    bent = (
        (2 * t**3 - 3 * t**2 + 1) * ks
        + (t**3 - 2 * t**2 + t) * (1 - ks)
        + (-2 * t**3 + 3 * t**2) * max_lum
    )
    return bent * source


def to_sdr(signal, transfer):
    """BT.2020 R'G'B' (PQ or HLG) to SDR BT.709 R'G'B', 0 to 1."""
    if transfer == "pq":
        light = [pq_light(c) for c in signal]
    else:
        scene = [hlg_scene(c) for c in signal]
        ys = sum(k * c for k, c in zip(K2020, scene))
        light = [PEAK / 10000 * max(ys, 1e-6) ** (HLG_GAMMA - 1) * c for c in scene]
    rgb = mat_vec(TO_709, light)
    low = min(rgb)
    if low < 0:
        luma = sum(k * c for k, c in zip(K709, rgb))
        rgb = [luma + (c - luma) * (luma / (luma - low)) for c in rgb] if luma > 0 else [0.0] * 3
    peak = max(rgb)
    if peak > 0:
        rgb = [c * pq_light(eetf(pq_signal(peak))) / peak for c in rgb]
    return [min(max(c / (WHITE / 10000), 0.0), 1.0) ** (1 / 2.4) for c in rgb]


def light_to_signal(nits, transfer):
    """Display light (cd/m2, BT.2020) to R'G'B', clipped to what the transfer holds."""
    if transfer == "pq":
        return [pq_signal(n / 10000) for n in nits]
    # Undo the OOTF on the nominal 1000 cd/m2 display, then the OETF.
    yd = sum(k * n for k, n in zip(K2020, nits)) / PEAK
    if yd <= 0:
        return [0.0] * 3
    ys = yd ** (1 / HLG_GAMMA)
    return [min(hlg_oetf(max(n / PEAK / ys ** (HLG_GAMMA - 1), 0.0)), 1.0) for n in nits]


def code_values(signal):
    """R'G'B' to 10-bit limited range Y'CbCr (BT.2020 non-constant luminance)."""
    r, g, b = (min(max(c, 0.0), 1.0) for c in signal)
    y = K2020[0] * r + K2020[1] * g + K2020[2] * b
    cb = (b - y) / (2 * (1 - K2020[2]))
    cr = (r - y) / (2 * (1 - K2020[0]))
    return round(64 + 876 * y), round(512 + 896 * cb), round(512 + 896 * cr)


def in_709(rgb, scale):
    return [scale * c for c in mat_vec(TO_2020, rgb)]


def brightest(rgb, nits):
    top = max(rgb)
    return [nits * c / top for c in rgb]


GREYS = [0, 1, 5, 20, 50, 100, 203, 400, 700, 1000]
SDR_COLOURS = [
    in_709([1, 0, 0], 100),
    in_709([0, 1, 0], 100),
    in_709([0, 0, 1], 100),
    in_709([1, 1, 0], 100),
    in_709([0, 1, 1], 100),
    in_709([1, 0, 1], 100),
    in_709([0.80, 0.55, 0.42], WHITE),
    in_709([0.35, 0.55, 0.85], WHITE),
    in_709([0.20, 0.40, 0.10], WHITE),
    in_709([1.00, 0.95, 0.85], WHITE),
]
WIDE = [
    [1, 0, 0],
    [0, 1, 0],
    [0, 0, 1],
    [1, 1, 0],
    [0, 1, 1],
    [1, 0, 1],
    [1, 0.3, 0],
    [0, 1, 0.4],
    [0.5, 0, 1],
    [1, 1, 1],
]


def card(transfer):
    """The card's 4:2:0 planes of code values: luma rows and Cb and Cr at half size."""
    patches = [
        [[g, g, g] for g in GREYS],
        SDR_COLOURS,
        None,
        None,
        [brightest(c, 100) for c in WIDE],
        [brightest(c, PEAK) for c in WIDE],
    ]
    luma = [[0] * WIDTH for _ in range(HEIGHT)]
    cb = [[512] * (WIDTH // 2) for _ in range(HEIGHT // 2)]
    cr = [[512] * (WIDTH // 2) for _ in range(HEIGHT // 2)]
    for row, colours in enumerate(patches):
        for y in range(row * 16, row * 16 + 16):
            for x in range(WIDTH):
                if colours is None:
                    luma[y][x] = round(64 + 876 * x / (WIDTH - 1))
                    continue
                code = code_values(light_to_signal(colours[x // 16], transfer))
                luma[y][x] = code[0]
                cb[y // 2][x // 2] = code[1]
                cr[y // 2][x // 2] = code[2]
    return luma, cb, cr


def sample(plane, cx, cy):
    """Bilinear at texel coordinates, clamped to the edge, as the GPU's sampler reads."""
    h, w = len(plane), len(plane[0])
    x0, y0 = math.floor(cx), math.floor(cy)
    fx, fy = cx - x0, cy - y0

    def at(x, y):
        return plane[min(max(y, 0), h - 1)][min(max(x, 0), w - 1)]

    top = at(x0, y0) * (1 - fx) + at(x0 + 1, y0) * fx
    bottom = at(x0, y0 + 1) * (1 - fx) + at(x0 + 1, y0 + 1) * fx
    return top * (1 - fy) + bottom * fy


def expected(luma, cb, cr, transfer):
    """The SDR picture Clipra should draw, 8-bit RGB rows."""
    kr, kb = K2020[0], K2020[2]
    kg = 1 - kr - kb
    rows = []
    for y in range(HEIGHT):
        row = []
        for x in range(WIDTH):
            # A luma texel's centre sits a quarter of a chroma texel inside the chroma's.
            u = (sample(cb, x / 2 - 0.25, y / 2 - 0.25) - 512) / 896
            v = (sample(cr, x / 2 - 0.25, y / 2 - 0.25) - 512) / 896
            yy = (luma[y][x] - 64) / 876
            signal = [
                yy + 2 * (1 - kr) * v,
                yy - 2 * kb * (1 - kb) / kg * u - 2 * kr * (1 - kr) / kg * v,
                yy + 2 * (1 - kb) * u,
            ]
            signal = [min(max(c, 0.0), 1.0) for c in signal]
            row.extend(int(c * 255 + 0.5) for c in to_sdr(signal, transfer))
        rows.append(row)
    return rows


def write_png(path, rows):
    raw = b"".join(b"\x00" + bytes(row) for row in rows)

    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body))

    header = struct.pack(">IIBBBBB", WIDTH, HEIGHT, 8, 2, 0, 0, 0)
    with open(path, "wb") as f:
        f.write(b"\x89PNG\r\n\x1a\n")
        f.write(chunk(b"IHDR", header))
        f.write(chunk(b"IDAT", zlib.compress(raw, 9)))
        f.write(chunk(b"IEND", b""))


def encode(path, luma, cb, cr, transfer):
    frame = b"".join(
        struct.pack(f"<{len(row)}H", *row) for plane in (luma, cb, cr) for row in plane
    )
    trc = {"pq": "smpte2084", "hlg": "arib-std-b67"}[transfer]
    params = f"lossless=1:colorprim=bt2020:transfer={trc}:colormatrix=bt2020nc:range=limited"
    if transfer == "pq":
        # HDR10's metadata, as a phone writes it (Clipra assumes the 1000 cd/m2 peak).
        params += (
            ":master-display=G(8500,39850)B(6550,2300)R(35400,14600)WP(15635,16450)"
            "L(10000000,1):max-cll=1000,400"
        )
    command = [
        "ffmpeg", "-v", "error", "-y",
        "-f", "rawvideo", "-pix_fmt", "yuv420p10le", "-s", f"{WIDTH}x{HEIGHT}", "-r", str(FPS),
        "-i", "-",
        # Tags the frames as they are: asked for as output options, the tags make ffmpeg
        # convert the untagged input to them.
        "-vf", f"setparams=range=tv:color_primaries=bt2020:color_trc={trc}:colorspace=bt2020nc",
        "-c:v", "libx265", "-preset", "medium", "-x265-params", params + ":log-level=error",
        "-pix_fmt", "yuv420p10le", "-tag:v", "hvc1", "-movflags", "+faststart", "-an", path,
    ]
    subprocess.run(command, input=frame * FRAMES, check=True)


def check_reference():
    """The constants against the standards' published values."""
    assert abs(pq_signal(0.1) - 0.751827) < 1e-6, pq_signal(0.1)
    assert abs(pq_signal(0.0203) - 0.580689) < 1e-6
    # BT.2408: HLG's 75% signal is reference white on the nominal display.
    grey = hlg_scene(0.75)
    assert abs(PEAK * grey**HLG_GAMMA - WHITE) < 1, PEAK * grey**HLG_GAMMA
    assert abs(TO_709[0][0] - 1.6605) < 1e-4 and abs(TO_709[2][2] - 1.1187) < 1e-4
    for transfer in ("pq", "hlg"):
        back = to_sdr(light_to_signal([WHITE] * 3, transfer), transfer)
        print(f"{transfer}: reference white comes out at {back[0] * 255:.1f} of 255")


def main():
    check_reference()
    os.makedirs(OUT, exist_ok=True)
    for transfer in ("pq", "hlg"):
        luma, cb, cr = card(transfer)
        encode(os.path.join(OUT, f"{transfer}.mp4"), luma, cb, cr, transfer)
        write_png(os.path.join(OUT, f"{transfer}.png"), expected(luma, cb, cr, transfer))
        print(f"wrote {transfer}.mp4 and {transfer}.png in {os.path.normpath(OUT)}")


if __name__ == "__main__":
    sys.exit(main())

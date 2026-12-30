# Benchmarks

The performance budgets of ADR 0006, measured on the reference machine and the minimum machine (roadmap `M10-budgets`). Run them again before each release and after changes to the engine, the GPU code or the AI runtimes, and add the results here.

## How to run

```sh
cargo xtask budgets                              # here, against the reference budgets
cargo xtask budgets --remote 192.168.87.75       # on Suseł, against the minimum budgets
cargo xtask budgets --only seek-4k30,cutout      # some runs (`clipra-bench list`)
```

`cargo xtask budgets` builds `clipra` and `clipra-bench` as the release packages are built (against our LGPL FFmpeg, `target/ffmpeg-9.1`, with `lib/` found through their RPATH) into `target/bench/bundle`, with ONNX Runtime from `cargo xtask onnxruntime` and Whisper base and DeepFilterNet 3 from the developer cache. It makes the bench media once in the developer cache (`bench-media`, about 1 GB, with the `ffmpeg` program), then runs `clipra-bench run`, which prints a Markdown table against the machine's budgets and writes `target/bench/<machine>.json`.

With `--remote HOST` the bundle and the media are copied with rsync into `~/clipra-bench` on HOST and run there over ssh. The remote machine needs no Rust, compiler or root: glibc 2.44 or newer, Vulkan, the system libraries the .deb depends on (libopenh264, libva, libvulkan, ...) and, for the start and the timeline, `kwin_wayland` or `sway`.

The runs that need a window start the app in a headless compositor of their own (`kwin_wayland --virtual`, else `sway` on its headless backend), never on the user's desktop: a locked or hidden desktop draws no frames. The app's folders, settings and shader cache are under the bench's work folder, so the user's projects and settings are never read or changed.

## What is measured

Every run is a process of its own, so its peak memory and GPU state are its own. The preview, seek and export runs use the app's own code: the player, the compositor and the export of `clipra-engine`, with the project built as the app builds it.

| Run | How |
|---|---|
| Start to Home | `clipra` started with `CLIPRA_REPORT_FIRST_FRAME=1`, which prints a line when the window's first frame is drawn; the time from starting the program to that line. Three projects on Home, onboarding seen. The first start (empty shader cache, as after an install) is reported apart; the measurement is the median of 5 starts after it. |
| Open a project | The 4K30 project read from the library, its render timeline built, the player's decoders opened and the first frame drawn (median of 5). No budget. |
| Preview | The player plays the project silently on wall time (the sound clock paces it the same), ticked every 8 ms as the editor ticks it, drawing into an offscreen target at the preview's size and waiting for the GPU after each frame as presenting it would. Played for 1 s, then counted for 10 s: the new video frames drawn per second of the clip that showed the fewest. |
| Seek | 15 seeks to positions spread over the project, paused, ticked as above: until every layer shows the frame due (the exact frame), and until every layer shows a frame of the new place (one decoded on the way to it; the frame from before the seek, which the preview shows until then, doesn't count). The measurement is the slowest exact frame. Before them, the decoders open with one seek that is not counted. |
| Next frame | 10 steps of one frame (Right), from inside a GOP: until the frame due shows. |
| Export | The export as the app runs it: drawn at the output size from the originals, the format's default quality, no extras, written and deleted. |
| Auto captions | Whisper base on the 42 s speech clip, as the app transcribes a clip: the model loaded, the sound read and resampled, the language detected; on the GPU (whisper.cpp on Vulkan). Median of 3 (the first includes the driver compiling the GPU programs). |
| AI voice cleanup | DeepFilterNet 3 on the same 42 s at 48 kHz, on its default device (the CPU with 4 threads, ADR 0005), the model opened each time. Median of 3. The budget is ADR 0005's, 10 s of speech in under 1 s, scaled to 42 s. |
| Cutout | The masks job over a 15 s 1080p30 clip (the segmenter on every frame), then the preview of a person cut out over a background video, drawn at 1920 x 1080 and at 1280 x 720. |
| Timeline | `clipra --timeline-spike`: 500 clips on 6 lanes, scrolled and zoomed every frame for 8 s; the median frame rate of the seconds after the first two. It is the M1 prototype, not the editor's timeline. |
| Memory | The largest peak resident memory of the runs (VmHWM); the app's own at Home is in the start's row. GPU memory is not counted. |

The projects:

- **4K30**: 3 video layers of 42 s from three 4K30 sources (H.264 45 Mbps, HEVC 35 Mbps, H.264 45 Mbps), each with two effects (Cinematic and Vignette, Vivid and Grain, Warm and Blur at 50); the first layer fills the frame, the other two are half size beside each other. Previewed at 1280 x 720, the editor's largest preview.
- **1080p30 from 4K**: the same layers in a 1080p30 project. Previewed at 1920 x 1080 ("drawn at 1080p").
- **1080p60**: 6 video layers of 1080p60 H.264 at 20 Mbps, no effects. Previewed at 1280 x 720.
- **Cutout**: a 1080p30 clip with Cutout (person, Layer below) over a 1080p60 clip, as a 1080p30 and a 720p30 project.

The bench media stand in for phone footage: FFmpeg's `testsrc2` pattern with grain (so that they cost what real footage costs to decode), a key frame every second, three B-frames between references, AAC sound. A seek decodes from the key frame before it, so the key frame interval decides the seek times; phones write one every second or two.

## Results

Measured on 2026-11-30 with the code of the commit that adds this file, the same bundle on both machines (`cargo xtask budgets`): Rust 1.100.1, our FFmpeg 9.1 (LGPL), whisper.cpp 1.9.6, ONNX Runtime 1.31.0.

### Reference machine

AMD Ryzen AI Max+ 395 with Radeon 8060S (RADV STRIX_HALO), Mesa 26.2.7, Fedora 45, kernel 7.3.6, 64 GB; the environment sets `radv_enable_unified_heap_on_apu=true`. Windowed runs in `kwin_wayland --virtual` (KWin 6.8.3). Other builds ran on the machine: the load average was 32 when the run started and 4 when it ended, so the CPU-bound numbers (export, AI) vary from run to run by up to 2 times; the budgets that pass here passed in every run but one (Cutout at 1080p under a load average above 50, see below).

| Measurement | Budget | Measured | Result | Notes |
|---|---|---|---|---|
| Start to Home | < 1.5 s | 0.10 s | pass | median of 5 (0.10 to 0.12 s); the first start, empty shader cache: 0.37 s; 99 MB at Home |
| Open a 3-layer 4K30 project | - | 238 ms | | median of 5; the first 673 ms |
| Preview, 4K30, 3 layers x 2 effects, at 1280 x 720 | >= 29 fps | 30.0 fps | pass | frames drawn in 1.3 ms (median), 4.4 ms (99th percentile) |
| Preview, 1080p60, 6 layers, at 1280 x 720 | >= 59 fps | 60.0 fps | pass | 0.8 ms, 2.2 ms |
| Preview, 1080p30 from 4K, 3 layers x 2 effects, at 1920 x 1080 | - | 30.0 fps | | 2.8 ms, 29.7 ms |
| Seek, 4K30, 3 layers, no proxies: a picture of the new place | < 150 ms | 90 ms | pass | slowest of 15; median 58 ms |
| Seek, 4K30, 3 layers, no proxies: the frame due | - | 193 ms | | slowest of 15; median 130 ms |
| Next frame, 4K30, 3 layers | - | 34 ms | | slowest of 10; median 9 ms |
| Seek, 1080p30 from 4K, 3 layers: a picture of the new place | - | 83 ms | | median 60 ms |
| Seek, 1080p30 from 4K, 3 layers: the frame due | - | 211 ms | | median 131 ms |
| Next frame, 1080p30 from 4K | - | 27 ms | | median 7 ms |
| Export 42 s, 3-layer 4K30, HEVC | < 42 s | 16.3 s | pass | `hevc_vulkan`, 77 fps, 134 MB |
| Export 42 s, 3-layer 4K30, H.264 | - | 18.1 s | | `h264_vulkan`, 70 fps |
| Export 42 s, 3-layer 4K30, AV1 | - | 16.2 s | | `av1_vulkan`, 78 fps |
| Export 42 s, 3-layer 1080p30 from 4K, HEVC | - | 13.3 s | | `hevc_vulkan`, 94 fps |
| Export 42 s, 3-layer 1080p30 from 4K, H.264 | - | 13.6 s | | `h264_vulkan`, 92 fps |
| Export 42 s, 3-layer 1080p30 from 4K, AV1 | - | 15.2 s | | `av1_vulkan`, 83 fps |
| Auto captions, Whisper base, 42 s | < 3 s | 0.47 s | pass | median of 3, on the GPU; the first 0.64 s |
| AI voice cleanup, DeepFilterNet 3, 42 s | < 4.2 s | 0.51 s | pass | median of 3, on the CPU |
| Cutout masks of a 1080p30 clip | - | 320 fps | | 450 frames in 1.4 s, 10 times real time |
| Preview with Cutout, 1080p30, at 1920 x 1080 | >= 29 fps | 30.0 fps | pass | 1.5 ms, 2.5 ms |
| Preview with Cutout, 720p30, at 1280 x 720 | - | 30.1 fps | | 1.2 ms, 2.1 ms |
| Timeline spike, 500 clips | >= 59 fps | 60.0 fps | pass | slowest second 59.8 fps |
| Peak memory | - | 454 MB | | the voice cleanup run; every other run under 240 MB |

The reference machine meets all its budgets, the seek budget as ADR 0006 words it (see below).

### Minimum machine (Suseł)

AMD Ryzen 5 7640HS with Radeon 760M (RADV PHOENIX), Mesa 26.2.4, Ubuntu 26.10, kernel 7.3.0, 25 GB. Windowed runs in `sway` 1.12 on its headless backend. Load average about 1.

| Measurement | Budget | Measured | Result | Notes |
|---|---|---|---|---|
| Start to Home | < 2 s | 0.10 s | pass | median of 5 (0.09 to 0.10 s); the first start, empty shader cache: 0.28 s; 133 MB at Home |
| Open a 3-layer 4K30 project | - | 226 ms | | median of 5; the first 219 ms |
| Preview, 4K30, 3 layers x 2 effects, at 1280 x 720 | - | 30.0 fps | | 2.7 ms, 4.8 ms |
| Preview, 1080p60, 6 layers, at 1280 x 720 | - | 60.1 fps | | 2.1 ms, 4.7 ms |
| Preview, 1080p30 from 4K, 3 layers x 2 effects, at 1920 x 1080 | >= 29 fps | 30.1 fps | pass | 7.4 ms, 16.3 ms |
| Seek, 4K30, 3 layers: a picture of the new place | - | 99 ms | | median 60 ms |
| Seek, 4K30, 3 layers: the frame due | - | 195 ms | | median 132 ms |
| Next frame, 4K30 | - | 27 ms | | median 8 ms |
| Seek, 1080p30 from 4K, 3 layers: a picture of the new place | < 250 ms | 96 ms | pass | median 69 ms |
| Seek, 1080p30 from 4K, 3 layers: the frame due | - | 208 ms | | median 146 ms |
| Next frame, 1080p30 from 4K | - | 17 ms | | median 15 ms |
| Export 42 s, 3-layer 4K30, HEVC | - | 41.8 s | | `hevc_vulkan`, 30 fps |
| Export 42 s, 3-layer 4K30, H.264 | - | 43.9 s | | `h264_vulkan`, 29 fps |
| Export 42 s, 3-layer 4K30, AV1 | - | 41.7 s | | `av1_vulkan`, 30 fps |
| Export 42 s, 3-layer 1080p30 from 4K, HEVC | < 42 s | 21.3 s | pass | `hevc_vulkan`, 59 fps, 36 MB |
| Export 42 s, 3-layer 1080p30 from 4K, H.264 | - | 21.7 s | | `h264_vulkan`, 58 fps |
| Export 42 s, 3-layer 1080p30 from 4K, AV1 | - | 21.3 s | | `av1_vulkan`, 59 fps |
| Auto captions, Whisper base, 42 s | < 10 s | 1.01 s | pass | median of 3, on the GPU; the first 1.03 s |
| AI voice cleanup, DeepFilterNet 3, 42 s | < 4.2 s | 0.71 s | pass | median of 3, on the CPU |
| Cutout masks of a 1080p30 clip | - | 287 fps | | 450 frames in 1.6 s |
| Preview with Cutout, 1080p30, at 1920 x 1080 | - | 30.0 fps | | 2.9 ms, 5.4 ms |
| Preview with Cutout, 720p30, at 1280 x 720 | >= 29 fps | 30.1 fps | pass | 1.8 ms, 3.1 ms |
| Timeline spike, 500 clips | - | 61.0 fps | | sway's headless output paces a little over 60 Hz |
| Peak memory | - | 485 MB | | the voice cleanup run; every other run under 275 MB |

The minimum machine meets all its budgets. Its 4K exports run at 30 fps, about real time: the 760M decodes three 4K30 streams at about the rate they play (4K has no budget there).

## The seek budget, read as "a frame on screen"

ADR 0006 asks for "a frame on screen" less than 150 ms (reference) and 250 ms (minimum) after a seek, without proxies. The budgets apply to the first picture of the new place: the preview shows each frame decoded on the way to the one due, so every layer shows a frame of the new place within 90 ms (slowest of 15 on the reference machine) and the frame due follows. The owner chose this reading on 2026-11-30, when the exact frame measured 193 ms against 150 ms on the reference machine (median 130 ms); the exact frame stays in the tables so that a regression shows.

Why the exact frame takes longer: a seek decodes each layer from the key frame before the time. The bench's sources have a key frame every second and three B-frames between references, and the three layers start together, so their GOPs line up: a seek to the end of a GOP needs about 16 reference frames decoded per layer, 48 for the three, before the frames due exist. RADV exposes one video decode queue on both GPUs, and the three decoders share it at about 3.7 ms per 4K frame (about 270 frames a second), which makes 175 to 180 ms of decoding alone. The frames that nothing refers to are no longer decoded (see the fixes); what is left cannot be skipped without decoding wrong pictures, and decoding on the CPU as well would break "hardware first". Sources with a key frame every half second halve it (phones write one every 1 or 2 s); proxies would too, which the budget rules out.

Nothing misses. Earlier runs while the reference machine was loaded by other builds (load average 50 to 85) once measured the Cutout preview at 1080p at 28.2 fps with frames of up to 57 ms; it measured 30.0 fps in every run since, so that was the load, not the app.

## The VA-API encode fallback

VA-API encodes where Vulkan Video can't encode the codec or the size (#22). Since #53 it takes the export's frames as Vulkan images shared as dma-bufs, so nothing is read back (`docs/architecture.md`, section 4). Measured on Suseł on 2026-12-02 with the same bundle, run back to back at a load average of about 1, through the developer switch (CLAUDE.md, Build): `encode` hides Vulkan Video encode, and `encode,dmabuf` also hides the dma-bufs, which gives #22's frames in memory.

| Export 42 s, 3 layers, HEVC | `hevc_vulkan` | `hevc_vaapi`, Vulkan images (#53) | `hevc_vaapi`, frames in memory (#22) |
|---|---|---|---|
| 4K30 | 41.81 s, 41.73 s (30 fps) | 46.05 s, 46.13 s (27 fps) | 47.84 s, 47.58 s (26 fps) |
| 1080p30 from 4K | 21.25 s, 21.29 s (59 fps) | 22.39 s, 22.40 s (56 fps) | - |

The minimum machine's budgeted export (1080p30 from 4K, < 42 s) passes on VA-API. At 4K, VA-API stays about 4.4 s (10%) slower than Vulkan Video, which meets 42 s on the same GPU. Without the read back, the export's own work for a frame costs the same on both encoders: converting to NV12 and copying it into the encoder's image took 2.4 to 2.5 s over the 1260 frames either way, and handing the frame to the encoder about 0.2 ms more per frame on VA-API. The rest is the wait for the frame's compositing on the GPU, about 4 s more over the export: compositing waits for the three 4K sources, which Vulkan Video decodes on the 760M's one video engine, and the VA driver's encode work shares that engine. At 1080p the encode is a quarter of the size and the gap 1.1 s. VA-API's preset is not the cause: Mesa's default is its fastest (`-compression_level` 1, 7 and 31 were slower on the reference machine), and both encoders keep two frames in flight. The image's DRM modifier doesn't matter either: linear images measured 46.80 s and 49.06 s, against 46.40 s and 46.21 s with the tiled modifier the driver picks.

## Fixes made

All in `crates/clipra-engine/src/source.rs` (the video source behind the preview, the stills and the export) and `crates/clipra-media/src/decode.rs`, with `crates/clipra-engine/tests/video_source.rs` testing each on the H.264 and HEVC test clips (hardware and lavapipe):

1. **Frames before a seek's target that no other frame refers to are not decoded.** Each packet is sent with FFmpeg's `skip_frame` set to `AVDISCARD_NONREF` when it ends at least one and a half of its own length before the target (`VideoDecoder::skip_before`) and a later picture that shows by the target has been read after it (`Demuxer::another_shows_by`, #394), so the last one before a pause or the file's end is decoded, whatever its length says; the frame due and every frame after it are decoded as before. With three B-frames between references this halves the decoding of a seek. Until #328 a packet that ended by the target was enough. Of a picture stored as two fields in packets of their own (AVCHD cameras), a seek to its second half then decoded only the second; the two are now decoded or left out together, for less than one more decoded picture per seek on average.
2. **A seek into the frames decoded ahead, or up to 0.5 s past them, decodes on** instead of flushing the decoder and going back to the key frame: the frames kept stay on screen until the one due comes. Next frame (Right) took 245 to 283 ms (median) on three 4K layers, and now 3 to 9 ms. Pressing play, and the seek after each edit, no longer decode the GOP again either. Of a scan's jumps back that come before the last one got there, only the first goes back to the key frame: the next ones decode on from its first packet on, also before any picture has come (#364, #392). So does a seek to the time the last one asked for, unless playback has gone past it (#414): a frozen frame has one media time, so a scan asks for it at every tick.
3. **A seek that lands on a key frame showing after the target goes back to the key frame before it** (fix of a wrong frame). The demuxer seeks by decoding time, and with B-frames a key frame is decoded a few frames before it shows: seeking 0.4 s into `small-hevc.mp4` showed the frame at 0.5 s.
4. **A seek near the end of a file no longer leaves the source "ended"** with no frame (fix of a race): the end the decoder reached counted even when a seek had come meanwhile, and `wait_for` (the export's) gave up.

With 1 and 2, on the reference machine at a load average of about 20, the slowest seek to the frame due went from 321 to 443 ms to 241 to 257 ms (4K30) and from 363 to 388 ms to 251 to 259 ms (1080p30 from 4K); on Suseł from 284 ms to 195 ms (4K30) and from 318 ms to 208 ms (1080p30 from 4K), which brought its exact frame under 250 ms.

For the bench itself, the app prints `clipra: first frame` when `CLIPRA_REPORT_FIRST_FRAME` is set (`crates/clipra-ui/src/app.rs`), and `cargo xtask package`'s library resolver is shared with `cargo xtask budgets` (`package::shipped_libraries`).

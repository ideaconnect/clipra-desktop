# Third-party components

Every component Clipra Desktop builds on, with its license. The policy is ADR 0002; `cargo deny check licenses` enforces it for Rust crates, and this list covers what cargo cannot see (C and C++ libraries, models, fonts). Keep it in sync with the build: add a row when a dependency is added.

## Libraries

| Component | Use | License |
|---|---|---|
| Rust crates (resolved in `Cargo.lock`) | Everything in `crates/` | The ADR 0002 allowlist, checked by cargo-deny; the crates the app ships, each with its own license file, are generated into the Open source licenses screen by `cargo xtask licenses` (`crates/clipra-ui/src/licenses/crates.rs`; CI runs it with `--check`) |
| FFmpeg 9.1 (libavformat, libavcodec, libavutil, libswresample, libswscale), built by `cargo xtask ffmpeg` from the release tarball with `packaging/ffmpeg/patches`, without GPL, version 3 or nonfree parts, linked dynamically and shipped in every package | Demux, decode, encode, mux, hardware video through Vulkan Video and VA-API (`clipra-media`) | LGPL-2.1-or-later (reviewed exception, ADR 0002) |
| Slint (`slint`, `slint-build` and its `i-slint-*` crates) | The UI, compiled at build time by `slint-build` (`clipra-ui`) | Slint Royalty-free Desktop, Mobile, and Web Applications License 2.0 (reviewed exception, ADR 0002) |
| wgpu, wgpu-hal, naga | GPU rendering and compute on Vulkan (`clipra-gpu`) | MIT or Apache-2.0 |
| ash | Vulkan bindings (`clipra-gpu`) | MIT or Apache-2.0 |
| pollster 0.4 | Blocks on wgpu's future that lists the Vulkan adapters, so GPU setup can run synchronously (`clipra-gpu`) | MIT or Apache-2.0 (published as `Apache-2.0/MIT`) |
| thiserror 2 | Error types (`clipra-model` and seven more crates) | MIT or Apache-2.0 |
| anyhow 1 | Errors in the `clipra` binary, `clipra-bench` and `xtask` | MIT or Apache-2.0 |
| log 0.4 and env_logger 0.11 | Log messages in most crates; `clipra` and `clipra-bench` print them, filtered by `RUST_LOG` | MIT or Apache-2.0 |
| whisper.cpp v1.9.6 (ggml-org/whisper.cpp, release tarball SHA-256 `7ab15dc88022d2425ad94dcffd8abbf1b6d7018089b4e48d6b40780738e0b445`), with ggml, built by `crates/clipra-ml/build.rs` with the Vulkan backend and the CPU backend as the fallback, linked statically | Speech to text, language detection, translate to English (`clipra-ml`) | MIT |
| SPIRV-Headers `vulkan-sdk-1.4.363.0` (KhronosGroup/SPIRV-Headers, tarball SHA-256 `5b3a0d099f5c7649e29c0938476c462e71d66ad89a0bde42fa1ba3eb476956c9`), header only, at build time | Included by ggml's Vulkan backend (`clipra-ml` build) | MIT (Khronos variant) |
| ureq 3.5 and ureq-proto, with rustls 0.23, rustls-webpki, ring 0.17 and webpki-roots 1.0 (the Mozilla CA roots) | Model downloads over HTTPS with resumable range requests (`clipra-ml`); the "Check for updates" request to GitHub (`clipra-engine`) | MIT or Apache-2.0; rustls Apache-2.0, ISC or MIT; rustls-webpki ISC; ring Apache-2.0 and ISC; webpki-roots CDLA-Permissive-2.0 |
| flate2 1.1 (miniz_oxide backend) | Unpacking gzipped model files (`clipra-ml`) | MIT or Apache-2.0 |
| bzip2-rs 0.1.2 (pure Rust bzip2 decompressor, with crc32fast and tinyvec, both already in the tree) | Unpacking Cisco's OpenH264 binary, which Cisco publishes as `.bz2` (`clipra-ml`) | MIT or Apache-2.0; tinyvec Zlib, Apache-2.0 or MIT |
| sha2 0.10 | SHA-256 checks of downloaded models, of OpenH264, and of the native sources (`clipra-ml`) | MIT or Apache-2.0 |
| ONNX Runtime 1.31.0 (source tarball of the tag `v1.31.0`, commit 402979ac1bef89dcd55add41eaa7277c407599eb, from pyke's copy of the repository: `github.com/pykeio/onnxruntime/archive/refs/tags/v1.31.0.tar.gz`, SHA-256 `a7e84230b5d509e48fbd6b73c2453a56345ccb22da34a46dac1f0cb4a2d6507b`; Microsoft's repository answers 404), built by `cargo xtask onnxruntime` (and the Flatpak's `onnxruntime` module, offline, from the same pinned sources) as one shared library with the CPU and WebGPU execution providers and without telemetry, loaded at run time; shipped as `lib/libonnxruntime.so.1` in every release package and in the Flatpak's `/app/lib`, with the license texts below and `SOURCE.md` (where each part's exact source is) in `licenses/onnxruntime/` | DeepFilterNet 3 and the MediaPipe models: Cutout, Follow face, Reframe, AI voice cleanup (`clipra-ml`) | MIT |
| Built into that library from ONNX Runtime's pinned `cmake/deps.txt` (`DEPS` in `xtask/src/onnxruntime.rs`, always from these sources, never the system's): Abseil, protobuf, ONNX, FlatBuffers, RE2, date, SafeInt, Microsoft GSL, Boost.Mp11, nlohmann/json, cpuinfo; and Eigen | ONNX Runtime's own code | Apache-2.0, BSD-3-Clause, Apache-2.0, Apache-2.0, BSD-3-Clause, MIT, MIT, MIT, BSL-1.0, MIT, BSD-2-Clause; Eigen MPL-2.0 (reviewed exception, ADR 0002), with the two s390x build patches ONNX Runtime's build applies (`cmake/patches/eigen`; on x86 the code they touch is unchanged) |
| Dawn `v20260916.214021` (google/dawn, with Tint), patched by ONNX Runtime's build, linked into the ONNX Runtime library with ONNX Runtime's Abseil; with the commits its `DEPS` pins of SPIRV-Headers, SPIRV-Tools, Vulkan-Headers and Vulkan-Utility-Libraries (`DAWN_DEPS` in `xtask/src/onnxruntime.rs`); Jinja2 and MarkupSafe (Chromium's copies) run its code generator at build time only | The WebGPU execution provider on Vulkan | BSD-3-Clause; MIT (Khronos), Apache-2.0, Apache-2.0 or MIT, Apache-2.0; Jinja2 and MarkupSafe BSD-3-Clause (not shipped) |
| `ort` 2.0.0-rc.15 and `ort-sys` (pykeio/ort), `load-dynamic`, with libloading 0.9 and smallvec | The Rust binding to ONNX Runtime (`clipra-ml`) | MIT or Apache-2.0; libloading ISC |
| libva 2.x (`libva.so.2`), the system's, loaded at run time with libloading 0.8 (already in the tree through ash); never linked or shipped by Clipra (our FFmpeg links it for VA-API) | What VA-API encodes on the GPU: profiles, entry points, surface limits (`clipra-media`) | MIT; libloading ISC |
| Marian NMT, browsermt fork (`browsermt/marian-dev` at `2781d735`), with SentencePiece (`browsermt/sentencepiece` at `ae41b774`), intgemm (`kpu/intgemm` at `f7401513`), ruy (`google/ruy` at `2d950b3b`), cpuinfo and clog (`pytorch/cpuinfo` at `5916273f`) and simd_utils (`browsermt/simd_utils` at `d0793d86`), the commits the mobile app pins, each GitHub archive checked with SHA-256 and built by `crates/clipra-ml/build.rs` for the CPU (int8 products through intgemm, float products through ruy, no BLAS), linked statically; with the code Marian builds in (CLI11, cnpy, faiss, mio, phf, spdlog, yaml-cpp, zstr, pathie-cpp, zlib, half_float, sse_mathfun) | Offline caption translation (`clipra-ml`, ADR 0005) | MIT (Marian, intgemm); SentencePiece and ruy Apache-2.0; cpuinfo, clog, simd_utils and pathie-cpp BSD-2-Clause; CLI11 BSD-3-Clause; cnpy, faiss, mio, phf, spdlog, yaml-cpp and zstr MIT; zlib and sse_mathfun Zlib; half_float BSD-3-Clause |
| RNNoise v0.2 (xiph/rnnoise, the release tarball `rnnoise-0.2.tar.gz`, SHA-256 `90fce4b00b9ff24c08dbfe31b82ffd43bae383d85c5535676d28b0a2b11c0d37`, with its trained weights, and five headers from upstream commit `372f7b4b`), vendored unchanged from the mobile app in `crates/clipra-ml/native/rnnoise` (see its `SOURCE.md`), built by `crates/clipra-ml/build.rs` with CMake and linked statically | Lite voice cleanup (`clipra-ml`) | BSD-3-Clause |
| dav1d, SVT-AV1, libopus (linked by our FFmpeg) | Software AV1 decode, AV1 software encode, Opus | dav1d: BSD-2-Clause AND ISC; SVT-AV1: BSD-3-Clause-Clear with the Alliance for Open Media Patent License 1.0, AND MIT, ISC, BSD-2-Clause and public domain parts (Fedora's expression: `LicenseRef-BSD-3-Clause-Clear-WITH-AdditionRef-AOMPL-1.0 AND MIT AND ISC AND LicenseRef-Fedora-Public-Domain AND BSD-2-Clause`); libopus: BSD-3-Clause AND BSD-2-Clause |
| OpenH264 Video Codec provided by Cisco Systems, Inc.: Cisco's OpenH264 2.7.0 binary (`ciscobinary.openh264.org/libopenh264-2.7.0-linux64.8.so.bz2`, 628,667 bytes, SHA-256 `44ad0dd2c5af2bac84d26f89f2eb4e268708b8739323d15d33837f7221ce4980`, unpacked `1522f873a482923c5ec018a4415e1866898197528828c50f90fd300c94620df3`; Windows `openh264-2.7.0-win64.dll.bz2`, SHA-256 `7073fda55e904ac515f787d9728c4bcf9965ec7c91c9f84eae3f260ef9b9b37c`, unpacked `0ef5e7f3b38753b15c13afa0418d4d7805fa228e6adfd3e425bbf758cff1c288`). Never shipped or linked: the app downloads it from Cisco when the user asks (Settings, or Export when the GPU can't encode H.264) into the data folder's `codecs`, and our FFmpeg loads it at run time (patch 0002); otherwise the system's `libopenh264.so.8` (Fedora's `openh264` is Cisco's build). The user turns it on and off in Settings | H.264 software encoding where the GPU can't encode H.264 | BSD-2-Clause, under Cisco's AVC/H.264 patent portfolio license from MPEG LA on Cisco's conditions; its `BINARY_LICENSE.txt` is reproduced verbatim on the Open source licenses screen (`crates/clipra-ui/licenses/OpenH264-BINARY_LICENSE.txt`) |
| OpenH264's headers and pkg-config file, at build time only: Fedora's `openh264-devel` (`cargo xtask ffmpeg`, the release workflow) and noopenh264 2.6.0 (`distro-openh264/noopenh264`, the Flatpak, where its cleanup removes every file it installed) | Building FFmpeg's OpenH264 encoder, which links nothing of them | BSD-2-Clause; noopenh264 BSD-2-Clause AND LGPL-2.1-or-later |
| cpal | Audio output and input (`clipra-audio`) | Apache-2.0 |
| libDF (DeepFilterNet's signal processing), ported to Rust in `crates/clipra-audio/src/deep_filter.rs` from the mobile app's Kotlin port | AI voice cleanup around the DeepFilterNet 3 model (`clipra-audio`) | MIT or Apache-2.0 |
| Sonic, as in AndroidX Media3 1.11.0 (`Sonic.java`, based on Bill Cox's Sonic library), ported to Rust in `crates/clipra-audio/src/sonic.rs` with its license header | Speed changes with pitch kept, pitch and rate changes (`clipra-audio`) | Apache-2.0 |
| parley 0.13 (with fontique, parley_engine, parley_data, parley_emoji, parlance), harfrust, skrifa, read-fonts | Text shaping and layout with the bundled fonts (`clipra-text`) | MIT or Apache-2.0; harfrust and parley_emoji MIT |
| vello 0.12 (with vello_encoding, vello_shaders, peniko, kurbo, color, guillotiere, futures-intrusive) | Draws text, captions and their effects on the shared device (`clipra-text`) | MIT or Apache-2.0 |
| ICU4X segmenter, normalizer and properties (`icu_*` 2.3), through parley; `icu_normalizer` also directly | Line and word breaking (`clipra-text`); plain export file names, "Żółta łódź" to `zolta-lodz.mp4` (`clipra-engine`) | Unicode-3.0 |
| serde, serde_json | Project files (`clipra-model`) | MIT or Apache-2.0 |
| rtrb | The lock-free queue between the audio mixer and the sound device (`clipra-audio`) | MIT or Apache-2.0 |
| image (PNG and JPEG only) | Thumbnails, filmstrips, photos (`clipra-engine`) | MIT or Apache-2.0 |
| rfd (XDG portal backend) | Native file dialogs (`clipra-platform`) | MIT |
| open | Opening files and folders with the system's apps, and web pages and `mailto:` links where the OpenURI portal is missing (`clipra-platform`) | MIT |
| smithay-clipboard 0.7.3 (Smithay/smithay-clipboard), as Clipra's copy in `third_party/smithay-clipboard` that the workspace patches in for the crates.io one (ADR 0007): the published crate plus a module that hands drags from other apps to the app; with smithay-client-toolkit, wayland-client and calloop (already in the tree through Slint and winit) | Slint's Wayland clipboard; the files dragged onto the window on Wayland (`clipra-platform`, Linux) | MIT |
| raw-window-handle 0.6 (already in the tree through winit) | The window's Wayland surface, for the drags (`clipra-platform`) | MIT, Apache-2.0 or Zlib |
| winit 0.30 (already in the tree through Slint) | The window's activation token, so the browser or mail program a link opens comes to the front on Wayland (`clipra-platform`) | Apache-2.0 |
| zbus 5 (with zvariant, zbus_names and zbus_macros; already in the tree through Slint and AccessKit) | Over D-Bus: whether the connection is metered (the network monitor portal or NetworkManager), desktop notifications (`org.freedesktop.Notifications` or the notification portal), the files a drop shares through the file transfer portal in the Flatpak, and links opened through the OpenURI portal (`clipra-platform`, Linux) | MIT |
| jiff | Local calendar days and dates for "Edited yesterday" on Home, and the time in a saved `.srt` file's name (`clipra-ui`) | MIT or Unlicense |
| sys-locale | The system language, so the view models' words follow it as Slint's do, and so Import .srt and `import_captions` pick the legacy Windows code page (Windows-1250 or Windows-1252) of a file without a byte order mark or recognisable UTF-16 (`clipra-engine`) | MIT or Apache-2.0 |
| sha2 | Media fingerprints and model checksums (`clipra-media`) | MIT or Apache-2.0 |
| bindgen and pkg-config 0.3 (build time) | Generates the FFmpeg bindings; pkg-config finds FFmpeg on Linux (`clipra-media-sys`) | BSD-3-Clause; pkg-config MIT or Apache-2.0 |
| tf2onnx 1.17.0, TensorFlow (CPU) 2.21.0, onnx 1.23.2, LiteRT (`ai-edge-litert`) 2.4.1, onnxruntime 1.31.0 (Python), NumPy, Pillow and their dependencies, pinned with hashes in `xtask/models/requirements.txt` (developer tool, not shipped) | Convert the MediaPipe models to ONNX and check them (`cargo xtask models`) | Apache-2.0; Apache-2.0; Apache-2.0; Apache-2.0; MIT; BSD-3-Clause; MIT-CMU |
| tiny-skia, png (tests only) | Rebuild the mobile golden scenes, read and write golden images | BSD-3-Clause; MIT or Apache-2.0 |
| `i-slint-backend-testing` and `i-slint-core` 1.19.1 (tests only, pinned to the Slint release) | Slint's headless testing backend: the keyboard and screen reader tests of the UI find elements by accessible name and role, press keys and read the focused element as AccessKit does (`clipra-ui/tests/accessibility.rs`) | Slint Royalty-free Desktop, Mobile, and Web Applications License 2.0, as Slint (reviewed exception, ADR 0002) |

## Models

| Model | Use | License | How it gets to the user |
|---|---|---|---|
| OpenAI Whisper, ggml conversions (tiny, base, small, large-v3-turbo q5_0), `ggerganov/whisper.cpp` on Hugging Face, pinned | Auto captions, Edit by text | MIT | Downloaded at run time, SHA-256 checked |
| DeepFilterNet 3 (`Rikorose/DeepFilterNet` v0.5.6, ONNX) | AI voice cleanup | MIT or Apache-2.0 | Downloaded at run time, SHA-256 checked |
| MediaPipe selfie segmenter (`selfie_segmenter/float16/1`), BlazeFace short range (`blaze_face_short_range/float16/1`), BlazeFace full range (`face_detection_full_range_sparse.tflite`, MediaPipe's pinned generation) | Cutout, Follow face, Reframe | Apache-2.0 | Converted to ONNX by `cargo xtask models`, committed in `assets/models/` and built into the app, with their provenance (`assets/models/PROVENANCE.md`, ADR 0005) |
| Mozilla Firefox Translations models (en-pl, pl-en, en-de, de-en) | Offline caption translation | MPL-2.0 (model data) | Downloaded at run time from Mozilla, unmodified (ADR 0002) |

## Test media

| File | Source | License |
|---|---|---|
| `tests/media/speech-english-16k.wav` | 42 s of LibriVox "Grim: The Story of a Pike", chapter 1 (archive.org `storyofapike_1304_librivox`): the mobile golden clip `golden/speech/english.flac`, decoded to 16 kHz mono 16-bit PCM | Public domain (CC0) |
| `tests/media/tone-late.mp4`, `tone-32k.mp3`, `tone-ms.mkv` | The test sounds of the mixer and of all that read a sound as it does (#290, #303): FFmpeg's `aevalsrc` tone of 440 Hz, 1 s of AAC that starts 0.3 s after the picture of `small-h264.mp4`, 2 s of MP3 at 32 kbit/s and 1 s of AAC in Matroska, whose times are whole milliseconds, encoded with FFmpeg's `aac` and libmp3lame (the system's `ffmpeg` program on the developer's machine, never part of Clipra) | Generated, no rights held |
| `tests/media/bursts-16k.mp3`, `bursts-cover.mp3`, `bursts-from-5s.ogg`, `bursts.wma`, `tone-from-1s.mts` | The test sounds for files whose own times don't start with their sound (#305): 2 s of FFmpeg's `aevalsrc`, 30 ms of 1 kHz at every half second, as MP3 at 16 kHz, as MP3 at 44.1 kHz with a `testsrc2` picture as cover art, as Opus with times from 5 s on and as WMA, and 0.3 s of a 440 Hz tone as AAC beside the picture of `small-h264.mp4` in a transport stream, encoded with libmp3lame, libopus and FFmpeg's `wmav2` and `aac` (the system's `ffmpeg` program on the developer's machine, never part of Clipra) | Generated, no rights held |
| `tests/media/frame-numbers.mts`, `frame-numbers-wrap.mts`, `late-100s.mkv`, `bursts-from-100s.wma`, `small-mpeg2.vob` | The test files for clips whose own times don't start at 0 (#306): the picture of `tests/golden/frame-numbers.mp4` in transport streams, from 1.4 s on and across the end of their clock, each with 30 ms of 1 kHz at every half second from FFmpeg's `aevalsrc` as AAC, the same picture in Matroska from 100 s on, the sound of `bursts.wma` from 100 s on, and the picture of `small-h264.mp4` as MPEG-2 in a program stream, made with the system's `ffmpeg` program on the developer's machine, never part of Clipra (the commands are in `crates/clipra-media/tests/start_time.rs`) | The project's own test material |
| `tests/golden/voice/speech.flac`, `wind.flac`, `traffic.flac` | The mobile voice cleanup test set (`core/engine/src/androidTest/assets/golden/voice/`): 10 s of the same reading at 48 kHz mono, alone and with synthetic wind and traffic noise at 0 dB SNR | Public domain (CC0); the noise is synthetic |
| `tests/golden/loudness/tone.m4a`, `speechy.m4a` | The mobile loudness test sounds (`core/engine/src/androidTest/assets/golden/` at `ac5c58b`): a quiet 3 s tone and 12 s of sound with loud peaks, made for the mobile tests | The project's own test material |
| `tests/golden/frame-numbers.mp4` | The mobile reversed frames test video (`core/engine/src/androidTest/assets/golden/` at `ac5c58b`): each frame's number in eight bars, 160x96, 60 fps, 3 s, made with FFmpeg's `lavfi` filters and libx264 (the command is in `crates/clipra-engine/tests/reversed.rs`) | The project's own test material |
| `tests/golden/hdr/pq.mp4`, `hlg.mp4`, `pq.png`, `hlg.png` | The HDR tone mapping test card (#16): 160x96 10-bit BT.2020 HEVC tagged PQ or HLG, encoded losslessly with libx265 (the system's `ffmpeg` program on the developer's machine, never part of Clipra), and the SDR pictures expected from it, all made by `scripts/goldens/hdr_tone_map.py` | The project's own test material |
| `tests/media/photo.jpg`, `.webp`, `.bmp`, `.tif`, `.gif`, `.avif`, `.heic`, `photo-rot.heic`, `photo-grid.heic`, `photo-grid-rot.heic`, `photo-alpha.webp`, `photo-grid-reference.png`, `photo-exif6.jpg`, `photo-exif5.jpg`, `photo-exif6.tif` | The photo import and drawing tests (#84, #110): FFmpeg's `testsrc2` pattern in every type the import dialog offers under Photos, with HEIC single pictures and 2x2 tile grids (one of each turned by `irot`) and `photo.jpg` marked with EXIF orientation 6 or 5 (and as TIFF with 6), encoded with libx265, libaom and libwebp (the system's `ffmpeg` program on the developer's machine, never part of Clipra) and written as HEIF by `scripts/goldens/photos.py` | Generated, no rights held |
| MediaPipe's test portrait (`storage.googleapis.com/mediapipe-assets/portrait.jpg`, SHA-256 `a6f11efaa834706db23f275b6115058fa87fc7f14362681e6abe14e82749de3e`) | The vision and cutout tests and the model conversion check; downloaded into the dev cache, not committed (as mobile does) | Public domain |
| The bench media (`bench-media` in the dev cache): FFmpeg's `testsrc2` pattern with noise and a sine tone, encoded by `clipra-bench media` with the system's `ffmpeg` program (libx264, libx265: GPL tools on the developer's machine, never part of Clipra) | The performance budgets (`cargo xtask budgets`, `docs/benchmarks.md`); made on the developer's machine, copied to the minimum machine, not committed | Generated, no rights held |

## Fonts

The variable TTFs from the google/fonts repository, copied from the mobile app, in `assets/fonts` with their licenses in `assets/licenses`:

| File | Source (google/fonts) | SHA-256 | License |
|---|---|---|---|
| `geist.ttf` | `ofl/geist/Geist[wght].ttf` at 718e1db | `73894e0448cae90a92b6c2f8732b7bb9acb7b94c418bff559dad4a18e1de9659` | OFL-1.1 |
| `geist_mono.ttf` | `ofl/geistmono/GeistMono[wght].ttf` at 9e25e2b | `d00e590b8eb3a59acc329b2d044fd143ae935090b7da33199ebee27cc7de8196` | OFL-1.1 |
| `bricolage_grotesque.ttf` | `ofl/bricolagegrotesque/BricolageGrotesque[opsz,wdth,wght].ttf` at 6ce172f | `413e7357809ddd12fd80a96a8a396de0e401638d4acd3cb3e37532f0472ac682` | OFL-1.1 |

## License texts in the app

The Open source licenses screen shows these texts, kept in `crates/clipra-ui/licenses` (the components that are not Rust crates) and `assets/licenses` (the fonts); the crates' texts come from their own license files:

| File | Source |
|---|---|
| `LGPL-2.1-FFmpeg.txt` | FFmpeg's `COPYING.LGPLv2.1` |
| `Apache-2.0.txt`, `MIT-whisper.cpp.txt`, `MIT-DeepFilterNet.txt`, `BSD-3-Clause-RNNoise.txt`, `Marian.txt`, `MPL-2.0.txt` | The mobile app's licenses screen (`feature/settings/src/main/assets/licenses` at `ac5c58b`); `MPL-2.0.txt` is also Eigen's |
| `ONNXRuntime.txt`, `Dawn.txt` | ONNX Runtime's `LICENSE` and the license files of what is built into its library, as `cargo xtask onnxruntime` installs them in `licenses/` (Eigen has its own row, with `MPL-2.0.txt`) |
| `MIT-Whisper.txt` | The license of OpenAI's Whisper models (`openai/whisper`, MIT, Copyright (c) 2022 OpenAI) |
| `xtask/licenses/MIT.txt`, `xtask/licenses/Apache-2.0.txt` | The standard texts, for the few crates that publish no license file |
| `xtask/licenses/BSL-1.0.txt` | The Boost Software License 1.0 (Fedora's `LICENSE_1_0.txt` of Boost), for Boost.Mp11, whose repository has no license file |

## Icons and logo

The icons are drawn from the design's own SVGs (`design/static/`), so they carry no third-party license. The Clipra logo is in `design/logo/`. The IDCT logo in About (`crates/clipra-ui/ui/icons/idct-logo.svg`, drawn white) is IDCT's own.

## Release packages

What each package carries besides Clipra itself (`cargo xtask package`, `packaging/flatpak`):

| Package | FFmpeg | ONNX Runtime | dav1d, SVT-AV1, libopus | OpenH264 |
|---|---|---|---|---|
| `.tar.gz` and `.deb` | Ours, in `lib/` | Ours, `lib/libonnxruntime.so.1` | Fedora's builds, in `lib/` (their sonames differ between distributions) | Not needed: Cisco's binary, downloaded in the app on request, or the system's `libopenh264.so.8` |
| `.rpm` | Ours, in `/usr/lib/clipra/lib` | Ours, `/usr/lib/clipra/lib/libonnxruntime.so.1` | Fedora's packages | The same; the package suggests Fedora's `openh264` (Cisco's build) |
| Flatpak | Ours, a manifest module | Ours, a manifest module (`/app/lib/libonnxruntime.so.1`) | The freedesktop runtime's | Cisco's binary, downloaded in the app on request (noopenh264 only builds FFmpeg) |

OpenH264 is never shipped or linked: Cisco's patent license covers only the binaries Cisco distributes, downloaded separately to the user's device, and the user must be able to turn them on and off. Our FFmpeg loads it at run time (`packaging/ffmpeg/patches/0002`), and no package depends on it. Every package carries the license texts (`THIRD-PARTY-LICENSES.txt`, generated from the dependency tree), ONNX Runtime's license folder with `SOURCE.md` (the Flatpak in `/app/share/licenses/tech.idct.Clipra/onnxruntime`), the FFmpeg configure line and patches, and the FFmpeg source offer; the release page carries the FFmpeg source (`clipra-<version>-ffmpeg-source.tar`) and the SPDX SBOM.

Build tools whose output is redistributed: rpmbuild and dpkg-deb (GPL tools; they only archive our files), flatpak-builder (LGPL-2.1-or-later). The developer tasks in `xtask` use `anyhow`, `serde_json` and `sha2` (MIT or Apache-2.0) and are not shipped; neither is `clipra-bench` (the budgets' runs), which uses only crates listed above. `cargo xtask flatpak-sources` writes the format of flatpak-cargo-generator (`flatpak/flatpak-builder-tools`, MIT) without using it.

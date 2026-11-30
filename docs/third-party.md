# Third-party components

Every component Clipra Desktop builds on, with its license. The policy is ADR 0002; `cargo deny check licenses` enforces it for Rust crates, and this list covers what cargo cannot see (C and C++ libraries, models, fonts). Keep it in sync with the build: add a row when a dependency is added.

## Libraries

| Component | Use | License |
|---|---|---|
| Rust crates (resolved in `Cargo.lock`) | Everything in `crates/` | The ADR 0002 allowlist, checked by cargo-deny; the full list is generated into the Open source licenses screen |
| FFmpeg 9.1 (libavformat, libavcodec, libavutil, libswresample, libswscale), built by `cargo xtask ffmpeg` from the release tarball with `packaging/ffmpeg/patches`, without GPL, version 3 or nonfree parts, linked dynamically and shipped in every package | Demux, decode, encode, mux, hardware video through Vulkan Video and VA-API (`clipra-media`) | LGPL-2.1-or-later (reviewed exception, ADR 0002) |
| Slint (`slint` and its `i-slint-*` crates) | The UI (`clipra-ui`) | Slint Royalty-free Desktop, Mobile, and Web Applications License 2.0 (reviewed exception, ADR 0002) |
| wgpu, wgpu-hal, naga | GPU rendering and compute on Vulkan (`clipra-gpu`) | MIT or Apache-2.0 |
| ash | Vulkan bindings (`clipra-gpu`) | MIT or Apache-2.0 |
| whisper.cpp (ggml-org/whisper.cpp), built with the Vulkan backend | Speech to text (`clipra-ml`) | MIT |
| ONNX Runtime, through `ort` | DeepFilterNet 3 and the MediaPipe models (`clipra-ml`) | MIT |
| Marian NMT, browsermt fork, and the libraries it builds in (as listed in the mobile `docs/third-party.md`) | Offline caption translation (`clipra-ml`) | MIT and the licenses listed there |
| RNNoise v0.2 | Lite voice cleanup (`clipra-audio`) | BSD-3-Clause |
| dav1d, SVT-AV1, OpenH264, libopus (linked by our FFmpeg) | Software AV1 decode, AV1 and H.264 software encode, Opus | dav1d: BSD-2-Clause AND ISC; SVT-AV1: BSD-3-Clause-Clear with the Alliance for Open Media Patent License 1.0, AND MIT, ISC, BSD-2-Clause and public domain parts (Fedora's expression: `LicenseRef-BSD-3-Clause-Clear-WITH-AdditionRef-AOMPL-1.0 AND MIT AND ISC AND LicenseRef-Fedora-Public-Domain AND BSD-2-Clause`); OpenH264: BSD-2-Clause; libopus: BSD-3-Clause AND BSD-2-Clause |
| noopenh264 2.6.0 (`distro-openh264/noopenh264`), Flatpak only | Stands in for OpenH264 so that FFmpeg links; it fails cleanly when asked to encode | BSD-2-Clause AND LGPL-2.1-or-later |
| cpal | Audio output and input (`clipra-audio`) | Apache-2.0 |
| libDF (DeepFilterNet's signal processing), ported to Rust in `crates/clipra-audio/src/deep_filter.rs` from the mobile app's Kotlin port | AI voice cleanup around the DeepFilterNet 3 model (`clipra-audio`) | MIT or Apache-2.0 |
| Sonic, as in AndroidX Media3 1.11.0 (`Sonic.java`, based on Bill Cox's Sonic library), ported to Rust in `crates/clipra-audio/src/sonic.rs` with its license header | Speed changes with pitch kept, pitch and rate changes (`clipra-audio`) | Apache-2.0 |
| parley, vello, skrifa | Text layout and GPU rendering (`clipra-text`) | MIT or Apache-2.0 |
| serde, serde_json | Project files (`clipra-model`) | MIT or Apache-2.0 |
| rtrb | The lock-free queue between the audio mixer and the sound device (`clipra-audio`) | MIT or Apache-2.0 |
| image (PNG and JPEG only) | Thumbnails, filmstrips, photos (`clipra-engine`) | MIT or Apache-2.0 |
| rfd (XDG portal backend) | Native file dialogs (`clipra-platform`) | MIT |
| open | Opening files and folders with the system's apps (`clipra-platform`) | MIT |
| sha2 | Media fingerprints and model checksums (`clipra-media`) | MIT or Apache-2.0 |
| bindgen (build time) | Generates the FFmpeg bindings (`clipra-media-sys`) | BSD-3-Clause |
| tiny-skia, png (tests only) | Rebuild the mobile golden scenes, read and write golden images | BSD-3-Clause; MIT or Apache-2.0 |

## Models

| Model | Use | License | How it gets to the user |
|---|---|---|---|
| OpenAI Whisper, ggml conversions (tiny, base, small, large-v3-turbo q5_0), `ggerganov/whisper.cpp` on Hugging Face, pinned | Auto captions, Edit by text | MIT | Downloaded at run time, SHA-256 checked |
| DeepFilterNet 3 (`Rikorose/DeepFilterNet` v0.5.6, ONNX) | AI voice cleanup | MIT or Apache-2.0 | Downloaded at run time, SHA-256 checked |
| MediaPipe selfie segmenter, BlazeFace short range, BlazeFace full range | Cutout, Follow face, Reframe | Apache-2.0 | Converted to ONNX by `xtask models` and bundled, with provenance (ADR 0005) |
| Mozilla Firefox Translations models (en-pl, en-de) | Offline caption translation | MPL-2.0 (model data) | Downloaded at run time from Mozilla, unmodified (ADR 0002) |

## Fonts

The variable TTFs from the google/fonts repository, copied from the mobile app, in `assets/fonts` with their licenses in `assets/licenses`:

| File | Source (google/fonts) | SHA-256 | License |
|---|---|---|---|
| `geist.ttf` | `ofl/geist/Geist[wght].ttf` at 718e1db | `73894e0448cae90a92b6c2f8732b7bb9acb7b94c418bff559dad4a18e1de9659` | OFL-1.1 |
| `geist_mono.ttf` | `ofl/geistmono/GeistMono[wght].ttf` at 9e25e2b | `d00e590b8eb3a59acc329b2d044fd143ae935090b7da33199ebee27cc7de8196` | OFL-1.1 |
| `bricolage_grotesque.ttf` | `ofl/bricolagegrotesque/BricolageGrotesque[opsz,wdth,wght].ttf` at 6ce172f | `413e7357809ddd12fd80a96a8a396de0e401638d4acd3cb3e37532f0472ac682` | OFL-1.1 |

## Icons and logo

The icons are drawn from the design's own SVGs (`design/static/`), so they carry no third-party license. The Clipra logo is in `design/logo/`.

## Release packages

What each package carries besides Clipra itself (`cargo xtask package`, `packaging/flatpak`):

| Package | FFmpeg | dav1d, SVT-AV1, libopus | OpenH264 |
|---|---|---|---|
| `.tar.gz` and `.deb` | Ours, in `lib/` | Fedora's builds, in `lib/` (their sonames differ between distributions) | The system's (`libopenh264.so.8`) |
| `.rpm` | Ours, in `/usr/lib/clipra/lib` | Fedora's packages | Fedora's `openh264` or `noopenh264` |
| Flatpak | Ours, a manifest module | The freedesktop runtime's | noopenh264 (a stub): H.264 export uses the GPU |

OpenH264 is never shipped: Cisco's patent license covers only the binaries Cisco distributes. Every package carries the license texts (`THIRD-PARTY-LICENSES.txt`, generated from the dependency tree), the FFmpeg configure line and patches, and the FFmpeg source offer; the release page carries the FFmpeg source (`clipra-<version>-ffmpeg-source.tar`) and the SPDX SBOM.

Build tools whose output is redistributed: rpmbuild and dpkg-deb (GPL tools; they only archive our files), flatpak-builder (LGPL-2.1-or-later). The developer tasks in `xtask` use `anyhow`, `serde_json` and `sha2` (MIT or Apache-2.0) and are not shipped. `cargo xtask flatpak-sources` writes the format of flatpak-cargo-generator (`flatpak/flatpak-builder-tools`, MIT) without using it.

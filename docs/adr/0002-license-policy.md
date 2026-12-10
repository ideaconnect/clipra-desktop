# 0002 - License policy: permissive allowlist, reviewed exceptions

Status: accepted, 2026-11-30. Extends mobile ADR 0006 for the Rust ecosystem.

## Context

Clipra Desktop is Apache-2.0, like the mobile app. Mobile ADR 0006 allows only permissive dependencies (Apache-2.0, MIT, BSD, ISC, Zlib, OFL for fonts), bans GPL and AGPL, and allows LGPL only as a separately loaded library after review.

A desktop video editor has to open whatever users bring (HEVC in MOV from phones, MKV, AC-3 and AAC audio, ProRes from cameras). In practice that means FFmpeg, which is LGPL-2.1-or-later when built without `--enable-gpl`. There is no permissive AAC encoder, no permissive software HEVC decoder and no mature pure-Rust MKV muxer (`docs/research/desktop-stack-research.md`, section 3.6).

Rust crates also carry a few permissive licenses that the mobile list does not name.

## Decision

1. **Allowed licenses** (checked by `cargo-deny`, `deny.toml`): Apache-2.0, Apache-2.0 WITH LLVM-exception, MIT, MIT-0, BSD-2-Clause, BSD-3-Clause, ISC, Zlib, OFL-1.1 (fonts), Unicode-3.0, BSL-1.0, CC0-1.0, 0BSD, CDLA-Permissive-2.0. A crate offered under several licenses is used under one of these.
2. **Banned:** GPL, AGPL, LGPL for anything linked statically, SSPL, any "non-commercial" or source-available license, and every license not on the list unless it is an exception below.
3. **Reviewed exceptions:**
   - **FFmpeg** (LGPL-2.1-or-later). Built by us from the official release (`xtask ffmpeg`), configured **without** `--enable-gpl`, `--enable-version3` or `--enable-nonfree`, so no x264, x265 or fdk-aac. Linked **dynamically** as shared libraries shipped next to the app. The exact source and configure line of every shipped build are published with the release. The app's About screen names FFmpeg and its license and offers the source.
   - **Slint** (`slint` and its own crates) under the **Slint Royalty-free Desktop, Mobile, and Web Applications License 2.0**. Conditions we accept: the About screen shows Slint's attribution (the `AboutSlint` element); Clipra is never shipped on embedded devices; Clipra never ships a product that exposes Slint's APIs (no plugin SDK built on Slint).
   - **MPL-2.0 model data** (the Firefox Translations models), as in mobile ADR 0007: downloaded at run time from Mozilla's storage, unmodified, never bundled.
   - **Eigen** (MPL-2.0) inside **ONNX Runtime** (ADR 0005). Proposed with the ONNX Runtime build (roadmap M7-noise, M9-onnx-models) and confirmed by the owner on 2026-11-30. ONNX Runtime cannot be built without it: its CPU kernels and thread pool are Eigen templates. Conditions: Eigen comes unmodified from the archive ONNX Runtime pins (`cmake/deps.txt`), compiled with `EIGEN_MPL2_ONLY` (no LGPL parts), and only into the ONNX Runtime shared library that ships next to the app (`cargo xtask onnxruntime`), never into Clipra's own code. MPL-2.0 is a file-level license: the Open source licenses screen and the release notes name Eigen, its license and where its exact source is. The mobile app ships the same ONNX Runtime and recorded it as MIT only.
   - **SVT-AV1**, the software AV1 encoder our FFmpeg links: BSD-3-Clause-Clear with the Alliance for Open Media Patent License 1.0, and MIT, ISC, BSD-2-Clause and public domain parts (Fedora's expression: `LicenseRef-BSD-3-Clause-Clear-WITH-AdditionRef-AOMPL-1.0 AND MIT AND ISC AND LicenseRef-Fedora-Public-Domain AND BSD-2-Clause`). Confirmed by the owner on 2026-11-30. BSD-3-Clause-Clear is BSD-3-Clause that says the copyright license grants no patent rights; the AOM patent license grants them, and ends only for a licensee who sues someone claiming an AV1 implementation infringes its patents, which Clipra does not do. Conditions: linked dynamically and unmodified (the `.tar.gz` and `.deb` carry Fedora's build, the `.rpm` and the Flatpak use the system's); every package carries its `LICENSE.md` and `PATENTS.md` (`THIRD-PARTY-LICENSES.txt`); its name and its contributors' are not used to promote Clipra. Without it, AV1 export needs a GPU that encodes AV1.
4. Not crates, and outside this policy: the GPU drivers, the Vulkan loader and the operating system's libraries, which are never shipped by us.
5. Every dependency, its license and its version are listed in `docs/third-party.md` and on the app's Open source licenses screen, which is generated from the dependency tree at build time.
6. Build tools follow the same policy where we redistribute their output; installer tools whose binaries carry fees (for example WiX 6+) are not used.

## Consequences

- `cargo deny check licenses` runs on every pull request and fails the build for anything outside the list.
- The GPL H.264 and HEVC software encoders (x264, x265) are not used: HEVC export needs a hardware encoder, and AV1 falls back to SVT-AV1 (BSD-3-Clause-Clear with the AOM patent license) through FFmpeg. H.264 falls back to Cisco's OpenH264 binary (BSD-2-Clause, covered by Cisco's AVC/H.264 patent license only as Cisco distributes it), which Clipra never ships or links: the app downloads it from Cisco only when the user asks (pinned, SHA-256 checked), the user turns it on and off in Settings, and our FFmpeg loads it at run time (`packaging/ffmpeg/patches/0002`). The app shows "OpenH264 Video Codec provided by Cisco Systems, Inc." where the user controls it and Cisco's `BINARY_LICENSE.txt` in full on the Open source licenses screen. Without the download, a system OpenH264 (Fedora's Cisco-built `openh264`) is used when the user allows it.
- Crates under WTFPL or the Unlicense (`ffmpeg-next`, `whisper-rs`) are not used; we write our own thin bindings.
- Symphonia (MPL-2.0) is not used: FFmpeg decodes audio.

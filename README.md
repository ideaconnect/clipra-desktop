# Clipra Desktop

A desktop video editor for Linux. No account, no upload, no watermark: every AI feature (Whisper captions, edit by text, voice cleanup, cutout, face tracking, auto-reframe) runs on your machine, on the GPU where that is faster.

Clipra Desktop is the desktop version of [Clipra for Android](https://github.com/ideaconnect/clipra): the same features, the same project files, the tablet layout in a resizable window, with mouse and keyboard.

<p>
<img src="crates/clipra-ui/tests/snapshots/editor.png" width="816" alt="Clipra Desktop's editor">
</p>

## Features (v1)

- Projects in 9:16, 16:9, 1:1, 4:5, 4:3, 21:9 and split-screen layouts, HD to 4K, 24 to 60 fps
- A layered timeline where anything can go on any layer, with 16 blend modes, keyframes and speed ramps
- 24 filters, 24 transitions, rectangle and oval masks with face following, colour grading with LUTs
- Text cards and titles with 12 effects and animations
- Per-clip loudness normalization, noise reduction, AI voice cleanup, ducking and beat markers
- Offline Whisper captions with styles, `.srt` and offline translation; edit the video by deleting words and pauses
- Person cutout, chroma key, auto-reframe and stabilization
- Hardware-accelerated decode, effects and export (Vulkan Video): H.264, HEVC or AV1
- AI agents can edit with it: `clipra --mcp` is an MCP server with a tool for each editing feature, Follow face and Auto-reframe included, acting in the open window or headless ([docs/agents/control.md](docs/agents/control.md), which lists the few without one yet)
- Free. No ads, nothing to buy

## Status

In development. The plan is in [docs/plan/ROADMAP.md](docs/plan/ROADMAP.md).

## Requirements

Linux on x86_64 with Wayland, a GPU with Vulkan 1.3. Supported: AMD Radeon RX 6000 or newer and Ryzen 6000 or newer APUs, Mesa 25.2 or newer. NVIDIA (GTX 16 or newer) and Intel Arc are expected to work but are not tested yet. Windows support comes after v1.

## Build

On Fedora (RPM Fusion enabled), with Rust from rustup (`sudo dnf install rustup`, then `rustup-init`; `rust-toolchain.toml` picks the version, which cargo installs on its first run):

```sh
sudo dnf install ffmpeg-devel clang-devel cmake gcc-c++ vulkan-headers vulkan-loader-devel \
  libva-devel wayland-devel libxkbcommon-devel fontconfig-devel alsa-lib-devel glslc
cargo run -p clipra
```

`CLIPRA_WHISPER_VULKAN=0 cargo run -p clipra` builds whisper.cpp for the CPU only, which needs no `glslc`: Auto captions and Edit by text then run on the CPU. `CLIPRA_NO_WHISPER=1` builds without whisper.cpp at all: such a build has no Auto captions or Edit by text.

`cargo test --workspace` runs the tests. `make` lists the everyday tasks: `make build`, `make run`, `make test`, `make check` (lint, the Open source licenses list, tests and `cargo deny`, as CI runs them for a pull request) and `make clean`. [CLAUDE.md](CLAUDE.md) has the details. `cargo xtask mcp` serves all of these tasks to an AI agent over MCP, registered as `clipra-dev` ([docs/agents/mcp.md](docs/agents/mcp.md)).

## Documentation

- [Product spec](docs/product/spec.md)
- [Architecture](docs/architecture.md) and [decisions](docs/adr/README.md)
- [Design](design/README.md)
- [Glossary](GLOSSARY.md)
- [Roadmap](docs/plan/ROADMAP.md)
- [Third-party components](docs/third-party.md)

## License

Apache License 2.0. See [LICENSE](LICENSE). FFmpeg is used as a separately loaded library under the LGPL; Slint is used under its royalty-free license. Third-party components are listed in [docs/third-party.md](docs/third-party.md).

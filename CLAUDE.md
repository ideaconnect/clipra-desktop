# clipra-desktop

Guidance for Claude (and any contributor) working in this repository.

## What Clipra Desktop is

The desktop version of Clipra, the Android video editor in `ideaconnect/clipra`, competing with CapCut and Filmora. Promise: **no account, no upload, no watermark**; every AI feature runs on the machine, on the GPU where that is faster. Free, with no ads and nothing to buy. v1 is released for Linux (Wayland); the code stays portable to Windows and to NVIDIA GPUs.

On day one it does everything the mobile app does at commit `ac5c58b` (2026-11-30). After that each app evolves at its own pace.

## Repository map

| Path | Contents |
|---|---|
| `docs/product/spec.md` | What every feature does, with the design's numbers and the desktop differences |
| `docs/architecture.md` | Crates, threads, engine, audio, text, AI, platform, testing |
| `docs/adr/` | Decisions: stack, license policy, project format, media engine, AI runtimes, support tiers and packaging, Wayland drops through the clipboard |
| `docs/research/` | The research behind the ADRs (mobile inventory, desktop stack) |
| `docs/plan/ROADMAP.md` | Milestones M0 to M11 and their tasks, with status |
| `scripts/plan/` | `plan.py` (the plan; regenerates `issues.json` and `docs/plan/ROADMAP.md`), `status.json` (task status), `publish.py` (creates the issues and the project from `issues.json`) |
| `design/` | The visual spec copied from mobile: tablet boards, states, static HTML, canvas sources, tokens, icons, fonts, logo |
| `GLOSSARY.md` | The domain words. Use them in code, docs and UI |
| `crates/` | The Cargo workspace (see `docs/architecture.md`, section 2) |
| `xtask/` | Developer tasks (`cargo xtask <task>`); `cargo xtask mcp` serves them and the Makefile's to AI agents over MCP (`clipra-dev` in `.mcp.json`, `docs/agents/mcp.md`) |
| `Makefile` | Shortcuts for the everyday tasks: build, run, test, lint, clean (`make` lists them) |
| `packaging/` | The Linux packaging: FFmpeg patches, the desktop file, metainfo and icons, the Flathub manifest |
| `docs/release/publishing.md` | How to cut a release (`cargo xtask ffmpeg`, `cargo xtask package`, the release workflow) and submit to Flathub |
| `docs/benchmarks.md` | The performance budgets measured on both machines (`cargo xtask budgets`), what misses and why |
| `docs/third-party.md` | Every dependency and its license |

## Product rules that must not break

- **On-device only.** Media, transcripts and edits never leave the machine. No telemetry, no crash upload. The network is used only for model downloads (official sources, pinned, SHA-256 checked, never mirrored; ask first on a metered connection), for downloading the OpenH264 codec from Cisco, only when the user asks (pinned, SHA-256 checked, never shipped or mirrored), and for the "Check for updates" button, which runs only when clicked.
- **Generic layers.** L1 is the bottom layer. Any content can go on any layer; higher layers cover lower ones; every layer plays sound. Layers have only hide, mute and lock. Everything else is per clip.
- **The mobile project format** (ADR 0003): read every mobile project; desktop-only fields are optional and never change `version`.
- **Export from originals.** Proxies only where the GPU cannot decode in real time (Auto, Always, Off).
- **License policy** (ADR 0002): only the allowlisted licenses, and the exceptions ADR 0002 reviewed, on its conditions: FFmpeg (LGPL, dynamic, no GPL parts), Slint (royalty-free license, attribution in About), downloaded MPL model data, Eigen (MPL-2.0, only inside the ONNX Runtime library we ship, built with `EIGEN_MPL2_ONLY`) and SVT-AV1 (BSD-3-Clause-Clear with the AOM patent license, linked dynamically by our FFmpeg). `cargo deny check` must pass. Add every dependency to `docs/third-party.md`.

## Coding rules

- **Portable to Windows.** OS-specific code lives only in `clipra-platform`, behind portable functions: no other crate uses OS APIs (`std::os`, system calls, Unix sockets, portals, D-Bus). Elsewhere a check of the target OS (`cfg!`, `#[cfg]`, a build script's `CARGO_CFG_TARGET_OS`) may only pick a value per platform (a shared library's file name, the libraries a build script links, which pinned download applies, the developer cache's folder in a test) or limit a test to the platforms it runs on. The rule covers `crates/` and their tests, not the developer tools, which are never shipped: `xtask/`, `crates/clipra-bench` (it measures Linux machines) and the crates' `examples/`; they still build on Windows. Everything else uses `std`, `directories`-style helpers and portable crates. No hardcoded `/` paths, no Linux-only syscalls outside `clipra-platform`. CI builds the workspace on Windows.
- **Portable to NVIDIA and Intel.** Query GPU capabilities at run time (`GpuCaps`); never branch on a vendor or driver name to choose behaviour. Prefer core Vulkan and KHR extensions.
- **Crate boundaries.** `clipra-model` is pure (no I/O, threads or GPU). Only `clipra-ui` uses Slint. `clipra-engine` never depends on the UI.
- **Hardware acceleration first.** Decode, compositing and encode on the GPU; software fallbacks exist but are never the default when hardware works. AI runs on the GPU unless a benchmark shows the CPU is faster (ADR 0005).
- Times on the timeline are microseconds (`i64`).
- Port mobile logic faithfully: port the Kotlin tests with the code and keep the numbers and names.
- `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo xtask licenses --check`, `cargo test --workspace` and `cargo deny check` pass before a pull request (`make check` runs them in CI's order). After a `Cargo.lock` change, `cargo xtask licenses` and `cargo xtask flatpak-sources` rewrite the two files that follow it (`crates/clipra-ui/src/licenses/crates.rs`, `packaging/flatpak/cargo-sources.json`).
- User-visible strings go through `@tr()` (Slint) with English and Polish translations. Sentence case. Feature names as in `GLOSSARY.md`.
- In code comments, docs, commit messages and UI copy, use a regular hyphen (-), never an em dash.
- Commit messages: imperative mood, reference the issue or roadmap task (`M2-compositor`).

## Build

- Rust stable from `rust-toolchain.toml` (rustup).
- System packages for development on Fedora: `ffmpeg-devel` (RPM Fusion), `clang-devel`, `cmake`, `gcc-c++`, `vulkan-headers`, `vulkan-loader-devel`, `libva-devel`, `wayland-devel`, `libxkbcommon-devel`, `fontconfig-devel`, `alsa-lib-devel`, `glslc`. On Ubuntu the matching `-dev` packages.
- `cargo build` builds the app against the system FFmpeg; `cargo run -p clipra` starts it. `make` lists the same everyday tasks as shortcuts (`build`, `run`, `test`, `lint`, `check`, `clean`).
- Such a build is a development build: About shows "(development build)" and Check for updates never compares it with the latest release. Only `cargo xtask package` and the Flatpak make releases, by setting `CLIPRA_VERSION` to the workspace version.
- `~/.cache/clipra-dev` below is the developer cache, shared by every checkout: the pinned tarballs, Marian's built libraries, the models, ONNX Runtime. `CLIPRA_DEV_CACHE=<folder>` moves it; the build script, `clipra-ml`'s ONNX Runtime lookup, the tests and `xtask` all read that variable.
- `clipra-ml` builds whisper.cpp with CMake from pinned tarballs, downloaded once into `~/.cache/clipra-dev` (see `crates/clipra-ml/build.rs`); `CLIPRA_WHISPER_VULKAN=0` builds its CPU backend only, which needs no `glslc` (Auto captions and Edit by text run on the CPU), and `CLIPRA_NO_WHISPER=1` builds without it. The transcription test uses the Whisper models in `~/.cache/clipra-dev/models` and skips without them (`CLIPRA_FETCH_MODELS=1` downloads Tiny).
- `clipra-ml` also builds Marian (browsermt, for offline caption translation on the CPU) with CMake from pinned GitHub archives in `~/.cache/clipra-dev/marian`; `CLIPRA_NO_MARIAN=1` builds without it. Its finished libraries (79 MB) are kept in `~/.cache/clipra-dev/marian-built`, one folder for each set of sources, flags and compilers, and later builds take them from there instead of compiling Marian again. That folder can be deleted at any time; `make clean` leaves it. The translation test uses `translate-en-pl` in `~/.cache/clipra-dev/models` and skips without it (`CLIPRA_FETCH_MODELS=1` downloads it).
- `clipra-ml` also builds RNNoise (the lite engine of AI voice cleanup) from the sources vendored in `crates/clipra-ml/native/rnnoise`; `CLIPRA_NO_RNNOISE=1` builds without it.
- `clipra-ml` loads ONNX Runtime 1.31 at run time (ADR 0005): `cargo xtask onnxruntime` builds it once from source with the WebGPU provider (about half an hour; needs `git`, `patch` and Python 3 besides the packages above) into `~/.cache/clipra-dev/onnxruntime`. Without it the ONNX tests skip; `CLIPRA_NO_ONNX=1` turns it off. The DeepFilterNet and vision tests download their model and test portrait with `CLIPRA_FETCH_MODELS=1`. `cargo xtask models` converts the MediaPipe models in `assets/models/` (needs `uv`).
- Offline builds hand the sources over instead of downloading them: `CLIPRA_WHISPER_SOURCE`, `CLIPRA_SPIRV_HEADERS_SOURCE` and `CLIPRA_MARIAN_SOURCE` (unpacked trees) or `CLIPRA_WHISPER_TARBALL` and `CLIPRA_SPIRV_HEADERS_TARBALL` (the release tarballs), in the header of `crates/clipra-ml/build.rs`; `CLIPRA_ONNXRUNTIME_SOURCE` and `CLIPRA_ONNXRUNTIME_TARBALL` for `cargo xtask onnxruntime`, in the header of `xtask/src/onnxruntime.rs`.
- `cargo test --workspace` runs the unit and golden tests. Without a usable GPU, or to rule the GPU's driver out, run them on Mesa's software Vulkan driver (lavapipe, `mesa-vulkan-drivers` on Fedora) as CI does: `VK_DRIVER_FILES=/usr/share/vulkan/icd.d/lvp_icd.x86_64.json CLIPRA_ALLOW_SOFTWARE_GPU=1 cargo test --workspace`. The file's name differs between distributions (`ls /usr/share/vulkan/icd.d/`); the `clipra-dev` `test` tool finds it with `software_gpu`. `VK_DRIVER_FILES` makes lavapipe the only Vulkan driver. `CLIPRA_ALLOW_SOFTWARE_GPU=1` lets Clipra and its tests accept a software rasterizer: without it they refuse one and the GPU tests skip and still pass, and with it alone a real GPU is still taken first. A skipped GPU test says `no GPU to` on stderr (`-- --nocapture` shows it); on lavapipe the golden tests print `GPU: llvmpipe`.
- `CLIPRA_HIDE_VULKAN_VIDEO=encode` hides Vulkan Video encode from the app (`GpuCaps`), so the export screen and the encoders take the fallbacks (VA-API, then software), to try them on a machine that has Vulkan Video. `decode` does the same for decoding: the decoders, proxies (Auto) and the first-run notice take VA-API, then software. FFmpeg's device is unchanged; the log says what is hidden. `dmabuf` in the list (`encode,decode,dmabuf`) also hides dma-buf sharing, so VA-API encoders take their frames in memory instead of as Vulkan images, and VA-API's decoded frames are copied through memory instead of imported. On the reference machine a VA-API encode after another one in the same process can fault the GPU and abort the app, a Mesa bug (#58, `docs/architecture.md` section 4).
- `cargo xtask` alone prints the developer tasks and their options: `theme`, `ffmpeg`, `package`, `desktop`, `flatpak-sources`, `licenses`, `budgets`, `onnxruntime`, `models` and `mcp`.
- `cargo xtask mcp` is an MCP server (stdio) with a tool for every task of the Makefile and of `cargo xtask`, the release checks and the Flatpak; `.mcp.json` registers it as `clipra-dev`. See `docs/agents/mcp.md`.
- `clipra --mcp` is the app's own MCP server: a tool for each editing feature (projects, media, timeline, look, Follow face, Auto-reframe, text, captions, frames, export, AI models), acting in the open window or headless (`clipra-control`); `.mcp.json` registers it as `clipra`. See `docs/agents/control.md`, whose "Not covered yet" lists the few without one.

## Agent skills

### Issue tracker

Issues are tracked in GitHub Issues for `ideaconnect/clipra-desktop`, using the `gh` CLI. See `docs/agents/issue-tracker.md`.

### Triage labels

The five default triage labels are used as they are: `needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human` and `wontfix`. See `docs/agents/triage-labels.md`.

### Build tasks

The `clipra-dev` MCP server (`docs/agents/mcp.md`) runs the builds, tests, checks and packaging as jobs and answers with the errors, the failing tests and the totals. When it is connected, use its tools rather than cargo in a shell for those: `environment` first, `check` before a pull request.

### Editing with the app

The `clipra` MCP server (`clipra --mcp`, `docs/agents/control.md`) edits videos with Clipra itself: projects, media, the timeline, the look of clips, captions, frames to look at and export. Use it to try a feature end to end on real media; `status` first. A new editing feature gets its tool in `crates/clipra-control/src/tools/`.

### Domain docs

Single-context: one `GLOSSARY.md` and one `docs/adr/` at the repo root. See `docs/agents/domain.md`.

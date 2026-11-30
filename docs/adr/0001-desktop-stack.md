# 0001 - Desktop stack: Rust, Slint, wgpu on one shared Vulkan device

Status: accepted, 2026-11-30

## Context

Clipra Desktop is the landscape desktop version of the Android app `ideaconnect/clipra`. On day one it does everything the mobile app does at commit `ac5c58b` (2026-11-30); after that the two apps evolve at their own pace.

The mobile code cannot be reused on a desktop: the engine is Media3, `MediaCodec`, EGL and Android Canvas, and the UI is Jetpack Compose with Android resources. About 12,000 lines of pure Kotlin logic (`core:model` and parts of `core:audio`, `core:engine`, `core:models`, `ml:*`) could run on any JVM, but nothing else could.

Requirements from the review:

- Fast, native code. Hardware-accelerated decode, compositing and encode are a must.
- Linux first (Wayland-native; tested on KDE Plasma), Windows after v1. Code written in v1 must not prevent the Windows port or NVIDIA support.
- The look and layout of the mobile tablet boards, in a resizable desktop window.
- The permissive license policy (ADR 0002).

## Decision

1. **Rust** for the whole app: engine, AI integration and UI. C and C++ libraries (FFmpeg, whisper.cpp, ONNX Runtime, Marian) are used through FFI. The mobile Kotlin logic is ported by hand; its unit tests are ported with it and serve as the reference for the port, and project files produced by the mobile app are used as compatibility fixtures.
2. **Slint** (1.19, the royalty-free license, see ADR 0002) for the UI. Slint renders on the GPU through its wgpu renderer, has screen reader support (AccessKit), IME, a stable 1.x API, and accepts a wgpu device the app created (`WGPUConfiguration::Manual`), so decoded frames are shown without a copy.
3. **wgpu 30 on its Vulkan backend**, on Linux and later on Windows. There is no DX12 or GL renderer. The app creates **one Vulkan device** through `wgpu-hal` (`open_with_callback`) with the video decode and encode queues enabled, and shares it with FFmpeg's Vulkan hardware context and with Slint. Vulkan 1.3 is required; without it the app explains why and does not start.
4. Shaders are **WGSL**, ported from the mobile GLSL ES programs with the same maths.
5. A Cargo workspace with strict boundaries:

| Crate | Contents |
|---|---|
| `clipra-model` | The project model, edit commands, undo/redo, keyframes, speed curves, colour and cutout maths, captions, edit by text, export settings, OTIO. Pure, `serde`, no I/O |
| `clipra-media` | Own FFmpeg bindings (`bindgen`) and a safe wrapper, including Vulkan frames; probing, fingerprints |
| `clipra-gpu` | The shared Vulkan device, WGSL shaders, compositor passes |
| `clipra-text` | Text and caption layout and rendering (parley, vello) |
| `clipra-audio` | Mixing, time stretch (Sonic port), DSP (loudness, gate, ducking), audio I/O (cpal) |
| `clipra-engine` | Timeline to render graph, playback clock, preview, export, proxies, caches |
| `clipra-ml` | whisper.cpp, ONNX Runtime and Marian FFI, the model catalog and downloader |
| `clipra-platform` | XDG directories, portals, notifications, metered connection check. Linux now, Windows stubs |
| `clipra-ui` | Slint UI and view models |
| `clipra` | The binary that wires everything together |
| `xtask` | Developer tasks: build FFmpeg, convert models, record goldens, run budgets |

Rules: only `clipra-ui` depends on Slint; only `clipra-platform` contains OS-specific code; `clipra-engine` has no UI dependency; GPU vendor capabilities are queried at runtime, never assumed.

## Alternatives considered

- **iced** (MIT, wgpu-native, Wayland-native, IME). Fully permissive, but no released screen reader support, a pre-1.0 API that we would have to follow on its development branch, and sharing our own device needs a custom window integration. It is the fallback if the Slint spike (milestone M1) fails.
- **GTK 4** (LGPL). The best Wayland zero-copy path (dmabuf and graphics offload), but a different frame path on Windows, its own GPU context next to ours, a look built around Adwaita while Clipra's design is fully custom, second-tier Windows support, and GObject subclassing for every custom widget.
- **Qt 6 through cxx-qt** (LGPL-3.0). The proven choice of Kdenlive and Shotcut, with mature accessibility, but it brings C++ and QML and a heavy toolchain.
- **Kotlin with Compose Multiplatform Desktop.** Reuses the pure Kotlin logic, but runs on the JVM with a weak Wayland-native story, and the engine would still be native code behind JNI.

## Consequences

- No mobile code is shared. Behaviour parity is proven by the ported tests, the mobile golden images and the mobile project fixtures, not by shared source.
- Slint's wgpu interface sits behind an `unstable-wgpu-30` feature and can change when Slint moves to a new wgpu release. The engine exposes wgpu textures and a command API and never depends on Slint, so a toolkit change stays bounded.
- The M1 spike must prove, on KDE Plasma Wayland: a device created by us with video queues accepted by Slint, FFmpeg Vulkan decode on that device, a 4K60 decoded frame shown in Slint without a copy, and a timeline prototype with 500 clips scrolling at 60 fps.

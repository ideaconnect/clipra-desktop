# 0005 - AI runtimes: GPU first, measured

Status: accepted, 2026-11-30; amended 2026-11-30 with the ONNX Runtime build, the measurements and the model conversion (decisions 7 to 9). Replaces mobile ADR 0003 for the desktop; mobile ADR 0007 (offline translation) still applies.

## Context

On mobile every AI feature runs on the CPU. Desktop GPUs differ: they are much faster than the CPU for large models, but a vendor-neutral runtime is needed (AMD and NVIDIA, Linux and later Windows). ONNX Runtime removed its ROCm backend in 1.23 and keeps DirectML in maintenance; its WebGPU backend runs on Vulkan (Linux) and D3D12 (Windows). whisper.cpp has a Vulkan backend tuned for RDNA3 and Strix Halo. LiteRT's GPU accelerator is a closed binary.

Since 1.31 ONNX Runtime can build Microsoft's 1DS telemetry SDK (with curl and mbedtls) into its Linux libraries too; Microsoft's own packages carry it (the mobile app removes its Android start-up provider). Since November 2026 Microsoft's repository (github.com/microsoft/onnxruntime) answers 404, its release downloads with it; the Python wheels on PyPI remain. The full history and tags are kept in pyke's copy (github.com/pykeio/onnxruntime), from which the `ort` crate's own builds are made.

## Decision

1. **GPU first, measured.** Every model runs on the GPU unless a benchmark on the reference machine shows the CPU is faster; each such exception is recorded in this ADR. CPU is always the fallback when the GPU path is not available.
2. Runtimes:

| Feature | Model | Runtime |
|---|---|---|
| Auto captions, Edit by text, language detection, translate to English | Whisper ggml tiny, base, small, large-v3-turbo q5_0 (the mobile catalog) | **whisper.cpp** with the **Vulkan** backend, through our own small FFI |
| AI voice cleanup | DeepFilterNet 3 (ONNX) | **ONNX Runtime** through `ort`; the **WebGPU** execution provider works, the **CPU** is faster and is the default. Recorded exception (decision 8) |
| Cutout, Follow face, Reframe face mode | MediaPipe selfie segmenter, BlazeFace short range, BlazeFace full range | Converted from the pinned official `.tflite` files to **ONNX** (decision 9) and run on ONNX Runtime; the **WebGPU** execution provider works, the **CPU** is faster and is the default. Recorded exception (decision 8) |
| Offline caption translation | Firefox Translations models | **Marian** (browsermt fork) on the CPU: no vendor-neutral GPU runtime exists. Recorded exception |
| Lite voice cleanup | RNNoise | CPU (tiny, real time). Recorded exception |
| Stabilize | Shi-Tomasi, Lucas-Kanade, RANSAC (the mobile motion estimator) | Ported to wgpu compute |

3. Model rules carry over from mobile: downloaded only from official sources, pinned to a version, checked with SHA-256, never hosted or mirrored by us; sizes shown in decimal units. On a metered connection the app asks before downloading (it replaces mobile's "Wi-Fi only").
4. The three converted MediaPipe models are small and **bundled in the app**, as the selfie segmenter is bundled in the mobile APK: `assets/models/`, built into `clipra-ml` (0.44, 0.41 and 2.05 MB; the full-range model is larger than its `.tflite` because its sparse weights are stored dense). The converted ONNX files are committed with a provenance file (source URL, source SHA-256, output SHA-256, converter version): `assets/models/provenance.json` and `PROVENANCE.md`. `cargo xtask models` regenerates them and CI (`cargo xtask models --check`) checks that the output matches byte for byte. Their outputs are checked against LiteRT running the original `.tflite`, and the models against the mobile cutout and face tests (`crates/clipra-ml/tests/vision.rs`).
5. No runtime may send telemetry. ONNX Runtime is used with telemetry disabled (`DisableTelemetryEvents`); the runtimes are built from source where their binaries phone home. Clipra's ONNX Runtime is built with `onnxruntime_USE_TELEMETRY=OFF`, so neither the 1DS SDK nor any HTTP client is in it.
6. Vendor-specific backends (CUDA, TensorRT, MIGraphX, Windows ML) are not used in v1.
7. **ONNX Runtime: binding and library.**
   - The binding is `ort` 2.0.0-rc.15 (MIT or Apache-2.0) with `load-dynamic`: ONNX Runtime 1.31 is a shared library loaded when a model is first opened, never linked or downloaded at build time. The workspace builds, lints and tests without it (the ONNX tests skip with a message), on Linux and Windows alike.
   - The library is built from source by **`cargo xtask onnxruntime`**: the tag `v1.31.0` (commit 402979ac1bef89dcd55add41eaa7277c407599eb, signed by an ONNX Runtime maintainer and verified by GitHub), from pyke's copy, pinned by SHA-256; one shared library (`libonnxruntime.so.1.31.0`, 49 MB) with the CPU and WebGPU execution providers and Dawn linked in, on Vulkan on Windows too (no DirectX Shader Compiler or Agility SDK in the build); no telemetry, Python, tests or benchmarks. ONNX Runtime's CMake fetches its pinned dependencies (`cmake/deps.txt`, SHA-1 checked) and Dawn's, never the system's (`FETCHCONTENT_TRY_FIND_PACKAGE_MODE=NEVER`); the Flatpak builds the same offline, with the archives in ONNX Runtime's local mirror folder and Dawn's dependencies at the commits its `DEPS` pins (`DEPS` and `DAWN_DEPS` in `xtask/src/onnxruntime.rs`, checked against the manifest). Every release package ships it as `lib/libonnxruntime.so.1`, and the Flatpak as `/app/lib/libonnxruntime.so.1`, with the license texts of everything in it and where each part's source is (issue #4). Building it takes about half an hour on the reference machine. pyke's prebuilt binaries are static and not built by us, so they are not used.
   - Eigen (MPL-2.0) is part of ONNX Runtime and cannot be left out; it is a reviewed exception in ADR 0002.
   - The library is looked for in `CLIPRA_ONNXRUNTIME`, next to the executable, in `../lib` (the release packages' private `lib/`, ADR 0006, and the Flatpak's `/app/lib`) and `../lib/clipra` from it, then in the developer cache where `cargo xtask onnxruntime` installs it; in each folder by its soname (`libonnxruntime.so.1`) first, then as `libonnxruntime.so`. `clipra --check-ai` loads it as the app does and runs the bundled models on the CPU, without a window; `cargo xtask package` and the Flatpak build refuse a build where it fails. `CLIPRA_NO_ONNX=1` turns it off; `CLIPRA_ONNX_VERBOSE=1` logs where ONNX Runtime places every node.
   - A model asked to run on the GPU registers the WebGPU execution provider and falls back to the CPU when that fails (no adapter, no provider in the library); it reports where it runs.
8. **Measurements** (`cargo run --release -p clipra-ml --example onnx_bench`, reference machine: Ryzen AI Max with Radeon 8060S, RADV, Mesa 26.2.7, Fedora 45, 2026-11-30; best of several runs after a warm-up, while other builds kept a load average of about 20 on the machine):

| Model | Work | WebGPU | CPU, 1 thread | CPU, 4 threads | CPU, 16 threads |
|---|---|---|---|---|---|
| DeepFilterNet 3 | 10 s of 48 kHz speech (budget: under 1 s) | 743 ms | 155 ms | 111 ms | 153 ms |
| Selfie segmenter | one 256 x 256 frame | 1.23 ms | 1.58 ms | 0.78 ms | 2.20 ms |
| BlazeFace short range | one 820 x 1024 picture | 0.93 ms | 0.73 ms | 0.46 ms | 1.50 ms |
| BlazeFace full range | one 820 x 1024 picture | 1.91 ms | 1.73 ms | 0.91 ms | 2.76 ms |

   The CPU is faster for all four, so each is a recorded exception: they run on the CPU with four threads (as on mobile) by default, and on the GPU only when asked. DeepFilterNet's encoder and decoders are recurrent (GRU over every 10 ms frame), which the WebGPU provider runs step by step; the vision models are a millisecond of work, less than uploading the picture and reading the answer back. The GPU and CPU outputs agree (DeepFilterNet within 2e-7, the segmenter within 3e-5). Measured again when the runtime, the drivers or the way the models are fed changes (batches of frames, I/O binding on the GPU, graph capture).
9. **Converting the MediaPipe models.** `xtask/models/convert.py` runs tf2onnx 1.17.0 (with TensorFlow 2.21.0 and onnx 1.23.2, ONNX opset 17) in a Python 3.12 environment that `uv` makes from `xtask/models/requirements.txt`, every package pinned with its hashes. tf2onnx cannot read two things, which the script handles first: MediaPipe's custom op `Convolution2DTransposeBias` (the selfie segmenter's last layer) becomes a transposed convolution and an add, and the full-range model's sparse weights are densified by LiteRT and its `DENSIFY` ops removed. Reshapes that keep their shape are dropped and every name is numbered by its place in the graph, because tf2onnx's output otherwise changes from run to run. The largest difference from LiteRT 2.4.1 on MediaPipe's test portrait, a grey and a noise picture is 1.6e-5 (segmenter), 5.5e-4 (short range, logits and pixel offsets) and 1.2e-4 (full range), under the 1e-3 tolerance.

## Consequences

- AI features work on any Vulkan 1.3 GPU without vendor SDKs; NVIDIA users may later get faster optional backends.
- whisper.cpp, ONNX Runtime and Marian are built by `xtask` (whisper.cpp by `clipra-ml`'s build script) and shipped as shared libraries in the Flatpak and the GitHub release packages. ONNX Runtime adds about 49 MB.
- CI does not build ONNX Runtime; the ONNX tests run on the developers' machines (and on lavapipe, where Dawn finds the software adapter) against the library from `cargo xtask onnxruntime`.
- Until the WebGPU path is faster for a model, the AI features add CPU work next to software decoding; the cutout job's segmenter takes under a millisecond a frame.

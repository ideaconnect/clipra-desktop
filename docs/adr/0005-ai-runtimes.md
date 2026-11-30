# 0005 - AI runtimes: GPU first, measured

Status: accepted, 2026-11-30. Replaces mobile ADR 0003 for the desktop; mobile ADR 0007 (offline translation) still applies.

## Context

On mobile every AI feature runs on the CPU. Desktop GPUs differ: they are much faster than the CPU for large models, but a vendor-neutral runtime is needed (AMD and NVIDIA, Linux and later Windows). ONNX Runtime removed its ROCm backend in 1.23 and keeps DirectML in maintenance; its WebGPU backend runs on Vulkan (Linux) and D3D12 (Windows). whisper.cpp has a Vulkan backend tuned for RDNA3 and Strix Halo. LiteRT's GPU accelerator is a closed binary.

## Decision

1. **GPU first, measured.** Every model runs on the GPU unless a benchmark on the reference machine shows the CPU is faster; each such exception is recorded in this ADR. CPU is always the fallback when the GPU path is not available.
2. Runtimes:

| Feature | Model | Runtime |
|---|---|---|
| Auto captions, Edit by text, language detection, translate to English | Whisper ggml tiny, base, small, large-v3-turbo q5_0 (the mobile catalog) | **whisper.cpp** with the **Vulkan** backend, through our own small FFI |
| AI voice cleanup | DeepFilterNet 3 (ONNX) | **ONNX Runtime** through `ort`, **WebGPU** execution provider; CPU fallback |
| Cutout, Follow face, Reframe face mode | MediaPipe selfie segmenter, BlazeFace short range, BlazeFace full range | Converted from the pinned official `.tflite` files to **ONNX** and run on ONNX Runtime WebGPU; CPU fallback |
| Offline caption translation | Firefox Translations models | **Marian** (browsermt fork) on the CPU: no vendor-neutral GPU runtime exists. Recorded exception |
| Lite voice cleanup | RNNoise | CPU (tiny, real time). Recorded exception |
| Stabilize | Shi-Tomasi, Lucas-Kanade, RANSAC (the mobile motion estimator) | Ported to wgpu compute |

3. Model rules carry over from mobile: downloaded only from official sources, pinned to a version, checked with SHA-256, never hosted or mirrored by us; sizes shown in decimal units. On a metered connection the app asks before downloading (it replaces mobile's "Wi-Fi only").
4. The three converted MediaPipe models are small and **bundled in the app**, as the selfie segmenter is bundled in the mobile APK. The converted ONNX files are committed with a provenance file (source URL, source SHA-256, output SHA-256, converter version); `xtask models` regenerates them and CI checks that the output matches. Their outputs are checked against the mobile cutout and face results.
5. No runtime may send telemetry. ONNX Runtime is used with telemetry disabled; the runtimes are built from source where their binaries phone home.
6. Vendor-specific backends (CUDA, TensorRT, MIGraphX, Windows ML) are not used in v1.

## Consequences

- AI features work on any Vulkan 1.3 GPU without vendor SDKs; NVIDIA users may later get faster optional backends.
- whisper.cpp, ONNX Runtime and Marian are built by `xtask` and shipped as shared libraries in the Flatpak and the GitHub release packages.

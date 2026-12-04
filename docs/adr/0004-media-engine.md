# 0004 - Media engine: FFmpeg with Vulkan Video, a 16-bit float compositor

Status: accepted, 2026-11-30. Replaces mobile ADR 0001 for the desktop.

## Context

Hardware acceleration of decode, compositing and encode is a must. The research (`docs/research/desktop-stack-research.md`) found:

- Vulkan Video decode (H.264, H.265 including 10-bit, VP9, AV1) and encode (H.264, H.265, AV1) work on AMD (RADV with Mesa 25.2 or later; Adrenalin 25.10.2 or later) and on NVIDIA on Linux and Windows. It is the one path shared by both vendors and both systems.
- It cannot be the only path: Fedora and openSUSE ship Mesa without H.264 and H.265, Intel's encode support is partial, and virtual machines have no video queues.
- FFmpeg 9.1 can use a Vulkan device created by the application, hands out frames as `AVVkFrame` (a `VkImage` plus a timeline semaphore), and has Vulkan encoders. wgpu 30 can wrap such an image as a texture (`texture_from_raw`, `create_texture_from_hal` with an initial state) and wait on the semaphore (`Queue::add_wait_semaphore`).
- The mobile compositor is 8-bit and SDR only.

## Decision

### Decode and encode

1. **FFmpeg 9.x**, built by us without GPL parts (ADR 0002), linked dynamically. It demuxes, parses, decodes, encodes and muxes. Import accepts everything FFmpeg can read; export writes **MP4** (H.264, HEVC or AV1 video, AAC audio), as on mobile.
2. **Vulkan Video is the primary hardware path** for decode and encode, on the app's shared device (ADR 0001). Decoded frames reach the compositor **without a copy**.
3. Fallbacks, chosen per codec at run time from the device's capabilities:
   - Linux: VA-API, with surfaces imported as dmabuf.
   - Windows (after v1): D3D12VA decode, and D3D12, AMF or NVENC encode.
   - Software: FFmpeg's own decoders, dav1d for AV1; SVT-AV1 for AV1 encode, and for H.264 Cisco's OpenH264 binary, which our FFmpeg loads at run time when the user allows it: the one the app downloads from Cisco on request, or the system's (ADR 0002). There is no software HEVC encoder, so HEVC export needs hardware.
   - A visible notice names the missing hardware codec and how to get it (for example `mesa-va-drivers-freeworld`, or the Flathub build).
4. The export screen disables what the machine cannot do and says why, like mobile's "Not on this phone".

### Compositor

5. The compositor is the mobile `LayerCompositor` design rebuilt on wgpu: clear to the background, draw L1 up; per clip stabilization, grade, filters (masked), cutout, then blend (16 modes, W3C compositing formulas); adjustment clips grade the canvas so far; transitions draw both clips into textures and combine them.
6. Render targets are **16-bit float**, so grades and gradients do not band, but the working colour space and every formula are the mobile ones, so filters, LUTs and blend modes look the same as on mobile. YUV (NV12, P010) to RGB happens in our shaders.
7. Output is **SDR BT.709**. HDR sources (HLG, PQ) are decoded at 10 bits and tone-mapped to SDR. HDR export is a feature after v1; v1 keeps 10-bit decode, colour-space tags on every media asset and a pipeline that never drops to 8 bits inside.

### Preview, proxies, audio, export

8. **Proxies: Auto, Always or Off**, default Auto. Auto makes proxies only for sources the GPU cannot decode in real time (no hardware decoder for the codec or profile, above 4K, 4:2:2 or 4:4:4) and for reversed clips. Proxies are 1080p on the short side, with a key frame every second, made in the background. Export always reads originals.
9. **Audio**: FFmpeg decodes to 32-bit float at 48 kHz; layers are mixed in Rust; output and voiceover input through **cpal** (PipeWire, PulseAudio or ALSA; WASAPI later). The audio clock is the master clock of the preview. Speed changes keep pitch with a Rust port of **Sonic** (the time stretcher Media3 uses), and the mobile DSP (gain, fades, normalization, limiter, ducking, spectral gate, loudness meter) is ported as is.
10. **Export** renders from a snapshot of the project in the background while editing continues; one export at a time; pause, resume and cancel; a desktop notification at the end when the window doesn't have the keyboard focus (spec section 16). The bitrate and size formulas are the mobile ones.
11. Text and captions are laid out with **parley** and drawn with **vello** on the shared device; glow, shadow, neon and blur are our own shader passes. Only the three bundled OFL fonts are used.

## Consequences

- The zero-copy chain (our device, FFmpeg's hardware context, wgpu import, semaphore wait) is the riskiest part and is proven first, in milestone M1.
- CI runs the compositor tests on lavapipe (Mesa's software Vulkan), which has no video queues, so CI exercises the software decode path; the hardware path is tested on the reference and minimum machines.
- Golden-image tests reuse the mobile reference images and tolerances.

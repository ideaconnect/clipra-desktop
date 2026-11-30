# M1 spike: one Vulkan device for FFmpeg, wgpu and Slint

Date: 2026-11-30. Machine: the reference machine (Ryzen AI Max, Radeon 8060S "Strix Halo", 64 GB, Fedora 45, KDE Plasma 6 on Wayland, Mesa 26.2.7 RADV from RPM Fusion freeworld, FFmpeg 9.0.2). Software: Rust 1.100.1, wgpu 30.0.2, Slint 1.19.1.

## Question

ADR 0001 and ADR 0004 bet on one Vulkan device shared by FFmpeg's Vulkan Video decoder, wgpu and Slint, with decoded frames reaching the screen without a copy. Does it work, and is it fast enough?

## What was built

- `clipra-gpu::SharedDevice`: the device is created through `wgpu-hal`'s `open_with_callback`. wgpu keeps queue 0 of family 0 (graphics); the callback adds every queue of the other families (compute, transfer, video decode, video encode), the video and external-memory extensions, and the features FFmpeg relies on (synchronization2, sampler YCbCr conversion, host query reset, video maintenance 1). The raw handles and the enabled feature chain are kept for FFmpeg.
- `clipra-media::HwDevice`: FFmpeg's `AVVulkanDeviceContext` is filled from those handles. FFmpeg gets the video, compute and transfer families; wgpu's family is listed last with the graphics flag only, so FFmpeg's images are shared with it (concurrent sharing) while FFmpeg never submits to wgpu's queue.
- `clipra-engine::FrameImporter`: an `AVVkFrame` is wrapped as a wgpu NV12 or P010 texture (`texture_from_raw` + `create_texture_from_hal` with an initial state), sampled plane by plane through `R8`/`Rg8` (`R16`/`Rg16`) views.
- `clipra-ui`: Slint renders with the same device (`WGPUConfiguration::Manual`); converted frames are shown as `slint::Image`s made from wgpu textures.

## Results

| Check | Result |
|---|---|
| Device with video queues on RADV | Yes: decode H.264, HEVC, AV1, VP9; encode H.264, HEVC, AV1 |
| Same device on lavapipe (CI) | Yes, without video queues |
| FFmpeg Vulkan decode on our device | Yes (H.264, HEVC 8 and 10 bit tested) |
| Decode + zero-copy import + YUV to RGB, 4K60 (`decode_bench`) | H.264 231 fps, HEVC 234 fps (about 4 times real time) |
| Software decode of the same 4K60 HEVC, for comparison | 221 fps on 32 threads |
| Hardware frame vs software frame after the same pass (`decode_parity`) | Identical (average and worst difference 0) for H.264, HEVC, HEVC 10-bit |
| 4K60 HEVC shown in a Slint window on our device | 60.0 fps rendered, steady |
| Timeline with 500 clips on 6 layers, scrolling and zooming every frame | 60 fps |

Window measurements were taken inside a nested `kwin_wayland --virtual` session (the desktop was locked, and a locked or hidden window gets no frame callbacks). Run them the same way:

```sh
kwin_wayland --virtual --socket clipra-test --width 1280 --height 800 --no-lockscreen \
  --exit-with-session "env WAYLAND_DISPLAY=clipra-test ./target/release/clipra <video>"
```

## What we learned

1. **No semaphores on the shared queue.** wgpu's `add_wait_semaphore`/`add_signal_semaphore` attach to the next submission on the queue, which may be Slint's or the export's from another thread. Instead, the importer waits on the CPU for FFmpeg's timeline semaphore (the decode thread blocks briefly, which it does anyway) and keeps the frame referenced until the GPU work that samples it is done (`Queue::on_submitted_work_done`). FFmpeg reuses an image only when the frame comes back.
2. **Raw commands need their own encoder.** wgpu 30 refuses to mix `as_hal_mut` raw commands with wgpu commands in one encoder. The layout transition of a decoded image (from the decoder's layout to `SHADER_READ_ONLY_OPTIMAL`) is a separate command buffer, submitted in the same `submit` ahead of the conversion. FFmpeg is told the new layout through `AVVkFrame.layout`.
3. **FFmpeg's decode output images are sampleable** (`SAMPLED | STORAGE | DECODE_DST`, `MUTABLE_FORMAT | EXTENDED_USAGE`), so plane views work without a copy or a conversion by FFmpeg.
4. **bindgen must generate newtype enums.** Rust enums for C enums are undefined behaviour for Vulkan flag combinations and for values from newer FFmpeg versions.
5. **Slint takes `Rgba8Unorm` textures only.** The preview converts to `Rgba8Unorm` at the preview size; the 16-bit float compositor (M2) renders into its own targets and converts at the end.

## Decisions

- ADR 0001 stands: Slint is kept; iced is not needed.
- ADR 0004 stands. The synchronization rule of point 1 is the engine's rule for every frame that crosses from FFmpeg to wgpu.

## Not yet covered (M2)

- The wall-clock pacing of the spike player shows frames too fast for about two seconds around the end of a looping clip; the real player runs on the audio clock (M2-player).
- VA-API fallback, AV1 and VP9 decode, encode, and NVIDIA (no hardware).

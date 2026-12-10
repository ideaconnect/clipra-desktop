# Desktop video-editor stack research (Linux Wayland + Windows, Rust)

Research date: 2026-11-30. Read-only research; no repository was modified.

**Evidence tags** used on every claim:

- **[V]** I fetched and read the primary source (release notes, source file, official doc, crates.io/PyPI API) during this session.
- **[L]** Observed on the target machine (Fedora 45, Radeon 8060S / Strix Halo, Mesa 26.2.7 from RPM Fusion freeworld, FFmpeg 9.0.2) with read-only commands: `vulkaninfo`, `ffmpeg -encoders`, `flatpak list`, `flatpak run --command=sh org.gnome.Platform//51`.
- **[S]** Secondary source, such as press or a search-engine summary of an official page I did not open in full.
- **[U]** Unverified: my inference or background knowledge. Check it before you rely on it.

---

## 0. TL;DR

- **Hardware video path.** Use FFmpeg 9.x as an LGPL-only, dynamically linked build for demux, mux, parsing and hwaccel orchestration. Use its **Vulkan Video** hwaccel for decode and the `h264_vulkan`, `hevc_vulkan` and `av1_vulkan` encoders for export. Run everything on **one `VkDevice` that the app creates** through `wgpu-hal`'s `open_with_callback`, with the video queues and extensions enabled, and share it with wgpu's Vulkan backend. Decoded `AVVkFrame` images become wgpu textures with no copy. Keep fallbacks: **VA-API → dmabuf → Vulkan** on Linux, and **D3D12VA / D3D12 encode, NVENC or AMF** on Windows.
- **Is Vulkan Video a single path?** It works as the *primary* path for AMD (RDNA1+ on Linux; RX 7000/9000 on Windows for the full encode set) and NVIDIA on both OSes. It is not the *only* path. Intel on Windows has unverified encode. Intel Xe2+ encode on ANV is gated. Stock Fedora and openSUSE Mesa strip H.264/H.265. Older AMD and Windows-driver gaps also need a fallback.
- **Flatpak on Fedora.** The Flathub GL runtime ships a second Mesa build, `GL.default//26.08-extra` ("Mesa (Extra)"), with **all codecs**. On this Fedora 45 machine it is installed and is the active driver inside the sandbox. So a Flatpak app *does* get H.264/HEVC hardware decode and encode on AMD, even when the host has stock, codec-stripped Mesa.
- **GUI.** For the permissive-only policy, use **iced** (MIT). It is wgpu-native, and `iced_wgpu::Engine::new` accepts your own wgpu device, so video stays zero-copy. It has IME and runs natively on Wayland. Its main gap is that it has **no released accessibility**. The runner-up is **Slint**: it already has AccessKit, IME and a manual-wgpu-device texture import, but its royalty-free license is a non-OSI license that needs an exception. **Qt** (Kdenlive, Shotcut, OBS, Gyroflow) and **GTK4** are the most mature, but both are LGPL.
- **License exceptions.** You need an exception for FFmpeg (LGPL-2.1+), and also for GTK or Qt if you choose them. These need an exception of another kind: Slint's royalty-free license, the MPL-2.0 crates (symphonia, mp4parse, webm, bergamot-translator), WTFPL (`ffmpeg-next`) and Unlicense (`whisper-rs`). A fully no-LGPL media stack is possible only for a narrow format set and at a high engineering cost (§3.6).

---

## 1. Vulkan Video support matrix (as of 2026-11-30)

### 1.1 AMD on Linux (RADV, Mesa)

Milestones, taken from the Mesa release notes [V]:

| Mesa | RADV video milestone | Source |
|---|---|---|
| 23.3 (2023-11) | Video decoder initialised for GFX11.5 (RDNA3.5 APUs) | https://docs.mesa3d.org/relnotes/23.3.0.html |
| 24.1 (2024-05) | `VK_KHR_video_decode_av1`; 10-bit; **H.264 and H.265 encode added behind `RADV_PERFTEST=video_encode`**; per-picture-type min/max QP; avoids resetting rate control | https://docs.mesa3d.org/relnotes/24.1.0.html |
| 24.3 (2024-11) | "turn video decode/encode on for **VCN4** with latest fw"; `VK_KHR_video_maintenance1`; 12-bit AV1 decode | https://docs.mesa3d.org/relnotes/24.3.0.html |
| 25.0 (2025-02) | "enable by default on **vcn2/3** with latest fw"; Vulkan video disabled on GFX12 for now | https://docs.mesa3d.org/relnotes/25.0.0.html |
| 25.1 (2025-05) | **H.264 B-frame encode**; low-latency encode; `VK_KHR_video_maintenance2` | https://docs.mesa3d.org/relnotes/25.1.0.html |
| 25.2 (2025-08) | **`VK_KHR_video_decode_vp9`** (needs supported firmware); **AV1 encode**; VCN5 (RDNA4 / GFX12) decode and encode enabled; multi-slice encode | https://docs.mesa3d.org/relnotes/25.2.0.html |
| 25.3 (2025-11) | `VK_KHR_video_encode_quantization_map`, `VK_KHR_video_encode_intra_refresh`; DRM-format-modifier tiling for video images | https://docs.mesa3d.org/relnotes/25.3.0.html |
| 26.0 (2026-02) | `VK_VALVE_video_encode_rgb_conversion`, so the encoder accepts RGB input with no separate RGB→YUV pass | https://docs.mesa3d.org/relnotes/26.0.0.html |
| 26.1 (2026-05) | Decode unified with radeonsi (`ac_video_dec`); AV1 encode frame-size override; quality-level presets | https://docs.mesa3d.org/relnotes/26.1.0.html |
| 26.2 (2026-08) | Timestamps on video queue; codec caps refactor | https://docs.mesa3d.org/relnotes/26.2.0.html |
| 26.3 (2026-11) | `VK_KHR_video_encode_feedback2`; RGB conversion limited to BT.709 limited range on VCN5 | https://docs.mesa3d.org/relnotes/26.3.0.html |

GPU generations:

- **Default-on:** VCN2/3 since 25.0, VCN4 since 24.3 and VCN5 since 25.2, each with current firmware [V, notes above]. That covers RDNA1 through RDNA4 and the matching APUs [U for the exact APU mapping].
- **Older parts:** RADV has gained UVD-era code paths, such as "Support UVD decode on hawaii and older" in 26.1 and UVD < 6.3 session destroy in 26.3 [V]. Check whether those are on by default or still need `RADV_PERFTEST=video_decode,video_encode` [U].

**On this target machine [L]:** `AMD Radeon 8060S Graphics (RADV STRIX_HALO)`, Mesa 26.2.7 from RPM Fusion `mesa-vulkan-drivers-freeworld`, exposes:

- **Decode:** H.264 (Baseline, Main, High; progressive and interlaced), H.265 Main and Main10 (8- and 10-bit), VP9 Profile 0 and 2 (10-bit), AV1 Main 8- and 10-bit (with and without film grain).
- **Encode:** H.264 Baseline, Main and High (**8-bit only**), H.265 Main and Main10 (**10-bit**), AV1 Main 8- and 10-bit.
- **Extensions:** `VK_KHR_video_encode_intra_refresh`, `..._quantization_map`, `VK_KHR_video_maintenance1` and `2`, `VK_VALVE_video_encode_rgb_conversion`.
- **No H.264 High10 encode** [L]. AMD VCN hardware does not do 10-bit H.264 [U].

### 1.2 AMD on Windows (Adrenalin)

Timeline from AMD's "Vulkan® Driver Support" release-notes index (page modified 2026-11-20) [V]: https://www.amd.com/en/resources/support-articles/release-notes/RN-RAD-WIN-VULKAN.html

| Driver | Vulkan Video addition |
|---|---|
| 22.11.2 beta (2022-12-19) | First H.264/H.265 decode; known issue: RX 5000/6000 only |
| 23.7.1 (2023-07-06) | H.264/H.265 decode in the **production** driver |
| 23.20.13.02 beta (2024-02-01) | AV1 decode, encode queue, H.264/H.265 encode (beta) |
| 24.8.1 (2024-08-29) | **AV1 decode** in production |
| 24.20.25.01 beta (2024-12-05) | AV1 encode, quantization map (beta) |
| **25.6.1 (2025-06-05)** | **H.264/H.265 encode + video_maintenance1 in production** |
| 25.10.03.01 beta (2025-06-10) | VP9 decode (beta) |
| **25.10.2 (2025-10-29)** | **VP9 decode, AV1 encode, quantization map in production** |
| 26.3.1 (2026-03-19) | `VK_KHR_video_encode_intra_refresh` |

The "expanded Vulkan support" beta drivers are stated for **Radeon RX 7000 and 9000** series [S, search snippet of RN-RAD-WIN-25-10-2]. I could not confirm which Vulkan Video encode extensions Windows exposes on RDNA1/RDNA2, or on APUs such as Strix Halo [U]. Run `vulkaninfo` on the Windows install to check.

### 1.3 NVIDIA (proprietary driver, Linux and Windows)

From NVIDIA's Vulkan beta-driver page [V]: https://developer.nvidia.com/vulkan-driver. Features reach production branches later.

| Date | Windows / Linux beta | Addition |
|---|---|---|
| 2022-12-19 | 527.86 / 525.47.04 | Vulkan Video 1.0: queue, decode queue, **H.264/H.265 decode** |
| 2023-12-19 | 538.09 / 535.43.22 | **H.264/H.265 encode** (KHR), video_maintenance1 |
| 2024-02-01 | 538.35 / 535.43.24 | **AV1 decode** |
| 2024-11-21 | 553.40 / 550.40.80 | **AV1 encode** |
| 2025-01-24 | 553.64 / 550.40.83 | video_maintenance2 |
| 2025-06-08 | 573.38 / 570.123.18 | **VP9 decode** |
| 2025-07-04 | 573.52 / 570.123.19 | encode_intra_refresh |
| 2026-06-12 | 596.75 / 595.44.10 | encode_feedback2 |
| 2026-08-28 | 597.11 / 595.44.15 | Blackwell: extra encode formats (packed 4:4:4, **4:2:2**, **H.264 10-bit**) |

GPU generations:

- **Driver side:** The driver notes fix 4:4:4 format reporting "for Maxwell and Pascal GPUs", which implies decode reaches back to Maxwell/Pascal [V for the note, U for the inference].
- **Hardware side:** Codec availability follows the NVDEC/NVENC hardware. AV1 decode needs Ampere (RTX 30) or newer, AV1 encode needs Ada (RTX 40) or newer, and 4:2:2 or H.264 10-bit encode needs Blackwell (RTX 50) per the 2026-08 note [V for Blackwell; S/U for the rest]. See the NVIDIA Video Codec SDK 12 notes on AV1 8/10-bit encode [S]: https://docs.nvidia.com/video-technologies/video-codec-sdk/12.0/read-me/index.html
- **Session cap:** Consumer GPUs are limited to a few concurrent NVENC sessions; the SDK note says 3 for non-qualified GPUs [S, same source].

**Nouveau/NVK (Mesa):** experimental **H.264 decode only**, behind `NVK_EXPERIMENTAL=video`, in Mesa 26.3 [V]: https://docs.mesa3d.org/relnotes/26.3.0.html. It is not usable for this product.

### 1.4 Intel

**Linux ANV (Mesa) [V]:**

- **Encode:** H.264 encode exposed in 24.3. The encoder was disabled "on untested platforms" in 26.0/26.1. H.264/H.265 encode was re-enabled on Gen12.5 (DG2/Alchemist) and H.265 10-bit encode added in 26.2. AV1 encode on Gen12.5 arrived in 26.3, along with HuC BRC and CBR/VBR rate control for HEVC. Sources: https://docs.mesa3d.org/relnotes/24.3.0.html, https://docs.mesa3d.org/relnotes/26.0.0.html, https://docs.mesa3d.org/relnotes/26.2.0.html, https://docs.mesa3d.org/relnotes/26.3.0.html
- **AV1 encode limits:** Phoronix reports that AV1 encode still lacks **10-bit**, multi-tile and loop restoration/CDEF [S]: https://phoronix.com/news/Intel-DG2-Vulkan-Video-AV1
- **Decode:** AV1 decode landed in 25.0 (Gfx125/Xe2 in 25.2), plus VP9 decode in 25.2 [V].
- **Xe2/Xe3:** Encode status on Lunar Lake, Battlemage and Panther Lake appears gated as "untested" [U].

**Intel on Windows:** H.264/H.265 Vulkan Video **decode** since driver 101.4314 (2023) [S]: https://www.eteknix.com/intel-arc-graphics-drivers-v101-4314-with-vulkan-video-extensions-support-released/. I found no evidence of Vulkan Video **encode** on Windows [U]. Use D3D12/QSV there.

### 1.5 Verdict and known gaps

**Realistic as the primary path for AMD and NVIDIA on Linux and Windows: yes.** Decode covers H.264, H.265 (including 10-bit), VP9 and AV1, and encode covers H.264, H.265 and AV1, on AMD (Linux RADV ≥ 25.2 with current firmware; Windows Adrenalin ≥ 25.10.2 for AV1 encode and VP9 decode) and NVIDIA (any recent driver) [V, tables above].

It cannot be the *only* path, because of these gaps:

1. **Patent-stripped Mesa.** H.264/H.265 are missing from the **Vulkan and VA-API** drivers on stock Fedora and openSUSE (§2). AV1 and VP9 are unaffected.
2. **Encode on AMD Windows is recent.** It reached production in June 2025 (H.264/HEVC) and October 2025 (AV1), and is stated for RX 7000/9000. RDNA1/2 encode via Vulkan on Windows is unverified.
3. **10-bit encode.** AMD has no H.264 10-bit. NVIDIA has H.264 10-bit only on Blackwell. HEVC Main10 and AV1 10-bit are fine on AMD/NVIDIA [L/V]. ANV has no AV1 10-bit yet [S].
4. **B-frames.** RADV has H.264 B-frames since 25.1 [V]. HEVC and AV1 B-frame support depends on hardware/driver; query `maxBPictureL0ReferenceCount` in the H.264/H.265 caps and the AV1 caps at runtime [U].
5. **Rate control.** ANV only exposed HEVC CBR/VBR in 26.3 [V]. RADV and NVIDIA expose CQP/CBR/VBR [U for the exact set; query `VkVideoEncodeCapabilitiesKHR::rateControlModes`]. FFmpeg's Vulkan encoders are said to have feature parity with its VAAPI encoders [V, FFmpeg 7.1 news: https://ffmpeg.org/index.html#news].
6. **Driver maturity.** RADV still ships regular video fixes, for example "Video color artifacts in mpv" in 26.2 and AV1 tile out-of-bounds fixes in 26.3 [V]. There is one public write-up of failed FFmpeg 8.0 Vulkan AV1-encode and VP9-decode attempts [S, anecdotal]: https://www.rendi.dev/blog/ffmpeg-8-0-part-3-failed-attempts-to-use-vulkan-for-av1-encoding-vp9-decoding
7. **Rust binding gap.** The released `ash` 0.38.0+**1.3.281** (2024-04-01) predates `VK_KHR_video_encode_av1` (Vulkan 1.3.302) and VP9 decode (2025). ash `master` is 0.38.0+1.4.352 and has them [V: crates.io, https://github.com/ash-rs/ash/blob/master/ash/Cargo.toml]. wgpu 30 depends on `ash = "0.38"` [V: https://github.com/gfx-rs/wgpu/blob/v30.0.2/Cargo.toml]. If you call Vulkan Video yourself, you need a `[patch.crates-io] ash = { git = … }` [U] or `vulkanalia` 0.35.0 (Apache-2.0, 2026-02-15) [V crates.io]. **This does not matter if FFmpeg drives Vulkan Video.**

Background on the extensions: VP9 decode ratified June 2025 [S]: https://www.gamingonlinux.com/2025/06/khronos-group-announce-the-vulkan-video-decode-vp9-extension/. AV1 encode in Vulkan 1.3.302 [S]: https://phoronix.com/news/Vulkan-1.3.302-Published

---

## 2. Distro patent issue and Flatpak

### 2.1 Mesa defaults and distro choices

- **Upstream default.** Mesa's `video-codecs` option defaults to **`all_free`**. It "is used for all video APIs (vaapi, vulkan)", and the patent-encumbered codecs (`h264dec/enc`, `h265dec/enc`, `vc1dec`) must be opted into [V]: https://gitlab.freedesktop.org/mesa/mesa/-/blob/main/meson.options (lines ~746-758).
- **Fedora.** `mesa.spec` on rawhide (Mesa 26.3.1) passes **no** `-Dvideo-codecs`, so it gets the `all_free` default: **H.264/H.265/VC-1 are disabled for VA-API, VDPAU and Vulkan Video** [V]: https://src.fedoraproject.org/rpms/mesa/blob/rawhide/f/mesa.spec. This policy dates from Fedora 37 [S]: https://fedoraproject.org/wiki/Hardware_Video_Acceleration and https://discussion.fedoraproject.org/t/proprietary-video-codecs-are-no-longer-hardware-accelerated-by-default-on-amd-gpus-since-fedora-37/73723
- **RPM Fusion fix.** `mesa-va-drivers-freeworld` and `mesa-vulkan-drivers-freeworld` restore the codecs [S]. This machine uses them (26.2.7) [L].
- **openSUSE.** `Mesa.spec` defines `video_codecs 0` unless `BUILD_ORIG` is set, which Packman uses, so official openSUSE builds are stripped [V, mirror]: https://github.com/bmwiedemann/openSUSE/blob/master/packages/m/Mesa/Mesa.spec. A forum thread claims Packman will be discontinued from 2027-01-01 [S, title only, unverified]: https://forums.opensuse.org/t/packman-discontinued-from-jan-1st-2027-but-heres-your-chance/195731
- **Debian, Ubuntu, Arch.** These build with `-Dvideo-codecs=all`, so the codecs are enabled [V]: https://salsa.debian.org/xorg-team/lib/mesa/-/blob/debian-unstable/debian/rules, https://git.launchpad.net/ubuntu/+source/mesa/tree/debian/rules, https://gitlab.archlinux.org/archlinux/packaging/packages/mesa/-/blob/main/PKGBUILD
- **Scope.** Intel VA-API on Linux normally goes through `intel-media-driver`, not Mesa, but ANV's Vulkan Video *is* Mesa and so is affected [U for packaging details]. NVIDIA's proprietary driver is unaffected [S].

### 2.2 Flathub GL runtime (`org.freedesktop.Platform.GL.default`)

- **Two Mesa builds.** freedesktop-sdk builds Mesa twice [V]:
  - `extensions/mesa/mesa.bst` uses `video_codecs: all_free` and is published as `GL.default//26.08`.
  - `extensions/mesa/mesa-extra.bst` uses **`video_codecs: all`** and is published as `GL.default//26.08-extra`, with metainfo "Mesa (Extra) … includes extra video codecs".

  Sources: https://gitlab.com/freedesktop-sdk/freedesktop-sdk/-/blob/release/26.08/elements/extensions/mesa/mesa.bst, …/mesa-extra.bst, …/mesa-extra-metainfo.bst, …/elements/flatpak-images/mesa-extra.bst, and `include/repo_branches.yml` (`freedesktop-sdk-flatpak-branch-extra: '26.08-extra'`). The switch to "all" codecs was MR !18160 (2024-03-03) [V]: https://gitlab.com/freedesktop-sdk/freedesktop-sdk/-/merge_requests/18160
- **Platform metadata.** The Platform lists `Extension org.freedesktop.Platform.GL: versions "26.08;26.08-extra;1.4"`, `download-if active-gl-driver` [V]: https://gitlab.com/freedesktop-sdk/freedesktop-sdk/-/blob/release/26.08/elements/flatpak-images/platform.bst. The CI publishes both refs to Flathub [V, `.gitlab-ci.yml` `publish_flatpak` keeps `org.freedesktop.Platform*` refs].
- **On this Fedora 45 machine [L]:**
  - Both `GL.default 26.08` and `GL.default 26.08-extra` are installed from flathub, plus `codecs-extra 26.08-extra`.
  - Inside `org.gnome.Platform//51`, the mounted `/usr/lib/x86_64-linux-gnu/GL/default` is **"Mesa (Extra)" with "extra video codecs"**, and `codecs-extra` provides `libavcodec.so.62`.
  - **Answer:** yes, a Flatpak app on Fedora with stock host Mesa gets H.264/HEVC hardware decode and encode via VA-API and Vulkan Video from the Flathub runtime's Mesa Extra. That the Extra build wins over the plain build is observed, not documented. I infer from flatpak's bind order that the lower-priority (`priority: -10`) extension is mounted last [U]. Re-check per runtime branch.
- **Users can opt out.** `flatpak mask` blocks the extra refs [S]. The app should detect missing codecs at runtime and fall back.
- **FFmpeg in the runtime.** Since 25.08, `ffmpeg-full` and `openh264` were replaced by `org.freedesktop.Platform.codecs-extra`. It is **auto-installed** with the runtime and includes libx264, libx265 and NVENC [V]: https://discourse.flathub.org/t/freedesktop-sdk-25-08-0-released/10399. The 26.08 runtime tracks FFmpeg 8.1.x (n8.1.3) and Mesa 26.2.5 as of 26.08.4 (2026-10-26) [V]: https://gitlab.com/freedesktop-sdk/freedesktop-sdk/-/blob/release/26.08/NEWS.yml
- **NVIDIA in Flatpak.** NVIDIA users get `GL.nvidia-<ver>` extensions that match the host driver [U].

---

## 3. FFmpeg, alternatives, licenses, Rust bindings

### 3.1 FFmpeg versions [V]

Latest releases are **9.1 "Gauss" (2026-11-20)** and 9.0.3 "Lei" (2026-11-28; 9.0 branch cut 2026-06-26, libavcodec 63) [V]: https://ffmpeg.org/download.html, https://ffmpeg.org/index.html#news. Vulkan- and HW-related Changelog entries [V]: https://github.com/FFmpeg/FFmpeg/blob/master/Changelog

| Release | Vulkan and hardware entries |
|---|---|
| 6.1 | Vulkan decode hwaccel (H.264, HEVC, AV1) |
| 7.0 | D3D12VA decode (H.264, HEVC, VP9, AV1, MPEG-2, VC-1) |
| **7.1** (2024-09-30) | **Vulkan H.264 and H.265 encoders**; D3D12VA HEVC encoder |
| **8.0** (2025-08-22) | **VP9 Vulkan hwaccel, AV1 Vulkan encoder**; Vulkan compute FFv1 and ProRes RAW |
| 8.1 (2026-03-16) | **D3D12 H.264 and AV1 encoders**; ProRes Vulkan encode and decode; swscale Vulkan |
| 9.0 | APV Vulkan hwaccel, `v360_vulkan`, AMF frame-rate converter, AMF memory mapping; removed pre-11.1 NVENC SDK support |
| 9.1 | APV Vulkan encoder, `fruc_vulkan` (NVIDIA optical-flow interpolation), `vqe_amf`; much improved native **AAC encoder**; D3D12 DirectML zero-copy for the ONNX Runtime DNN backend |
| next (unreleased) | Derive an AMF hwdevice from a Vulkan hwdevice |

Host check [L]: FFmpeg 9.0.2 on Fedora 45 (RPM Fusion) lists `h264_vulkan`, `hevc_vulkan`, `av1_vulkan`, `*_vaapi`, `*_amf`, `*_nvenc` and `*_qsv`.

### 3.2 Zero-copy interop with the app's own Vulkan device [V]

From `libavutil/hwcontext_vulkan.h` (release/9.1): https://github.com/FFmpeg/FFmpeg/blob/release/9.1/libavutil/hwcontext_vulkan.h

- **`AVVulkanDeviceContext`.** All fields "can be set before init". You can **supply your own** instance, physical device, device, enabled extensions, queue families (`qf[]` with `video_caps`) and `lock_queue`/`unlock_queue` callbacks. You must provide the lock if wgpu and FFmpeg submit to the same queue.
- **`AVVkFrame`.** It exposes `VkImage img[]`, `VkDeviceMemory mem[]`, tiling, `layout[]`/`access[]` (updated after every barrier), and **timeline semaphores `sem[]` and `sem_value[]`**. Clients "must wait on this value … and increment it when signalling". This is the synchronisation contract for handing frames to your compositor.
- **Frames context.** `AVVulkanFramesContext` can force `VK_IMAGE_TILING_DRM_FORMAT_MODIFIER_EXT`, giving dmabuf-backed frames for export to the Wayland compositor or GTK, and offers `lock_frame`/`unlock_frame`.
- **Pipeline sketch** [U for the assembly; each piece V]:
  1. Create the device with `wgpu_hal::vulkan::Adapter::open_with_callback`, adding the video queues and extensions.
  2. Fill `AVVulkanDeviceContext` from that device.
  3. Decode.
  4. Wrap `AVVkFrame.img[0]` with `wgpu_hal::vulkan::Device::texture_from_raw`, then `create_texture_from_hal(..., initial_state)`.
  5. Add the frame's timeline semaphore with `vulkan::Queue::add_wait_semaphore`, available since wgpu 30.

### 3.3 Alternatives to Vulkan Video

- **Linux VA-API.** In FFmpeg via `*_vaapi` decode and encode. Export a VA surface as a dmabuf and import it into Vulkan or wgpu (`texture_from_dmabuf_fd`, wgpu 30 [V]). It is subject to the same Mesa patent stripping (§2). For a no-FFmpeg path, `cros-codecs` (BSD-3, ChromeOS) gives VA-API decode for H.264, H.265, VP8, VP9 and AV1, and VA-API encode for H.264, VP9 and AV1, all in Rust [V]: https://crates.io/crates/cros-codecs
- **Windows D3D11VA/D3D12VA.** D3D12VA decode since FFmpeg 7.0; D3D12 encode for HEVC (7.1) and H.264/AV1 (8.1) [V, Changelog]. It is vendor-neutral, including Intel. Use it as the Windows fallback, and pair it with the wgpu DX12 backend, or import into Vulkan via shared handles (wgpu unreleased: `texture_from_shared_handle` with `D3D12_RESOURCE`) [V, wgpu CHANGELOG "Unreleased"].
- **AMF** (AMD, Windows; Linux via Vulkan) and **NVENC/NVDEC** (NVIDIA). In FFmpeg via MIT-licensed headers (`nv-codec-headers`, AMF headers). Both are allowed in an **LGPL** FFmpeg build. They give the most mature rate control and B-frames for final export [U for quality claims]. Shotcut's and Kdenlive's Flathub manifests build FFmpeg with `--enable-amf`, `--enable-nvenc` and `--enable-vaapi` [V]: https://github.com/flathub/org.kde.kdenlive, https://github.com/flathub/org.shotcut.Shotcut

### 3.4 FFmpeg license [V]

FFmpeg is **LGPL-2.1-or-later**. Optional parts are GPL, and if they are used, "the GPL applies to all of FFmpeg". It is not available under any other terms. The compliance checklist: build **without `--enable-gpl` and `--enable-nonfree`**, **dynamically link**, ship the matching source, and so on: https://ffmpeg.org/legal.html

Consequence: no libx264 or libx265 (both GPL). Use the HW encoders, SVT-AV1, libaom or libvpx (BSD) and libopus (BSD) [U for each library's license, which is well known].

### 3.5 Rust FFmpeg bindings (crates.io API) [V]

| Crate | Latest | License | Notes |
|---|---|---|---|
| `ffmpeg-next` / `ffmpeg-sys-next` | 9.1.0 / 9.1.1 (2026-11-11) | **WTFPL** | README: "**maintenance-only mode**"; new FFmpeg APIs need outside PRs (https://github.com/zmwangx/rust-ffmpeg). The safe API does not wrap Vulkan hwcontext; use `-sys` for `AVVkFrame` [U] |
| `ffmpeg-the-third` / `-sys-the-third` | 6.0.0+ffmpeg-9.0 (2026-08-09) | WTFPL | Maintained fork |
| `rsmpeg` | 0.18.0+ffmpeg.8.0 (2025-08-24) | MIT | Repo last pushed 2025-08-24; no FFmpeg 9 yet |
| `rusty_ffmpeg` | 0.17.0+ffmpeg.8.1 (2026-04-10) | MIT | Raw bindings (CCExtractor) |
| `ffmpeg-sidecar` | 2.7.1 (2026-11-27) | MIT | Drives the CLI as a subprocess; no zero-copy |
| `video-rs` | 0.13.0 (2026-11-20) | MIT/Apache | High-level wrapper over ffmpeg-next |

### 3.6 Pure-Rust or permissive media stack: is "no LGPL" realistic?

| Need | Permissive options (crates.io) [V unless marked] | Gap |
|---|---|---|
| MP4 demux/mux | `shiguredo_mp4` (Apache-2.0, 2026.5.0; zero-dep sans-I/O mux/demux incl. fMP4; AAC, Opus, FLAC, VP8, VP9, AV1, H.264/H.265 [U for the full list]); `mp4-atom` 0.17.1 (MIT/Apache, low-level box read/write); `muxide` 0.5.0 (MIT/Apache, muxer); `re_mp4` 0.6.0 (MIT, demux, from Rerun); `mp4` 0.14.0 (MIT, stale since 2023) | `mp4parse` is MPL-2.0 |
| MKV/WebM | `matroska-demuxer` 0.8.1 (Zlib/MIT/Apache, demux); `webm-iterable` 0.7.1 (MIT, EBML read/write) | No mature pure-Rust *muxer* with cues and seeking [U]; `webm` crate (libwebm wrapper) is MPL-2.0 |
| Opus | `opus` 0.4.0 (binds libopus, BSD-3); `opus-rs` 0.1.42 (BSD-3, pure-Rust port of libopus 1.6, new, low adoption) | - |
| AAC decode | - | `symphonia` 0.6.1 is **MPL-2.0**; `fdk-aac` uses the Fraunhofer FDK license (non-standard). **No permissive AAC decoder** found [U] |
| AAC encode | OS encoders, e.g. Windows Media Foundation [U] | **No permissive cross-platform AAC encoder**; FFmpeg's native AAC encoder is LGPL (much improved in 9.1 [V]) |
| SW video fallback | `dav1d` 0.12.1 (MIT bindings; libdav1d BSD-2); `rav1d` 1.1.0 (BSD-2); `rav1e` 0.8.1 (BSD-2); `openh264` 0.9.10 (BSD-2; Cisco's binary carries the patent licence [U]) | **No permissive HEVC software decoder** (libde265 is LGPL [U]) |
| HW video without FFmpeg | `gpu-video` 0.5.0 (MIT, renamed from `vk-video`, from Software Mansion/smelter): Vulkan Video **H.264 decode and encode, H.265 encode; AV1 in progress**; NV12 planes as wgpu textures, no FFmpeg (https://crates.io/crates/gpu-video); `cros-codecs` (VA-API, Linux only) | No HEVC/AV1/VP9 decode yet; no Windows D3D path |

**Verdict:** a no-LGPL stack is feasible only for a narrow set: MP4/WebM, AV1/H.264(/H.265) via Vulkan Video, and Opus audio. It would mean writing or maturing bitstream parsers, an MKV muxer and the AAC handling yourself. Users will import AAC-in-MP4 phone footage, so AAC decode is unavoidable, and MPL-2.0 symphonia is the least-copyleft option. **Recommendation: grant an LGPL exception for a dynamically linked FFmpeg, and an MPL-2.0 exception if symphonia is used anywhere.** [U, judgment]

---

## 4. GPU compositing in Rust

### 4.1 Versions [V crates.io]

- `wgpu` **30.0.2** (2026-11-12; 30.0.0 2026-07-01)
- `ash` 0.38.0+1.3.281 (2024-04-01, still the latest release)
- `vulkano` 0.35.2 (2025-08-16)
- `vulkanalia` 0.35.0 (2026-02-15)
- `gpu-allocator` 0.28.0

### 4.2 What wgpu 30 can import (CHANGELOG and source) [V]

Sources: https://github.com/gfx-rs/wgpu/blob/trunk/CHANGELOG.md and `wgpu-hal/src/vulkan/{device,adapter}.rs` @ v30.0.2.

- **Vulkan, your own device:** `vulkan::Adapter::device_from_raw` and `open_with_callback`. The callback can add extensions and queue families, which is how you get video queues into wgpu's device. `gpu-video` does this.
- **Vulkan, raw `VkImage`:** `vulkan::Device::texture_from_raw`, then `Device::create_texture_from_hal(hal_tex, &desc, initial_state)`. The explicit `initial_state` is new in **v30.0.0**, added specifically because "zero-copy hardware-decoded video imports" were being discarded.
- **dmabuf:** `vulkan::Device::texture_from_dmabuf_fd()` (v30.0.0). GLES dmabuf import is unreleased.
- **D3D on Vulkan:** `texture_from_d3d11_shared_handle` in 30.0.2, renamed in *Unreleased* to `texture_from_shared_handle` with `D3D12_RESOURCE` support.
- **External semaphores:** `vulkan::Queue::add_wait_semaphore`/`remove_wait_semaphore` (v30.0.0) wait on CUDA, D3D12 or another API without a CPU block. Use this for FFmpeg's timeline semaphores.
- **Queue ownership:** `hal::TextureBarrier` queue-family ownership transfer for externally owned images (Unreleased).
- **DX12:** `dx12::Texture::with_plane_slice` wraps one plane of an `NV12` DXGI resource (v30.0.0).

### 4.3 YCbCr and multi-planar formats [V]

- **`TEXTURE_FORMAT_NV12` and `TEXTURE_FORMAT_P010` features:** supported on **DX12 and Vulkan** (Metal added in Unreleased). Sample plane views (`R8`/`RG8` and `R16`/`RG16`) and convert YUV→RGB in WGSL yourself [V: wgpu-types/src/features.rs @ v30.0.2]. wgpu does not use `VkSamplerYcbcrConversion` [U].
- **Plane copies:** single-plane copies from NV12/P010 since v30 [V].
- **`Features::EXTERNAL_TEXTURE`** (WebGPU `GPUExternalTexture`, WGSL `texture_external`): v27.0.0 (2025-10-01), currently **DX12 and Metal only, not Vulkan** [V].

### 4.4 Backend on Windows [V]

- **Selection order.** Default features include `vulkan` and `dx12` on Windows (wgpu/Cargo.toml). `wgpu-core` adds HAL instances in the order **Vulkan, Metal, DX12, GLES** ("ordering … implies prioritization"), and `request_adapter` only re-sorts by device type for a `PowerPreference`. So **with AMD or NVIDIA Vulkan drivers installed, the default adapter is Vulkan, not DX12**. Force DX12 with `Backends::DX12` [V: wgpu-core/src/instance.rs @ v30.0.2].
- **Frame pacing.** wgpu 27 added a workaround for poor Fifo pacing on AMD/NVIDIA Windows Vulkan, where drivers implicitly use DXGI. Unreleased wgpu adds an opt-in **DXGI swapchain for the Vulkan backend** [V, CHANGELOG].

### 4.5 Recommendation [U, judgment]

Use **wgpu 30 (Vulkan backend on both OSes)** for compositing, effects and text, with a thin `ash`/wgpu-hal layer for device creation and import. Go to raw `ash` only for the video-queue plumbing. vulkano 0.35 has no Vulkan Video wrappers and a smaller ecosystem [U]. Pin `wgpu` to whatever the GUI toolkit uses: iced master and Slint 1.19 are on wgpu 30 [V].

---

## 5. Rust GUI toolkits

Versions are from the crates.io API [V].

| Toolkit | Version (date) | Wayland-native | Windows | Zero-copy video from your own Vulkan/wgpu device | A11y | IME | License | Media apps using it |
|---|---|---|---|---|---|---|---|---|
| **gtk4-rs** (+libadwaita-rs) | gtk4 0.11.5 (2026-09-20); GTK **4.24.0** (2026-09-11); libadwaita-rs 0.9.2 | **Best in class**; graphics offload to subsurfaces | D3D11/**D3D12 + DirectComposition** since 4.19.2/4.20 [V]; still second-tier [U] | Export `VkImage` as dmabuf → **`GdkDmabufTextureBuilder`** (4.14) → `GtkGraphicsOffload` (4.14) for direct scanout. Windows: **D3D12 texture API** (4.19.2/4.20) [V GTK NEWS] | AT-SPI on Linux; **AccessKit backend** (4.17.2+) on Windows/macOS [V] | Yes (IBus / text-input-v3) [U] | **LGPL-2.1+** (bindings MIT) | Showtime (offload bug #7922 in GTK NEWS [V]); Clapper, Video Trimmer, Kooha, Snapshot [U] |
| **iced** | **0.14.0** (2025-12-07); master 0.15.0-dev on **wgpu 30** + winit fork [V] | Yes, via winit (`wayland` feature in 0.14) [V] | Good (winit) [U] | **`iced_wgpu::Engine::new(adapter, device, queue, …)`** takes *your* device [V docs.rs]; `shader` widget + `shader::Pipeline` give direct wgpu rendering [V CHANGELOG] | **None released**; AccessKit PR #3111 still a draft (2025-11) [V]; COSMIC's fork has a11y [U] | **Yes, since 0.14** (input method, preedit) [V] | **MIT** | COSMIC desktop apps (libcosmic is an iced fork) [U] |
| **Slint** | **1.19.1** (2026-11-24) [V] | Yes (winit); Wayland fixes in 1.18/1.19 [V] | Good; FemtoVG-WGPU `require_d3d()`/`require_vulkan()` [V] | **`slint::wgpu_30::WGPUConfiguration::Manual{instance, adapter, device, queue}`** + `Image::try_from(wgpu::Texture)` / `to_wgpu_30_texture` (feature `unstable-wgpu-30`, may change with each wgpu major) [V docs.rs] | Yes (accessible-* properties, tree on all platforms) [V CHANGELOG] | Yes [V] | **GPL-3.0-only OR Slint Royalty-free 2.0 OR commercial**. RF 2.0: desktop/mobile/web only, **attribution required** (AboutSlint widget or web badge), **no embedded**, **no "Application that exposes the APIs"** of Slint [V LICENSES/LicenseRef-Slint-Royalty-free-2.0.md] | None major found [U] |
| **egui/eframe** | **0.37.0** (2026-10-15) | Yes (winit) | Good | `egui_wgpu::WgpuSetup::Existing` (your device) + `Renderer::register_native_texture` [V docs.rs] | AccessKit [U for maturity] | Yes [U] | MIT/Apache-2.0 | Rerun viewer, which plays video using `re_mp4` [U] |
| **Qt via cxx-qt** | cxx-qt **0.10.0** (2026-08-24) [V] | Yes (Qt Wayland) | **Best** | `QNativeInterface::QSGVulkanTexture::fromNative(VkImage, layout, window, size)` (2D RGBA only; must run on the render thread) [S Qt docs]; adopt your own device via `QQuickGraphicsDevice` [U] | Mature [U] | Mature [U] | Qt **LGPL-3.0**/GPL/commercial; cxx-qt MIT/Apache | **Kdenlive, Shotcut** (Flathub manifests use the KDE/Qt runtime [V]), OBS, Olive; **Gyroflow** is Rust + Qt [U] |
| **Dioxus Native / Blitz** | dioxus 0.7.10 stable, 0.8.0-alpha.4 (2026-11-27); blitz 0.3.0-beta.6 [V] | Yes (winit) [U] | OK [U] | `CustomPaintSource` via `use_wgpu` [S docs.rs] | Partial (AccessKit in Blitz) [U] | [U] | MIT/Apache | - |
| **Xilem/Masonry** | 0.4.0 (2025-10-29) [V] | Yes [U] | [U] | Vello-based; no stable external-texture API known [U] | AccessKit by design [U] | [U] | Apache-2.0 | Experimental |
| **Makepad** | makepad-widgets 1.0.0 (2025-05-13) [V] | Yes [U] | Yes [U] | Own renderer and shader DSL [U] | Weak [U] | [U] | MIT/Apache | - |
| **Freya** | 0.5.4 stable, 0.6.0-alpha.3 (2026-11-29) [V] | Yes (winit) [U] | [U] | Skia; no wgpu import known [U] | AccessKit [U] | [U] | MIT | - |

**Recommendation [U, judgment]:**

- **iced (MIT)** is the only option that is permissive, wgpu-native, Wayland-native, has IME, and takes your own device for zero-copy. Its risks:
  - Accessibility is unreleased.
  - It is pre-1.0 and has breaking releases. 0.14 is on wgpu 27, so plan to track master, which is on wgpu 30.
  - You will build most editor widgets yourself: timeline, scrubbing and waveform, most likely as `shader`/`canvas` widgets.
- **Slint** suits you better if accessibility at launch matters more than license purity, but it needs an exception for its RF license. Note its "no exposing APIs" clause if you plan a plugin SDK.
- **Qt** is the most proven for video editors, but brings C++, LGPL-3.0 and a heavier toolchain.
- **GTK4** gives the best Wayland power path (offload, direct scanout) but has weaker Windows support and is LGPL.

---

## 6. On-device AI (AMD + NVIDIA, Linux + Windows)

### 6.1 whisper.cpp [V]

- **Release and backends.** Latest **v1.9.6 (2026-11-23)**, MIT. Backends include CUDA, **Vulkan** (`-DGGML_VULKAN=1`), HIP/ROCm, OpenVINO, Metal and others: https://github.com/ggml-org/whisper.cpp (README, releases).
- **Vulkan tuning.** The Vulkan backend gets heavy ongoing tuning: Strix Halo mat-vec tuning in v1.9.4, RDNA3/4 split-K and int8 coopmat, and re-enabled large coopmat on AMD proprietary driver 26.10.1+.
- **Prebuilt binaries.** Windows ships CPU and CUDA builds; Vulkan is not prebuilt for Windows in the release assets.
- **Precedent.** Shotcut's Flathub build compiles whisper.cpp with **`GGML_VULKAN=1`** [V].
- **Performance.** The one third-party whisper.cpp benchmark on Strix Halo (gfx1151) ran an 11-second clip: **ROCm 7.2 HIP 447 ms vs Vulkan RADV 548 ms**. ROCm 6.x builds hung. Single run [S]: https://whylucian.github.io/softab/docker/audio-pipeline/BENCHMARKS.html. I found no CUDA-vs-Vulkan number for whisper; CUDA is generally fastest on NVIDIA [U].
- **Recommendation:** ship the Vulkan backend as the single cross-vendor GPU build, and offer CUDA as an optional add-on [U].
- **Rust binding.** `whisper-rs` 0.16.0 (2026-03-12), **Unlicense** [V crates.io].

### 6.2 ONNX Runtime [V]

- **Versions.** Latest **1.32.0** (PyPI, 2026-11-13). `onnxruntime-directml` last shipped at **1.24.4 (2026-03-17)**. `onnxruntime-rocm` last shipped at 1.22.2 [V PyPI].
- **DirectML.** "**DirectML is in sustained engineering**", and the docs point to WinML instead: https://onnxruntime.ai/docs/execution-providers/DirectML-ExecutionProvider.html
- **ROCm EP.** "**removed since 1.23**". ROCm 7.0 is the last AMD release with it, and the docs say to migrate to MIGraphX: https://onnxruntime.ai/docs/execution-providers/ROCm-ExecutionProvider.html. MIGraphX EP is still published (`onnxruntime-migraphx` 1.27.1, 2026-07-12).
- **WebGPU EP.** It is a **plugin EP** (`onnxruntime-ep-webgpu`) on Dawn, using **D3D12 or Vulkan on Windows and Vulkan on Linux**, and is cross-vendor without vendor SDKs: https://onnxruntime.ai/docs/execution-providers/WebGPU-ExecutionProvider.html
- **Windows ML** (ORT maintained by the Windows team; `onnxruntime-windowsml` 1.30.1, 2026-11-13):
  - **Included EPs:** CPU, **DirectML (legacy)**, Windows ML CG EP (experimental).
  - **Downloadable EPs** (Windows 11 **24H2+**): **AMD GPU EP** (`AMDGPUExecutionProvider`), **NvTensorRtRtx**, OpenVINO, QNN, VitisAI, WebGPU (experimental), **MIGraphX (deprecated)**.
  - **Windows 10** gets only CPU and DirectML.
  - Sources: https://learn.microsoft.com/en-us/windows/ai/new-windows-ml/supported-execution-providers, https://learn.microsoft.com/en-us/windows/ai/new-windows-ml/overview
- **`ort` crate:** **2.0.0-rc.15 (2026-10-19)**; rc.14 updated to **ONNX Runtime 1.31.0**. It has Cargo features for `cuda`, `tensorrt`, `directml`, `migraphx`, `rocm`, `webgpu`, `nvrtx`, `openvino`, `vitis`, `qnn` and more, plus alternative backends `ort-tract` and `ort-candle`. License MIT/Apache [V]: https://github.com/pykeio/ort
- **Observation.** `github.com/microsoft/onnxruntime` returned HTTP 404 (API and web) on 2026-11-30. I could not determine whether it was renamed or moved [V observation, cause U].
- **Suggested matrix [U]:**
  - Linux: CUDA/TensorRT-RTX on NVIDIA; MIGraphX or WebGPU on AMD.
  - Windows: Windows ML with vendor EPs on Win11 24H2+, and DirectML as the Windows 10 fallback.
  - Cross-vendor fallback everywhere: WebGPU EP.

### 6.3 LiteRT

- **Release:** `ai-edge-litert` 2.4.1 (PyPI, 2026-11-26), Apache-2.0 repo [V].
- **Desktop GPU:** via **WebGPU (Vulkan on Linux, D3D on Windows)**. The **GPU accelerator is not open source**; prebuilt binaries are downloaded separately for C++ [S]: https://developers.google.com/edge/litert/next/gpu
- **Licensing:** the closed binary is a licensing and audit concern.

### 6.4 Translation runtimes [V]

- **bergamot-translator** (Mozilla/browsermt): **MPL-2.0**, last push **2024-05-12**, so effectively stagnant: https://github.com/browsermt/bergamot-translator
- **Marian NMT:** **MIT**: https://github.com/marian-nmt/marian-dev/blob/master/LICENSE.md
- **CTranslate2:** **MIT**, 4.9.1 (2026-11-22): https://github.com/OpenNMT/CTranslate2. Rust binding `ct2rs` 0.11.3 (MIT, 2026-11-23). Its GPU path is CUDA only, with no ROCm or Vulkan [U].
- **Models:** check model licenses separately, for example OPUS-MT CC-BY-4.0 [U].

---

## 7. Packaging

### 7.1 Flatpak / Flathub

- **General rules.** Builds come from source with **no network access during build**; the linter flags `manifest-toplevel-build-network-access` and `module-*-build-network-access` [V]: https://docs.flathub.org/docs/for-app-authors/linter. Rust crates must therefore be vendored, typically with `flatpak-cargo-generator` [U].
- **Licensing.** Content must be legally redistributable and its license declared correctly in metainfo [V]: https://docs.flathub.org/docs/for-app-authors/requirements
- **Option A: use runtime codecs.** With runtime 25.08+, `codecs-extra` is auto-installed and you must *not* add the old `ffmpeg-full` extension. The 32-bit variant needs an explicit `add-extensions` stanza [V]: https://discourse.flathub.org/t/freedesktop-sdk-25-08-0-released/10399. The catch: that FFmpeg is the runtime's build, with libx264 and libx265 (GPL) enabled, and its version and API come from the runtime (8.1.x on 26.08, not 9.x) [V NEWS]. Its exact `configure` flags are unverified [U].
- **Option B: bundle your own FFmpeg** as a manifest module. This is common practice: Kdenlive and Shotcut build FFmpeg from source with AMF, NVENC and VAAPI (and `--enable-gpl`), and Shotcut also builds whisper.cpp with Vulkan [V]: https://github.com/flathub/org.kde.kdenlive, https://github.com/flathub/org.shotcut.Shotcut. For this project, use an LGPL-only build (no `--enable-gpl`) of FFmpeg 9.x as shared libraries under `/app/lib`. Flathub publishes the corresponding sources ("Rebuilding a Flatpak from published sources" [V, docs nav]), which helps with LGPL source obligations [U, get legal review].
- **Hardware access.** The Vulkan Video and VA-API drivers come from the runtime's GL extension. Mesa Extra is used where installed (§2.2). Your FFmpeg must be built against the runtime's libva and Vulkan headers [U].

### 7.2 Windows

- **Microsoft Store:**
  - **MSIX:** Microsoft re-signs MSIX after certification, so you need no certificate of your own.
  - **MSI/EXE:** You can submit an MSI/EXE installer but must Authenticode-sign it with a CA-trusted certificate. It must support silent install, be hosted on your own CDN, and stay unchanged after submission.
  - **Signing outside the Store:** Azure Artifact Signing costs about $10/month; SignPath Foundation offers free signing for qualifying OSS.
  - Sources [S]: https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/code-signing-options, https://learn.microsoft.com/en-us/windows/apps/publish/publish-your-app/msi/create-app-submission
- **MSIX from a Rust app:** Microsoft's **winapp CLI** (public preview) packages any EXE as MSIX and has a Rust guide [S]: https://learn.microsoft.com/en-us/windows/apps/dev-tools/winapp-cli
- **WiX:** **v7.0.1 (2026-10-26)** under **MS-RL**. Since v6, binary releases also carry the **Open Source Maintenance Fee EULA**: organisations using it for revenue-generating work with gross revenue ≥ **US$10,000/year** owe a monthly fee, unless they build WiX from source or get it elsewhere [V]: https://github.com/wixtoolset/wix/blob/main/OSMFEULA.txt
- **Rust packaging tools:**
  - `cargo-wix`: Apache-2.0, last pushed 2026-07 [V].
  - `cargo-packager`: Apache-2.0, last pushed 2026-11-27; produces NSIS, WiX/MSI and other formats [V license, U formats].
  - NSIS: zlib-style license [U].
- **Runtime dependencies to ship:**
  - FFmpeg DLLs (LGPL, dynamic).
  - The Vulkan loader, which comes with the GPU drivers.
  - Optionally `DirectML.dll`, if you are not using Windows ML [U].

---

## 8. License implications: what needs an exception

| Component | License | Under the permissive-only policy |
|---|---|---|
| FFmpeg (libav*) | LGPL-2.1+ (GPL if `--enable-gpl`) | **LGPL exception**; dynamic link, no gpl/nonfree, no x264/x265 |
| GTK4 / libadwaita / GStreamer (if chosen) | LGPL-2.1+ | **LGPL exception** |
| Qt (if chosen) | LGPL-3.0 / GPL / commercial | **LGPL-3.0 exception** (LGPLv3 anti-tivoization and relinking duties) |
| Slint (if chosen) | GPL-3.0 / **Slint RF 2.0 (proprietary, attribution)** / commercial | **Custom-license exception** (not LGPL); attribution UI; no exposing Slint APIs |
| symphonia, mp4parse, `webm` crate, bergamot-translator | MPL-2.0 | **MPL exception** (file-level copyleft) |
| ffmpeg-next / -sys-next / -the-third | WTFPL | Permissive but **not on the allowlist** (or use `rusty_ffmpeg`/`rsmpeg`, MIT) |
| whisper-rs | Unlicense | Permissive, **not on the allowlist** |
| fdk-aac | Fraunhofer FDK license | Avoid |
| LiteRT GPU accelerator | Closed binary [S] | Proprietary redistribution terms |
| CUDA / TensorRT-RTX / Windows ML EPs / DirectML | Vendor EULAs / OS components | Not OSS deps; check redistribution terms or rely on OS/driver install [U] |
| WiX binaries | MS-RL + OSMF fee | Build-tool policy question, not a runtime dep |
| iced, egui, wgpu, ash, vulkanalia, ort, whisper.cpp, CTranslate2, Marian, gpu-video, cros-codecs, dav1d/rav1e, libopus, shiguredo_mp4, mp4-atom, matroska-demuxer | MIT / Apache-2.0 / BSD / Zlib | OK |

---

## 9. Things to verify on real hardware

1. Vulkan encode extensions and caps (B-frames, rate-control modes, 10-bit) exposed on **Windows Adrenalin for Strix Halo** and on RDNA2. Use `vulkaninfo` and `VkVideoEncodeCapabilitiesKHR`.
2. Whether `GL.default//<ver>-extra` is auto-installed on a fresh Fedora Flatpak setup, and is the active driver, for each new runtime branch. On this machine it is [L].
3. End-to-end FFmpeg 9.x Vulkan decode → wgpu 30 import → `av1_vulkan`/`hevc_vulkan` encode on RADV 26.2/26.3 and NVIDIA 595.x. Check timeline-semaphore and queue locking.
4. iced master (wgpu 30) together with an app-created device that has video queues (`Engine::new`), on KDE Plasma Wayland.
5. Intel Windows Vulkan Video encode status. Assume D3D12 until it is shown to work.

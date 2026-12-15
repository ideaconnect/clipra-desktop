# 0006 - Linux first, support tiers, Flathub and GitHub Releases

Status: accepted, 2026-11-30

## Context

The developer's machines are both AMD on Linux: the reference machine (Ryzen AI Max with Radeon 8060S, "Strix Halo", Fedora 45, KDE Plasma on Wayland, Mesa 26.2 from RPM Fusion) and a weaker machine ("Suseł": Ryzen 5 7640HS with Radeon 760M, Ubuntu 26.10, Mesa 26.2). There is no NVIDIA card and no Windows test machine yet.

## Decision

### Platforms and tiers

1. **v1 is released for Linux only**, x86_64, Wayland-native (X11 through XWayland is not a goal).
2. Code written in v1 must not prevent Windows 10 22H2 and 11 or NVIDIA support: OS-specific code lives only in `clipra-platform`, GPU capabilities are queried at run time, and CI builds the workspace and runs the GPU-free tests on Windows. Testing and tuning on Windows and NVIDIA come after v1.
3. **Supported:** AMD RDNA2 or newer (Radeon RX 6000, 7000, 9000; Ryzen 6000 or newer APUs with 680M, 760M, 780M, 880M, 890M, 8060S), Mesa 25.2 or newer with the video codecs enabled (the Flatpak provides them), Vulkan 1.3, 16 GB of RAM.
4. **Expected to work, untested** (labelled so in the docs): NVIDIA Turing (GTX 16, RTX 20) or newer with the proprietary driver, Intel Arc and Xe. They use the same Vulkan path. NVIDIA becomes supported once an NVIDIA card is part of the test set.
5. Below RDNA2 the app may run but is not supported. Without Vulkan 1.3 it does not start.

### Performance budgets

6. **Reference machine (Strix Halo):** cold start under 1.5 s; a 4K30 project with 3 video layers and 2 effects each previews at 29 fps or more; a 1080p60 project with 6 layers previews in real time; a frame of the new place is on screen less than 150 ms after a seek, without proxies (the frame due may follow; `docs/benchmarks.md`); a 42 s 3-layer 4K30 export to HEVC takes less than 42 s; Whisper base transcribes 42 s in under 3 s; Cutout runs in real time on a 1080p preview.
7. **Minimum machine (Suseł):** cold start under 2 s; a 1080p30 project with 3 video layers and 2 effects each previews at 29 fps or more, with 4K sources decoded in hardware and drawn at 1080p; a frame of the new place on screen less than 250 ms after a seek; a 42 s 3-layer 1080p30 export to HEVC in under 42 s; Whisper base on 42 s in under 10 s; Cutout in real time on a 720p preview. 4K projects are allowed but have no budget.

### Packaging and updates

8. **Flathub** is the main channel: app id `tech.idct.Clipra`, the freedesktop 26.08 runtime, our LGPL FFmpeg as a module, the runtime's "Mesa Extra" GL extension for codecs. Permissions: Wayland, GPU (`--device=dri`), PulseAudio/PipeWire, network (model downloads, update check), read-only home and removable media (`/run/media`, `/media`), read-write `xdg-videos`; anything else through the file chooser portal.
9. **GitHub Releases** for every tag `v1.2.3`: `clipra-<version>-x86_64.tar.gz`, `.rpm`, `.deb`, `SHA256SUMS` and an SPDX SBOM. Each carries our FFmpeg and ONNX Runtime (ADR 0005) in a private library directory (`/usr/lib/clipra`) and the FFmpeg source offer. These builds use the host's Mesa; on stock Fedora that means software decode for H.264 and HEVC, with the notice from ADR 0004. From 1.0.0 (owner, 2026-12-14) the release also carries the Flatpak as a single-file bundle, `clipra-<version>-x86_64.flatpak`, built from the Flathub manifest, for people who install without Flathub; it takes its runtime from Flathub and does not update itself. An AppImage was considered and left out: its runtime links libfuse (LGPL-2.1) statically, which ADR 0002 bans.
10. **Check for updates** works as in Helena (`ideaconnect/helena`, `internal/updatecheck`): Settings, About shows the version and a "Check for updates" button. Only a click starts a request to the GitHub "latest release" API (drafts and pre-releases excluded); the result is "up to date" or "Clipra X is available" with a link to the release page. The Flatpak build adds "Update from your software centre" once Clipra is on Flathub. Until then every Flatpak is item 9's bundle, which adds "To update, install the new .flatpak file from the release page." instead (#243). There is no automatic or background check. This is the second allowed network use, after model downloads.
11. Windows packaging (Microsoft Store MSIX, a signed installer) is decided when the Windows port starts.

## Consequences

- Real-GPU tests (Vulkan Video, budgets) run locally on the reference machine and on the minimum machine before each release; there is no self-hosted GPU runner, because on a public repository pull requests from forks could run code on it.

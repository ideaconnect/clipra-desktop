<p align="center">
  <img src="design/logo/clipra-icon.svg" width="112" alt="The Clipra logo">
</p>

<h1 align="center">Clipra Desktop</h1>

<p align="center">
  <strong>A fast, simple video editor for Linux, with AI that runs on your own computer.</strong><br>
  No account. No upload. No watermark. Free, with no ads and nothing to buy.
</p>

<p align="center">
  <a href="https://github.com/ideaconnect/clipra-desktop/releases/latest"><img src="https://img.shields.io/github/v/release/ideaconnect/clipra-desktop?label=release&color=FFD23F" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-blue" alt="License: Apache 2.0"></a>
  <img src="https://img.shields.io/badge/Linux-Wayland-informational?logo=linux&logoColor=white" alt="Linux on Wayland">
  <img src="https://img.shields.io/badge/GPU-Vulkan%201.3-AC162C?logo=vulkan&logoColor=white" alt="Vulkan 1.3">
  <a href="https://github.com/sponsors/ideaconnect"><img src="https://img.shields.io/badge/sponsor-GitHub%20Sponsors-EA4AAA?logo=githubsponsors&logoColor=white" alt="Sponsor on GitHub"></a>
  <a href="https://buymeacoffee.com/idct"><img src="https://img.shields.io/badge/Buy%20me%20a%20coffee-FFDD00?logo=buymeacoffee&logoColor=black" alt="Buy me a coffee"></a>
</p>

<p align="center">
  <a href="#install">Install</a> ·
  <a href="#see-it-in-action">See it in action</a> ·
  <a href="#features">Features</a> ·
  <a href="#fast-because-it-runs-on-your-gpu">Performance</a> ·
  <a href="#support-clipra">Support Clipra</a> ·
  <a href="https://clipra.idct.tech/desktop">Website</a>
</p>

<p align="center">
  <img src="docs/readme/editor.webp" width="900" alt="Clipra's editor: a Tears of Steel scene with karaoke captions in the preview, the clip inspector, and a timeline with the video, a title and a lower third, music, and English and Polish caption layers">
</p>

## Why Clipra

Making a simple video on Linux too often means picking the lesser evil:

- **Editors that are easy to start with but slow to use.** They decode, preview and export on the CPU, so 4K footage stutters and an export takes longer than the video itself, while their development and hardware support move slowly.
- **Professional suites like DaVinci Resolve.** They are powerful, but they are made for colourists and post-production studios. For a vlog, a talk with captions or a vertical clip for social media, learning one is a bigger job than the video.

Clipra is the editor in between. It is one window that you understand in minutes, and it is built on your GPU from the first line. Vulkan Video decodes your original footage, the GPU draws every layer and effect, and the hardware encoder exports H.264, HEVC or AV1 faster than real time, even on a laptop. The tedious parts are done by AI models that run on your machine: captions, cutting a talk by its words, cleaning up a voice, lifting a person off the background, and turning a 16:9 video into a vertical one.

<img src="docs/readme/onboarding.webp" width="440" align="right" alt="Clipra's first-run screen: No account. No upload. No watermark. Captions and voice cleanup models ready to use offline">

**Your videos stay yours.** Media, transcripts and edits never leave your computer. There is no account, no telemetry and no crash upload, and nothing is watermarked or locked. Clipra goes online only when you ask it to: for the AI models you choose to download, for Cisco's OpenH264 codec if your GPU can't encode H.264, and when you click Check for updates.

**Same projects as on your phone.** Clipra Desktop is the Linux version of [Clipra for Android](https://github.com/ideaconnect/clipra): the same features and the same project files, in a resizable window made for a mouse and a keyboard.

<br clear="right">

## See it in action

Everything below was edited in Clipra 1.0.0 and exported on the GPU, from [Blender's open movies](#credits). The previews are silent; the projects have sound.

<table>
  <tr>
    <td colspan="2" align="center">
      <img src="docs/readme/captions-en-pl.webp" width="880" alt="Tears of Steel with karaoke captions: English from Whisper on the left, the same captions translated into Polish offline on the right"><br>
      <b>Auto captions</b> from Whisper on the GPU, in the karaoke style, and the same captions <b>translated offline</b> into Polish
    </td>
  </tr>
  <tr>
    <td colspan="2" align="center">
      <img src="docs/readme/reframe-anim.webp" width="816" alt="The same scene in 16:9 and in a vertical 9:16 copy whose crop follows the actors"><br>
      <b>Auto-reframe</b> makes a vertical copy for Shorts, Reels and TikTok, with a crop that follows the people
    </td>
  </tr>
  <tr>
    <td align="center" width="50%">
      <img src="docs/readme/cutout-anim.webp" width="440" alt="A man walking over a bridge, then the same shot with him cut out and walking over snowy mountains"><br>
      <b>Cutout</b>: people off their background, no green screen
    </td>
    <td align="center" width="50%">
      <img src="docs/readme/mosaic-anim.webp" width="420" alt="A 2 by 2 mosaic of a fjord, a forest, mountains and a scene from Sintel"><br>
      <b>Mosaic layouts</b>: split the frame into 2, 3, 4 or 9 cells
    </td>
  </tr>
</table>

The Tears of Steel project above has five layers: the video graded with a LUT and cleaned up with AI voice cleanup, a title and a lower third, music that ducks under the speech, and English and Polish captions. Its 16 seconds exported to 1080p HEVC in 1.5 s on a Ryzen AI Max+ 395, and the 24-second Big Buck Bunny cut exported to AV1 in 1.4 s.

## Features

### A real timeline, without the learning curve

- **Any shape:** 9:16, 16:9, 1:1, 4:5, 4:3 and 21:9, or a mosaic of 2, 3, 4 or 9 cells, from HD to 4K at 24 to 60 fps.
- **Layers that take anything:** video, photos, text, captions and sound. Higher layers cover lower ones and every layer plays sound, so picture in picture is just a smaller clip on a higher layer.
- **Editing:** split, trim, ripple and snap. Freeze frames, speed from 0.25× to 4× and speed ramps, keyframes for position, scale, rotation, opacity and masks, and 16 blend modes.
- **Made for the desktop:** panes you can resize, right-click menus and keyboard shortcuts. J, K and L shuttle, I and O trim, S splits and Ctrl+E exports. Projects save as you go, with undo for every step.

<p align="center">
  <img src="docs/readme/home.webp" width="900" alt="Clipra's Home: quick actions, the on-device AI status, recent projects and a New project panel with ratios, layouts, resolutions and frame rates">
</p>

### Captions and Edit by text

- **Auto captions** from Whisper, run on the GPU. Pick a model from Tiny to Large v3 Turbo, in the language spoken, with five styles: Clean, Bold pop, Boxed, Karaoke and Minimal.
- **Offline translation** of captions between English and Polish and between English and German, plus `.srt` files to save and import.
- **Edit by text:** Clipra transcribes what is said, and you edit the video by editing the words. Cut filler words and long pauses in one click, or strike out any word. Every cut closes the gap on every layer.

<p align="center">
  <img src="docs/readme/captions.webp" width="900" alt="The Captions panel: the transcript lines with their times, English and Polish, and the Karaoke style chosen">
</p>
<p align="center">
  <img src="docs/readme/edit-by-text.webp" width="900" alt="Edit by text: the transcript with a long pause marked to cut, and the new length of the video">
</p>

### AI tools that stay on your computer

- **Cutout** lifts people off their background, frame by frame, with no green screen. Behind them goes the layer below, a blur, transparency or a colour. A **chroma key** handles green screens.
- **Auto-reframe** makes a 9:16, 1:1, 4:5 or 16:9 copy of a project, in any ratio but its own, whose crop follows the people or a face. The crop is a path of keyframes that you can still edit.
- **Masks that follow a face**, to blur or pixelate someone, and **Stabilize** for shaky footage.
- **AI voice cleanup** removes wind, traffic and room noise with DeepFilterNet 3, or RNNoise as a light option.
- **Only the models you want:** each is downloaded once, from its official source, pinned and checked with SHA-256, and then works offline. Clipra asks first on a metered connection.

<p align="center">
  <img src="docs/readme/cutout.webp" width="900" alt="The Cutout panel: a person found and placed over a mountain photo on the layer below">
</p>
<p align="center">
  <img src="docs/readme/shorts.webp" width="900" alt="A vertical 9:16 copy made by Auto-reframe, with the crop's keyframes in the inspector">
</p>

### Look and sound

- **24 filters and 24 transitions**, an effect stack on every clip with a strength for each effect, and rectangle and oval masks.
- **Colour grade:** exposure, contrast, saturation, temperature, tint, vignette and HSL, plus LUTs, built in or your own `.cube` files.
- **Text and titles** with 11 effects, animations and templates: Title, Lower third, Subtitle, Callout and End credits.
- **Sound:** loudness normalization to -14, -16 or -23 LUFS, noise reduction, music that ducks under speech, beat markers that cuts snap to, and voiceover recording.

<p align="center">
  <img src="docs/readme/effects.webp" width="900" alt="The Filters panel: a grid of looks and stylized filters, and the clip's effect stack">
</p>
<p align="center">
  <img src="docs/readme/audio.webp" width="900" alt="The Audio tab: loudness normalization to -14 LUFS and AI voice cleanup with DeepFilterNet 3 turned on">
</p>

### Export

- **Always from the original media, on the GPU** with Vulkan Video: H.264, HEVC or AV1 up to 4K at 60 fps. Use a preset quality or your own bitrate from 0.5 to 200 Mbps, with VA-API and software as fallbacks.
- **Keep editing while it exports.** The export renders from a snapshot of the project.
- **Burn in the captions or save them as `.srt`**, and save a cover `.jpg`, the sound as `.m4a` or the timeline as `.otio` next to the video.
- **Proxies only when needed:** Clipra makes them only for what your GPU can't decode in real time.

<p align="center">
  <img src="docs/readme/export.webp" width="900" alt="The Export screen: resolution, frame rate, H.264, HEVC or AV1, quality, captions and the estimated size">
</p>
<p align="center">
  <img src="docs/readme/models.webp" width="900" alt="AI models: Whisper from Tiny to Large v3 Turbo, DeepFilterNet 3, RNNoise and offline translation pairs, with the metered-connection and GPU switches">
</p>

### Open by design

- **Open source** under the Apache License 2.0, with every dependency and its license listed in [docs/third-party.md](docs/third-party.md) and on the app's Open source licenses screen.
- **The same project format as Clipra for Android:** import a project made on the phone and Clipra relinks its media.
- **AI agents can edit with it.** `clipra --mcp` is an MCP server with a tool for each editing feature but a few, acting in the open window or headless ([docs/agents/control.md](docs/agents/control.md) lists the tools and, under "Not covered yet", the few without one).

## Fast, because it runs on your GPU

Each release is measured against its performance budgets on two machines ([docs/benchmarks.md](docs/benchmarks.md)): a Ryzen AI Max+ 395 desktop with Radeon 8060S graphics, and a Ryzen 5 7640HS laptop with Radeon 760M graphics.

| | Ryzen AI Max+ 395 | Ryzen 5 7640HS laptop |
|---|---|---|
| Start to the Home screen | 0.10 s | 0.10 s |
| Preview a 4K30 project with 3 video layers and 2 effects on each | 30 fps | 30 fps |
| Export 42 s of a 3-layer 4K30 project to HEVC | 16.3 s | 41.8 s |
| Export 42 s of a 3-layer 1080p30 project to HEVC | 13.3 s | 21.3 s |
| Auto captions for 42 s of speech, Whisper Base | 0.47 s | 1.01 s |
| AI voice cleanup on 42 s | 0.51 s | 0.71 s |
| Cutout masks of a 1080p30 clip | 320 fps | 287 fps |

## Install

Clipra runs on Linux on x86_64 with Wayland. Download the file for your system from the [latest release](https://github.com/ideaconnect/clipra-desktop/releases/latest):

| Your system | Download | Install it with |
|---|---|---|
| Fedora 45 or newer | `.rpm` | `sudo dnf install ./clipra-*-x86_64.rpm` |
| Ubuntu 26.10 or newer | `.deb` | `sudo apt install ./clipra-*-x86_64.deb` |
| Any distribution with Flatpak | `.flatpak` | `flatpak install --user ./clipra-*-x86_64.flatpak` |
| Anything else | `.tar.gz` | Unpack it and run `./clipra` in its folder |

- **Codecs:** the Flatpak brings Mesa's video codecs with it, so H.264 and HEVC decode on the GPU on every distribution. The `.rpm`, `.deb` and `.tar.gz` use your system's Mesa. On stock Fedora that means H.264 and HEVC decode in software, and Clipra tells you so on its first start.
- **Checksums:** every release has `SHA256SUMS`, a software bill of materials and the source of the FFmpeg it ships.
- **Updates of the `.flatpak`:** it does not update from a software centre or with `flatpak update`. When Check for updates in Settings, About finds a new version, download its `.flatpak` and install it over the old one with `flatpak install --user ./clipra-<version>-x86_64.flatpak`, naming the new file. With the old file in the same folder, `./clipra-*-x86_64.flatpak` names both, and `flatpak install` stops with "Too many arguments".

### Requirements

- **System:** Linux on x86_64 with Wayland (X11 through XWayland is not supported), and 16 GB of RAM.
- **Graphics:** a GPU with Vulkan 1.3.
  - **Supported and tested before every release:** AMD Radeon RX 6000 or newer, and Ryzen 6000 or newer APUs (680M, 760M, 780M, 880M, 890M, 8060S), with Mesa 25.2 or newer.
  - **Expected to work, not tested yet:** NVIDIA GTX 16, RTX 20 or newer with the proprietary driver, and Intel Arc and Xe.
- **Windows:** support comes after the first Linux release.

## Support Clipra

<img src="docs/readme/support-dialog.webp" width="360" align="right" alt="Clipra's own Free software runs on coffee dialog, with Buy me a coffee and Sponsor on GitHub buttons">

Clipra is free and open-source software, with no ads, no paid tier and nothing locked behind a purchase. It is made in spare time and kept going by goodwill and coffee. If it saves you time, please support its development:

<p>
  <a href="https://github.com/sponsors/ideaconnect"><img src="https://img.shields.io/badge/Sponsor%20on%20GitHub-EA4AAA?style=for-the-badge&logo=githubsponsors&logoColor=white" alt="Sponsor on GitHub"></a>
  <a href="https://buymeacoffee.com/idct"><img src="https://img.shields.io/badge/Buy%20me%20a%20coffee-FFDD00?style=for-the-badge&logo=buymeacoffee&logoColor=black" alt="Buy me a coffee"></a>
</p>

Support unlocks nothing, because everything is already there. You can also help by starring the repository, [reporting bugs and ideas](https://github.com/ideaconnect/clipra-desktop/issues), and telling a friend who edits videos on Linux.

<br clear="right">

## Made by

Clipra is made by Bartosz Pachołek at [IDCT](https://idct.tech). It started on Android as [Clipra for Android](https://github.com/ideaconnect/clipra), and Clipra Desktop is its Linux counterpart: the same editor and project files, written in Rust with [Slint](https://slint.dev), on Vulkan and FFmpeg.

- Website: [clipra.idct.tech](https://clipra.idct.tech)
- The announcement: [Clipra: a private video editor for Android and Linux](https://idct.tech/blog/clipra-private-video-editor-coming-soon)
- Author: [Bartosz Pachołek on GitHub](https://github.com/bpacholek)

## Build from source

On Fedora (RPM Fusion enabled), with Rust from rustup (`sudo dnf install rustup`, then `rustup-init`; `rust-toolchain.toml` picks the version, which cargo installs on its first run):

```sh
sudo dnf install ffmpeg-devel clang-devel cmake gcc-c++ vulkan-headers vulkan-loader-devel \
  libva-devel wayland-devel libxkbcommon-devel fontconfig-devel alsa-lib-devel glslc
cargo run -p clipra
```

`CLIPRA_WHISPER_VULKAN=0 cargo run -p clipra` builds whisper.cpp for the CPU only, which needs no `glslc`: Auto captions and Edit by text then run on the CPU. `CLIPRA_NO_WHISPER=1` builds without whisper.cpp at all: such a build has no Auto captions or Edit by text.

`cargo test --workspace` runs the tests. `make` lists the everyday tasks: `make build`, `make run`, `make test`, `make check` (lint, the Open source licenses list, tests and `cargo deny`, as CI runs them for a pull request) and `make clean`. [CLAUDE.md](CLAUDE.md) has the details. `cargo xtask mcp` serves all of these tasks to an AI agent over MCP, registered as `clipra-dev` ([docs/agents/mcp.md](docs/agents/mcp.md)). The release packages are built by `cargo xtask package` ([docs/release/publishing.md](docs/release/publishing.md)).

## Documentation

- [Product spec](docs/product/spec.md)
- [Architecture](docs/architecture.md) and [decisions](docs/adr/README.md)
- [Design](design/README.md)
- [Glossary](GLOSSARY.md)
- [Roadmap](docs/plan/ROADMAP.md)
- [Performance budgets and measurements](docs/benchmarks.md)
- [Publishing a release](docs/release/publishing.md)
- [Third-party components](docs/third-party.md)

## Credits

The screenshots and previews were made in Clipra from these films, photos and music:

- [Tears of Steel](https://mango.blender.org) (CC BY 3.0), (CC) Blender Foundation, mango.blender.org
- [Sintel](https://durian.blender.org), the trailer (CC BY 3.0), © copyright Blender Foundation, durian.blender.org
- [Big Buck Bunny](https://www.bigbuckbunny.org) (CC BY 3.0), © copyright 2008, Blender Foundation, www.bigbuckbunny.org
- Photos from Unsplash (Unsplash License) by [Alexey Topolyanskiy](https://unsplash.com/photos/-oWyJoSqBRM), [Christian Joudrey](https://unsplash.com/photos/mWRR1xj95hg) and [Go Wild](https://unsplash.com/photos/V0yAek6BgGk)
- "Carefree" by Kevin MacLeod ([incompetech.com](https://incompetech.com)), licensed under [Creative Commons: By Attribution 4.0](https://creativecommons.org/licenses/by/4.0/)

## License

Apache License 2.0. See [LICENSE](LICENSE). FFmpeg is used as a separately loaded library under the LGPL; Slint is used under its royalty-free license. Third-party components are listed in [docs/third-party.md](docs/third-party.md).

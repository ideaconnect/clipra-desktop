# Architecture decision records

Each record states one decision, why it was made and what follows from it. A record is never edited to change its decision: a new record supersedes it and says so at the top.

The decisions come from the design review held on 2026-11-30 (the "grilling" session that started this repository). The research behind them is in `docs/research/`.

| ADR | Decision |
|---|---|
| [0001](0001-desktop-stack.md) | Rust, Slint, wgpu on one shared Vulkan device |
| [0002](0002-license-policy.md) | License policy: permissive allowlist, three reviewed exceptions, enforced by cargo-deny |
| [0003](0003-project-format.md) | The mobile project format, read and written as is |
| [0004](0004-media-engine.md) | Media engine: FFmpeg with Vulkan Video, 16-bit float compositor, SDR output |
| [0005](0005-ai-runtimes.md) | AI runtimes: GPU first, measured |
| [0006](0006-support-tiers-and-packaging.md) | Linux first, support tiers, Flathub and GitHub Releases |
| [0007](0007-wayland-drops-through-the-clipboard.md) | Files dropped on Wayland come through the clipboard's data device (a patched smithay-clipboard) |

The mobile app's records (`ideaconnect/clipra`, `docs/adr/`) still explain the product rules this app inherits. Where a desktop record differs from a mobile one, the desktop record says so.

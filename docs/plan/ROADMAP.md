# Clipra Desktop roadmap

The plan that turns the spec into a working app. It is generated from `scripts/plan/plan.py` (run `python3 scripts/plan/plan.py` after editing it); task status comes from `scripts/plan/status.json`. `scripts/plan/publish.py` turns it into GitHub issues and a project.

Status: `[x]` done, `[~]` in progress, `[ ]` not started.

## Milestones

| Milestone | Goal | Tasks | Done |
|---|---|---|---|
| M0 · Foundations | A Cargo workspace with CI, the license policy enforced, and the mobile project model ported with its tests. | 7 | 7 |
| M1 · Spike: shared device and zero-copy preview | Prove the riskiest bet: one Vulkan device shared by FFmpeg, wgpu and Slint, with a 4K60 hardware-decoded frame shown in Slint without a copy, and a timeline prototype at 60 fps. | 6 | 6 |
| M2 · Engine core | Play a layered project in real time: render timeline, compositor base, decoder pool with seeking, audio mixing on the audio clock, import, probing, proxies and the job queue. | 7 | 7 |
| M3 · Editor UI | The desktop editor from the tablet boards: Home, New project, the editor panes, a full timeline with editing, shortcuts, undo, autosave, settings, English and Polish. | 7 | 7 |
| M4 · Compositing and effects | Transform with handles and keyframes, 16 blend modes, speed and ramps, 24 filters, 24 transitions, masks, colour grading with LUTs, adjustment clips and mosaic layouts, matching the mobile goldens. | 7 | 7 |
| M5 · Text | Text cards, titles and captions drawn on the GPU with 12 effects, animations and templates, matching the mobile text goldens. | 4 | 4 |
| M6 · Export | Export H.264, HEVC or AV1 from originals with hardware encoders, in the background, with extras and the Saved screen. | 4 | 4 |
| M7 · Audio tools | Loudness normalization, noise reduction, AI voice cleanup, ducking, beat markers, waveforms and voiceover recording. | 5 | 5 |
| M8 · Captions and Edit by text | AI models catalog and downloads, Whisper on the GPU, Auto captions with styles and editing, .srt, offline translation, and Edit by text. | 5 | 5 |
| M9 · Vision tools | Cutout, chroma key, face-following masks, auto-reframe and stabilization, on the GPU. | 4 | 4 |
| M10 · Performance and polish | Budgets met on the reference and minimum machines, accessibility, onboarding, first-run checks and Check for updates. | 4 | 4 |
| M11 · Linux release | Flathub and GitHub Releases packages with our LGPL FFmpeg, the licenses screen and a release workflow. | 4 | 1 |

## Order

1. M0, then the M1 spike: it gates M2 and M3. If Slint cannot take our device, fall back to iced (ADR 0001).
2. M2 (engine core) and M3 (editor UI) unblock everything else.
3. M4 to M7 can run in parallel once the player and the timeline exist.
4. M8 and M9 need the model catalog; M9 also needs masks and colour from M4.
5. M10 and M11 close the Linux release.

## M0 · Foundations

A Cargo workspace with CI, the license policy enforced, and the mobile project model ported with its tests.

- [x] `M0-workspace` Create the Cargo workspace and crate skeletons
  - Set up the workspace of docs/architecture.md section 2 with a rust-toolchain file, shared lints and an xtask crate.
  - Done when: `cargo build --workspace` and `cargo test --workspace` pass
  - Done when: Every crate of the architecture exists with a README line and a doc comment
  - Done when: The dependency rules hold (only clipra-ui uses Slint; in crates/, OS APIs only in clipra-platform, and elsewhere a check of the target OS only picks a value per platform or limits a test to the platforms it runs on)
- [x] `M0-ci` Set up CI: format, lint, tests, licenses and a Windows build - depends on M0-workspace
  - GitHub Actions on every pull request and on main.
  - Done when: Linux job runs fmt, clippy -D warnings, tests and cargo-deny
  - Done when: Windows job builds the workspace and runs the GPU-free tests
  - Done when: A pull request is ready only when CI is green
- [x] `M0-licenses` Enforce the license policy with cargo-deny - depends on M0-workspace
  - deny.toml with the ADR 0002 allowlist and exceptions; docs/third-party.md.
  - Done when: `cargo deny check` passes and fails on a GPL crate
  - Done when: Every dependency is listed in docs/third-party.md
- [x] `M0-model-schema` Port the project schema and JSON format - depends on M0-workspace
  - Port core:model Project, Format, Layer, Clip, MediaAsset, Transition, LinkGroup, Transcript and their parts with the mobile JSON names and defaults.
  - Done when: Mobile project fixtures read and write back to equal JSON trees
  - Done when: Newer versions are refused, unknown keys ignored
  - Done when: The ported schema tests pass
- [x] `M0-model-commands` Port edit commands and undo/redo - depends on M0-model-schema
  - Port EditCommand, EditHistory and every command (clips, layers, links, keyframes, transitions, effects, colour, captions, mosaic, relink, snapping).
  - Done when: The ported command tests pass
  - Done when: Undo and redo restore equal projects
- [x] `M0-model-maths` Port timeline and look maths - depends on M0-model-schema
  - Port keyframes, animations, speed curves, transitions, filters and recipes, colour maths, cube LUTs, cutout maths, stabilizing, face tracking, reframe and clip geometry.
  - Done when: The ported maths tests pass with the mobile numbers
- [x] `M0-model-text-export` Port captions, edit by text and export settings - depends on M0-model-schema
  - Port captions, caption text, text cuts, fillers, .srt, text templates, export settings and the size estimate, the left-out check and the OTIO writer.
  - Done when: The ported tests pass
  - Done when: .srt and .otio outputs match the mobile outputs for the fixtures

## M1 · Spike: shared device and zero-copy preview

Prove the riskiest bet: one Vulkan device shared by FFmpeg, wgpu and Slint, with a 4K60 hardware-decoded frame shown in Slint without a copy, and a timeline prototype at 60 fps.

- [x] `M1-gpu-device` Create the shared Vulkan device with video queues - depends on M0-workspace
  - clipra-gpu SharedDevice through wgpu-hal open_with_callback with graphics, compute, transfer, video decode and encode queues; GpuCaps from the device.
  - Done when: The device is created on RADV with decode and encode queues
  - Done when: GpuCaps lists the supported decode and encode codecs and profiles
  - Done when: Falls back to a device without video queues on lavapipe
- [x] `M1-ffmpeg-sys` Generate FFmpeg bindings and a safe wrapper - depends on M0-workspace
  - clipra-media-sys with bindgen against FFmpeg 9.x; Demuxer, decoders, encoders, muxer, frames, probe and fingerprint.
  - Done when: Probing the mobile golden clips returns their duration, size and streams
  - Done when: Software decode of a clip yields the expected frame count
  - Done when: fingerprint matches the mobile media id
- [x] `M1-vulkan-decode` Decode on our device and import frames without a copy - depends on M1-gpu-device, M1-ffmpeg-sys
  - FFmpeg Vulkan hwcontext built from SharedDevice; AVVkFrame planes imported as wgpu textures with semaphore waits; NV12/P010 to RGB pass.
  - Done when: A 4K60 H.264 or HEVC clip decodes on the GPU at 60 fps or more on the reference machine
  - Done when: No CPU copy of the frame happens (checked by tracing)
  - Done when: The converted frame matches the software decode within tolerance
- [x] `M1-slint-shell` Show decoded frames in a Slint window on our device - depends on M1-vulkan-decode
  - clipra-ui window with Slint's wgpu renderer on WGPUConfiguration::Manual; the decoded frame shown as an Image.
  - Done when: A 4K60 clip plays in a Slint window on KDE Plasma Wayland without dropped frames
  - Done when: The window is Wayland-native
- [x] `M1-timeline-proto` Prototype the timeline component - depends on M1-slint-shell
  - A Slint timeline with lanes, 500 clips, zoom and scroll, virtualized.
  - Done when: Scrolling and zooming 500 clips stays at 60 fps on the reference machine
- [x] `M1-spike-report` Write the spike report and update the ADRs - depends on M1-slint-shell, M1-timeline-proto
  - docs/spikes/m1-shared-device.md with measurements; ADRs updated if a decision changes.
  - Done when: The report lists what worked, what did not and the numbers

## M2 · Engine core

Play a layered project in real time: render timeline, compositor base, decoder pool with seeking, audio mixing on the audio clock, import, probing, proxies and the job queue.

- [x] `M2-render-timeline` Build the render timeline from a project - depends on M0-model-maths
  - Port ProjectRender and RenderTimeline: active clips per layer at a time, source times through speed and reverse, transforms, effects and transitions.
  - Done when: The render timeline tests pass for the fixtures
- [x] `M2-compositor` Build the compositor base on wgpu - depends on M1-vulkan-decode, M2-render-timeline
  - Clear, draw layers L1 up with the clip pass and Normal blending into Rgba16Float targets; photos as textures; background modes.
  - Done when: Golden tests of layered frames pass on lavapipe and on the GPU
- [x] `M2-decoders` Decoder pool, frame cache and seeking - depends on M1-vulkan-decode
  - One decoder per active video clip, 2-3 frames ahead, cancel on seek, frame cache for scrubbing, codec fallback chain.
  - Done when: A frame is shown less than 150 ms after a seek on the reference machine
  - Done when: Fallback to software works when Vulkan decode is unavailable
- [x] `M2-audio-playback` Audio mixing and playback on the audio clock - depends on M1-ffmpeg-sys
  - Audio decode to 48 kHz f32, per layer mixing with mute, cpal output, the audio clock driving video presentation.
  - Done when: A 3-layer project plays in sync (A/V offset under 20 ms)
- [x] `M2-player` Preview player - depends on M2-compositor, M2-decoders, M2-audio-playback
  - Play, pause, seek, frame step, loop over a project snapshot; renders at the preview size; drops video frames, never audio.
  - Done when: A 4K30 project with 3 video layers plays at 29 fps or more on the reference machine
- [x] `M2-import` Import, probing, fingerprints and relink - depends on M1-ffmpeg-sys, M0-model-commands
  - Add media from paths; probe; fingerprint; missing media detection and relink by fingerprint.
  - Done when: Imported clips get the mobile media id
  - Done when: A mobile project opens with missing media and relinks from a folder
- [x] `M2-jobs-cache` Job queue, caches and proxies - depends on M2-import
  - Background jobs with priorities; thumbnails, filmstrips, waveforms; Proxies Auto, Always, Off at 1080p.
  - Done when: Proxies are made only for sources the GPU cannot decode in real time in Auto
  - Done when: Caches rebuild after Clear cache

## M3 · Editor UI

The desktop editor from the tablet boards: Home, New project, the editor panes, a full timeline with editing, shortcuts, undo, autosave, settings, English and Polish.

- [x] `M3-theme` Slint theme and shared components - depends on M1-slint-shell
  - Tokens from design/tokens.json; fonts; icons; buttons, chips, segmented controls, sliders, switches, cards, tool rail, inspector scaffolding.
  - Done when: Screenshot tests of the components match the design within tolerance
  - Done when: No hardcoded colour, size or radius in screens
- [x] `M3-home` Home and New project - depends on M3-theme, M0-model-schema
  - Project library grid with inline New project panel, quick actions, import project, show in file manager.
  - Done when: Matches TabletHome
  - Done when: Creating a project opens the editor
- [x] `M3-editor-layout` Editor layout: header, tool rail, library, preview, inspector, timeline - depends on M3-theme, M2-player
  - The TabletEditor layout in a resizable window with remembered splitters; preview handles.
  - Done when: Matches TabletEditor at 1280x800
  - Done when: Resizes down to 1280x720 without overlap
- [x] `M3-timeline` Timeline editing - depends on M3-editor-layout, M1-timeline-proto, M0-model-commands
  - Select, move, trim, split, ripple, snap, layers with hide, mute and lock, drag between layers, new layer above, linked clips, zoom.
  - Done when: Every edit is one undoable command
  - Done when: Matches the timeline geometry of TabletEditor
- [x] `M3-input` Keyboard shortcuts, menus and drag and drop - depends on M3-timeline
  - The shortcut table of the spec, right-click menus, focus rings, drag and drop from the file manager.
  - Done when: Every shortcut in spec section 3.1 works
  - Done when: Every control is reachable with Tab
- [x] `M3-session` Session: undo, redo and autosave - depends on M0-model-commands
  - Session owning project and history; debounced autosave to the library.
  - Done when: Killing the app loses at most the last edit
- [x] `M3-settings-i18n` Settings, English and Polish - depends on M3-theme
  - Settings screen; @tr() strings with en and pl .po files from the mobile strings.
  - Done when: Every screen renders in Polish without clipping

## M4 · Compositing and effects

Transform with handles and keyframes, 16 blend modes, speed and ramps, 24 filters, 24 transitions, masks, colour grading with LUTs, adjustment clips and mosaic layouts, matching the mobile goldens.

- [x] `M4-transform` Transform, handles and keyframes - depends on M2-compositor, M3-editor-layout
  - Position, scale, rotation, crop, flip, fit/fill; preview handles; keyframes for transform, opacity and masks.
  - Done when: Golden tests match mobile ClipGeometry and keyframe goldens
- [x] `M4-blend` 16 blend modes - depends on M2-compositor
  - Port the BLEND shader to WGSL.
  - Done when: Blend goldens match the CPU reference within tolerance
- [x] `M4-speed` Speed, ramps, reverse and freeze - depends on M2-player
  - Constant speed with pitch kept (Sonic port), ramps, reversed clips, freeze frames.
  - Done when: Speed tests match mobile SpeedCurve
  - Done when: Reversed clips play in real time with proxies
- [x] `M4-filters` 24 filters - depends on M2-compositor
  - Port FILTER and BLUR shaders and filter recipes; effect stack; apply to all.
  - Done when: All 24 filter goldens match
- [x] `M4-transitions` 24 transitions - depends on M2-compositor
  - Port the TRANSITION shader; durations, easing, apply to all.
  - Done when: All 72 transition goldens match
- [x] `M4-masks-color` Masks, colour grading, LUTs and adjustment clips - depends on M2-compositor
  - Rectangle and oval masks with feather and invert; grade with HSL and LUT; imported .cube; adjustment clips; mosaic layouts.
  - Done when: Mask and colour goldens match
  - Done when: Imported .cube files from 2 to 129 points load
- [x] `M4-panels` Effects, color, speed and animate panels - depends on M4-filters, M4-transitions, M4-masks-color, M3-editor-layout
  - TabletEffects and the inspector tabs wired to the commands.
  - Done when: Matches TabletEffects and the TabletEditor tab states

## M5 · Text

Text cards, titles and captions drawn on the GPU with 12 effects, animations and templates, matching the mobile text goldens.

- [x] `M5-text-render` Text layout and GPU rendering - depends on M2-compositor
  - parley layout and vello drawing on the shared device; the 12 text effects; text cards.
  - Done when: All 12 text effect goldens match within tolerance
- [x] `M5-text-anim` Text animations and templates - depends on M5-text-render
  - Animations in and out, templates, save as template, safe area guides.
  - Done when: Animation phases match mobile TextMotion
- [x] `M5-caption-render` Caption styles - depends on M5-text-render
  - Clean, Bold pop, Boxed, Karaoke, Minimal; position, size, max 2 lines, word highlight.
  - Done when: All caption goldens match
- [x] `M5-text-panel` Text panel - depends on M5-text-anim, M3-editor-layout
  - TabletText: templates, effects, text inspector.
  - Done when: Matches TabletText

## M6 · Export

Export H.264, HEVC or AV1 from originals with hardware encoders, in the background, with extras and the Saved screen.

- [x] `M6-encoders` Encoder selection and capabilities - depends on M1-gpu-device, M1-ffmpeg-sys
  - Vulkan Video, VA-API and software encoders; capability checks for codec, resolution and 10-bit; reasons for disabled codecs.
  - Done when: The export screen disables what the machine cannot encode and says why
- [x] `M6-export` Export pipeline - depends on M6-encoders, M2-player
  - Snapshot, own decoders, render at output size, NV12 on the GPU, encode, AAC audio, MP4; pause, resume, cancel; progress.
  - Done when: A 42 s 3-layer 4K30 export to HEVC takes under 42 s on the reference machine
  - Done when: Output plays in common players and has the expected bitrate
- [x] `M6-extras` Export extras - depends on M6-export, M0-model-text-export
  - .srt, .m4a, .jpg and .otio saved after the video; metadata replaced with the export time.
  - Done when: Extras match the mobile outputs for the fixtures
- [x] `M6-screens` Export screens and notification - depends on M6-export, M3-editor-layout
  - TabletExport, progress in the header, Saved screen, desktop notification.
  - Done when: Matches TabletExport
  - Done when: Editing during export does not change the output

## M7 · Audio tools

Loudness normalization, noise reduction, AI voice cleanup, ducking, beat markers, waveforms and voiceover recording.

- [x] `M7-loudness` Loudness normalization and gain - depends on M2-audio-playback
  - Port ClipGain and the loudness meter; volume, fades, normalization, limiter.
  - Done when: Loudness tests match the mobile LoudnessMeter numbers
- [x] `M7-noise` Noise reduction and AI voice cleanup - depends on M7-loudness
  - Spectral gate; DeepFilterNet 3 on ONNX Runtime (WebGPU, CPU fallback); RNNoise.
  - Done when: DeepFilterNet output matches the mobile golden within tolerance
  - Done when: 10 s of audio cleans in under 1 s on the reference machine
- [x] `M7-ducking-beats` Ducking, speech and beat detection - depends on M7-loudness
  - Port speech and beat detectors; ducking envelopes; beat markers with snapping.
  - Done when: Detector tests match the mobile numbers
- [x] `M7-voiceover` Voiceover recording and waveforms - depends on M2-audio-playback
  - cpal input to AAC .m4a on the first free layer; waveform peaks every 20 ms.
  - Done when: A recording lands on the first free layer at the playhead
- [x] `M7-panel` Audio panel - depends on M7-noise, M7-ducking-beats, M3-editor-layout
  - TabletAudio wired to the audio commands.
  - Done when: Matches TabletAudio and its music state

## M8 · Captions and Edit by text

AI models catalog and downloads, Whisper on the GPU, Auto captions with styles and editing, .srt, offline translation, and Edit by text.

- [x] `M8-models` Model catalog, downloads and the AI models screen - depends on M3-settings-i18n
  - Port ModelCatalog, ModelDownloader, ModelStore and TarReader; metered prompt; Models screen.
  - Done when: Downloads resume and fail on a wrong SHA-256
  - Done when: Sizes show in decimal units
- [x] `M8-whisper` whisper.cpp on Vulkan - depends on M8-models
  - Build whisper.cpp with the Vulkan backend; FFI; word timing; language choice.
  - Done when: Whisper base transcribes 42 s in under 3 s on the reference machine
  - Done when: Word times match the mobile golden within 0.1 s
- [x] `M8-captions` Auto captions flow and editing - depends on M8-whisper, M5-caption-render
  - Setup, generation, caption clips linked to sources, editing, words to check, search and replace, .srt import and export.
  - Done when: Matches TabletCaptions and its transcribe tab
- [x] `M8-translate` Offline caption translation - depends on M8-models
  - Marian browsermt build and FFI; language pairs en-pl and en-de with English pivot.
  - Done when: Translation tests reach chrF 50 on the mobile test set
- [x] `M8-edit-by-text` Edit by text - depends on M8-whisper
  - Transcript panel, cut fillers and pauses, click to cut or restore, ripple through every layer, cut bands.
  - Done when: Matches TabletTranscript and its nothing-cut state

## M9 · Vision tools

Cutout, chroma key, face-following masks, auto-reframe and stabilization, on the GPU.

- [x] `M9-onnx-models` Convert the MediaPipe models and run them on the GPU - depends on M8-models
  - xtask models converts the pinned .tflite files to ONNX with provenance; ONNX Runtime WebGPU execution.
  - Done when: Converted outputs match the TFLite outputs within tolerance
  - Done when: CI checks the conversion is reproducible
- [x] `M9-cutout` Cutout and chroma key - depends on M9-onnx-models, M4-masks-color
  - Person masks per frame cached by media id; edge refine and hair detail; behind modes; chroma key with eyedropper.
  - Done when: Cutout goldens match
  - Done when: Cutout runs in real time on a 1080p preview on the reference machine
- [x] `M9-face-reframe` Follow face and auto-reframe - depends on M9-onnx-models
  - Face tracks for masks; reframe copies with Subject, Face and Fixed paths and keyframes.
  - Done when: Face tracking and reframe tests match the mobile numbers
- [x] `M9-stabilize` Stabilize on the GPU - depends on M2-compositor
  - Port the motion estimator to wgpu compute; correction with crop.
  - Done when: Motion estimates match the CPU port within tolerance

## M10 · Performance and polish

Budgets met on the reference and minimum machines, accessibility, onboarding, first-run checks and Check for updates.

- [x] `M10-budgets` Meet the budgets on both machines - depends on M6-export, M8-whisper, M9-cutout
  - cargo xtask budgets on the reference and minimum machines; profile and fix.
  - Done when: Every budget of ADR 0006 holds
- [x] `M10-a11y` Accessibility - depends on M3-input
  - Accessible names, clip announcements, focus order, contrast checks.
  - Done when: Orca reads every control and timeline clip
- [x] `M10-onboarding` Onboarding and first-run checks - depends on M8-models
  - Onboarding with model choice; GPU and codec checks with explanations.
  - Done when: Matches Onboarding
  - Done when: Missing H.264 hardware decode is explained once
- [x] `M10-update-check` Check for updates - depends on M3-settings-i18n
  - Settings, About: version and a click-only GitHub latest release check.
  - Done when: No network request happens without a click

## M11 · Linux release

Flathub and GitHub Releases packages with our LGPL FFmpeg, the licenses screen and a release workflow.

- [~] `M11-ffmpeg-build` LGPL FFmpeg build - depends on M6-export
  - xtask ffmpeg builds FFmpeg 9.x as shared libraries without GPL parts, with Vulkan, VA-API, dav1d, SVT-AV1, openh264 and libopus.
  - Done when: configure shows no gpl, version3 or nonfree
  - Done when: The app runs against it
  - Done when: It carries a patch (sent upstream) so av1_vulkan writes the real render size: FFmpeg 9.0.2 writes the 16-aligned surface size, so a 1080p AV1 export decodes as 1088 lines
- [~] `M11-flatpak` Flatpak for Flathub - depends on M11-ffmpeg-build
  - tech.idct.Clipra manifest on the freedesktop runtime with vendored crates and our FFmpeg module.
  - Done when: The Flatpak decodes and encodes H.264 in hardware on stock Fedora Mesa through Mesa Extra
- [~] `M11-packages` GitHub release packages - depends on M11-ffmpeg-build
  - tar.gz, rpm and deb with the private FFmpeg, SHA256SUMS and an SPDX SBOM, built by a release workflow on tags.
  - Done when: Packages install and run on Fedora and Ubuntu
- [x] `M11-licenses` Open source licenses screen - depends on M0-licenses
  - Generated from the dependency tree; FFmpeg source offer; Slint attribution.
  - Done when: Every shipped component is listed

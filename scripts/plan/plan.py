#!/usr/bin/env python3
"""The Clipra Desktop plan as code.

Run `python3 scripts/plan/plan.py` to regenerate `scripts/plan/issues.json` (read by publish.py)
and `docs/plan/ROADMAP.md`. Edit the plan here, not in the generated files. Task status lives in
`scripts/plan/status.json` (loaded into STATUS below) and is shown in the roadmap.
"""
import json, os

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

MILESTONES = [
    ("M0", "Foundations", "A Cargo workspace with CI, the license policy enforced, and the mobile project model ported with its tests."),
    ("M1", "Spike: shared device and zero-copy preview", "Prove the riskiest bet: one Vulkan device shared by FFmpeg, wgpu and Slint, with a 4K60 hardware-decoded frame shown in Slint without a copy, and a timeline prototype at 60 fps."),
    ("M2", "Engine core", "Play a layered project in real time: render timeline, compositor base, decoder pool with seeking, audio mixing on the audio clock, import, probing, proxies and the job queue."),
    ("M3", "Editor UI", "The desktop editor from the tablet boards: Home, New project, the editor panes, a full timeline with editing, shortcuts, undo, autosave, settings, English and Polish."),
    ("M4", "Compositing and effects", "Transform with handles and keyframes, 16 blend modes, speed and ramps, 24 filters, 24 transitions, masks, colour grading with LUTs, adjustment clips and mosaic layouts, matching the mobile goldens."),
    ("M5", "Text", "Text cards, titles and captions drawn on the GPU with 12 effects, animations and templates, matching the mobile text goldens."),
    ("M6", "Export", "Export H.264, HEVC or AV1 from originals with hardware encoders, in the background, with extras and the Saved screen."),
    ("M7", "Audio tools", "Loudness normalization, noise reduction, AI voice cleanup, ducking, beat markers, waveforms and voiceover recording."),
    ("M8", "Captions and Edit by text", "AI models catalog and downloads, Whisper on the GPU, Auto captions with styles and editing, .srt, offline translation, and Edit by text."),
    ("M9", "Vision tools", "Cutout, chroma key, face-following masks, auto-reframe and stabilization, on the GPU."),
    ("M10", "Performance and polish", "Budgets met on the reference and minimum machines, accessibility, onboarding, first-run checks and Check for updates."),
    ("M11", "Linux release", "Flathub and GitHub Releases packages with our LGPL FFmpeg, the licenses screen and a release workflow."),
]

# (key, milestone, title, goal, acceptance, depends)
TASKS = [
    # M0
    ("M0-workspace", "M0", "Create the Cargo workspace and crate skeletons",
     "Set up the workspace of docs/architecture.md section 2 with a rust-toolchain file, shared lints and an xtask crate.",
     ["`cargo build --workspace` and `cargo test --workspace` pass", "Every crate of the architecture exists with a README line and a doc comment", "The dependency rules hold (only clipra-ui uses Slint; in crates/, OS APIs only in clipra-platform, and elsewhere a check of the target OS only picks a value per platform or limits a test to the platforms it runs on)"], []),
    ("M0-ci", "M0", "Set up CI: format, lint, tests, licenses and a Windows build",
     "GitHub Actions on every pull request and on main.",
     ["Linux job runs fmt, clippy -D warnings, tests and cargo-deny", "Windows job builds the workspace and runs the GPU-free tests", "A pull request is ready only when CI is green"], ["M0-workspace"]),
    ("M0-licenses", "M0", "Enforce the license policy with cargo-deny",
     "deny.toml with the ADR 0002 allowlist and exceptions; docs/third-party.md.",
     ["`cargo deny check` passes and fails on a GPL crate", "Every dependency is listed in docs/third-party.md"], ["M0-workspace"]),
    ("M0-model-schema", "M0", "Port the project schema and JSON format",
     "Port core:model Project, Format, Layer, Clip, MediaAsset, Transition, LinkGroup, Transcript and their parts with the mobile JSON names and defaults.",
     ["Mobile project fixtures read and write back to equal JSON trees", "Newer versions are refused, unknown keys ignored", "The ported schema tests pass"], ["M0-workspace"]),
    ("M0-model-commands", "M0", "Port edit commands and undo/redo",
     "Port EditCommand, EditHistory and every command (clips, layers, links, keyframes, transitions, effects, colour, captions, mosaic, relink, snapping).",
     ["The ported command tests pass", "Undo and redo restore equal projects"], ["M0-model-schema"]),
    ("M0-model-maths", "M0", "Port timeline and look maths",
     "Port keyframes, animations, speed curves, transitions, filters and recipes, colour maths, cube LUTs, cutout maths, stabilizing, face tracking, reframe and clip geometry.",
     ["The ported maths tests pass with the mobile numbers"], ["M0-model-schema"]),
    ("M0-model-text-export", "M0", "Port captions, edit by text and export settings",
     "Port captions, caption text, text cuts, fillers, .srt, text templates, export settings and the size estimate, the left-out check and the OTIO writer.",
     ["The ported tests pass", ".srt and .otio outputs match the mobile outputs for the fixtures"], ["M0-model-schema"]),
    # M1
    ("M1-gpu-device", "M1", "Create the shared Vulkan device with video queues",
     "clipra-gpu SharedDevice through wgpu-hal open_with_callback with graphics, compute, transfer, video decode and encode queues; GpuCaps from the device.",
     ["The device is created on RADV with decode and encode queues", "GpuCaps lists the supported decode and encode codecs and profiles", "Falls back to a device without video queues on lavapipe"], ["M0-workspace"]),
    ("M1-ffmpeg-sys", "M1", "Generate FFmpeg bindings and a safe wrapper",
     "clipra-media-sys with bindgen against FFmpeg 9.x; Demuxer, decoders, encoders, muxer, frames, probe and fingerprint.",
     ["Probing the mobile golden clips returns their duration, size and streams", "Software decode of a clip yields the expected frame count", "fingerprint matches the mobile media id"], ["M0-workspace"]),
    ("M1-vulkan-decode", "M1", "Decode on our device and import frames without a copy",
     "FFmpeg Vulkan hwcontext built from SharedDevice; AVVkFrame planes imported as wgpu textures with semaphore waits; NV12/P010 to RGB pass.",
     ["A 4K60 H.264 or HEVC clip decodes on the GPU at 60 fps or more on the reference machine", "No CPU copy of the frame happens (checked by tracing)", "The converted frame matches the software decode within tolerance"], ["M1-gpu-device", "M1-ffmpeg-sys"]),
    ("M1-slint-shell", "M1", "Show decoded frames in a Slint window on our device",
     "clipra-ui window with Slint's wgpu renderer on WGPUConfiguration::Manual; the decoded frame shown as an Image.",
     ["A 4K60 clip plays in a Slint window on KDE Plasma Wayland without dropped frames", "The window is Wayland-native"], ["M1-vulkan-decode"]),
    ("M1-timeline-proto", "M1", "Prototype the timeline component",
     "A Slint timeline with lanes, 500 clips, zoom and scroll, virtualized.",
     ["Scrolling and zooming 500 clips stays at 60 fps on the reference machine"], ["M1-slint-shell"]),
    ("M1-spike-report", "M1", "Write the spike report and update the ADRs",
     "docs/spikes/m1-shared-device.md with measurements; ADRs updated if a decision changes.",
     ["The report lists what worked, what did not and the numbers"], ["M1-slint-shell", "M1-timeline-proto"]),
    # M2
    ("M2-render-timeline", "M2", "Build the render timeline from a project",
     "Port ProjectRender and RenderTimeline: active clips per layer at a time, source times through speed and reverse, transforms, effects and transitions.",
     ["The render timeline tests pass for the fixtures"], ["M0-model-maths"]),
    ("M2-compositor", "M2", "Build the compositor base on wgpu",
     "Clear, draw layers L1 up with the clip pass and Normal blending into Rgba16Float targets; photos as textures; background modes.",
     ["Golden tests of layered frames pass on lavapipe and on the GPU"], ["M1-vulkan-decode", "M2-render-timeline"]),
    ("M2-decoders", "M2", "Decoder pool, frame cache and seeking",
     "One decoder per active video clip, 2-3 frames ahead, cancel on seek, frame cache for scrubbing, codec fallback chain.",
     ["A frame is shown less than 150 ms after a seek on the reference machine", "Fallback to software works when Vulkan decode is unavailable"], ["M1-vulkan-decode"]),
    ("M2-audio-playback", "M2", "Audio mixing and playback on the audio clock",
     "Audio decode to 48 kHz f32, per layer mixing with mute, cpal output, the audio clock driving video presentation.",
     ["A 3-layer project plays in sync (A/V offset under 20 ms)"], ["M1-ffmpeg-sys"]),
    ("M2-player", "M2", "Preview player",
     "Play, pause, seek, frame step, loop over a project snapshot; renders at the preview size; drops video frames, never audio.",
     ["A 4K30 project with 3 video layers plays at 29 fps or more on the reference machine"], ["M2-compositor", "M2-decoders", "M2-audio-playback"]),
    ("M2-import", "M2", "Import, probing, fingerprints and relink",
     "Add media from paths; probe; fingerprint; missing media detection and relink by fingerprint.",
     ["Imported clips get the mobile media id", "A mobile project opens with missing media and relinks from a folder"], ["M1-ffmpeg-sys", "M0-model-commands"]),
    ("M2-jobs-cache", "M2", "Job queue, caches and proxies",
     "Background jobs with priorities; thumbnails, filmstrips, waveforms; Proxies Auto, Always, Off at 1080p.",
     ["Proxies are made only for sources the GPU cannot decode in real time in Auto", "Caches rebuild after Clear cache"], ["M2-import"]),
    # M3
    ("M3-theme", "M3", "Slint theme and shared components",
     "Tokens from design/tokens.json; fonts; icons; buttons, chips, segmented controls, sliders, switches, cards, tool rail, inspector scaffolding.",
     ["Screenshot tests of the components match the design within tolerance", "No hardcoded colour, size or radius in screens"], ["M1-slint-shell"]),
    ("M3-home", "M3", "Home and New project",
     "Project library grid with inline New project panel, quick actions, import project, show in file manager.",
     ["Matches TabletHome", "Creating a project opens the editor"], ["M3-theme", "M0-model-schema"]),
    ("M3-editor-layout", "M3", "Editor layout: header, tool rail, library, preview, inspector, timeline",
     "The TabletEditor layout in a resizable window with remembered splitters; preview handles.",
     ["Matches TabletEditor at 1280x800", "Resizes down to 1280x720 without overlap"], ["M3-theme", "M2-player"]),
    ("M3-timeline", "M3", "Timeline editing",
     "Select, move, trim, split, ripple, snap, layers with hide, mute and lock, drag between layers, new layer above, linked clips, zoom.",
     ["Every edit is one undoable command", "Matches the timeline geometry of TabletEditor"], ["M3-editor-layout", "M1-timeline-proto", "M0-model-commands"]),
    ("M3-input", "M3", "Keyboard shortcuts, menus and drag and drop",
     "The shortcut table of the spec, right-click menus, focus rings, drag and drop from the file manager.",
     ["Every shortcut in spec section 3.1 works", "Every control is reachable with Tab"], ["M3-timeline"]),
    ("M3-session", "M3", "Session: undo, redo and autosave",
     "Session owning project and history; debounced autosave to the library.",
     ["Killing the app loses at most the last edit"], ["M0-model-commands"]),
    ("M3-settings-i18n", "M3", "Settings, English and Polish",
     "Settings screen; @tr() strings with en and pl .po files from the mobile strings.",
     ["Every screen renders in Polish without clipping"], ["M3-theme"]),
    # M4
    ("M4-transform", "M4", "Transform, handles and keyframes",
     "Position, scale, rotation, crop, flip, fit/fill; preview handles; keyframes for transform, opacity and masks.",
     ["Golden tests match mobile ClipGeometry and keyframe goldens"], ["M2-compositor", "M3-editor-layout"]),
    ("M4-blend", "M4", "16 blend modes",
     "Port the BLEND shader to WGSL.",
     ["Blend goldens match the CPU reference within tolerance"], ["M2-compositor"]),
    ("M4-speed", "M4", "Speed, ramps, reverse and freeze",
     "Constant speed with pitch kept (Sonic port), ramps, reversed clips, freeze frames.",
     ["Speed tests match mobile SpeedCurve", "Reversed clips play in real time with proxies"], ["M2-player"]),
    ("M4-filters", "M4", "24 filters",
     "Port FILTER and BLUR shaders and filter recipes; effect stack; apply to all.",
     ["All 24 filter goldens match"], ["M2-compositor"]),
    ("M4-transitions", "M4", "24 transitions",
     "Port the TRANSITION shader; durations, easing, apply to all.",
     ["All 72 transition goldens match"], ["M2-compositor"]),
    ("M4-masks-color", "M4", "Masks, colour grading, LUTs and adjustment clips",
     "Rectangle and oval masks with feather and invert; grade with HSL and LUT; imported .cube; adjustment clips; mosaic layouts.",
     ["Mask and colour goldens match", "Imported .cube files from 2 to 129 points load"], ["M2-compositor"]),
    ("M4-panels", "M4", "Effects, color, speed and animate panels",
     "TabletEffects and the inspector tabs wired to the commands.",
     ["Matches TabletEffects and the TabletEditor tab states"], ["M4-filters", "M4-transitions", "M4-masks-color", "M3-editor-layout"]),
    # M5
    ("M5-text-render", "M5", "Text layout and GPU rendering",
     "parley layout and vello drawing on the shared device; the 12 text effects; text cards.",
     ["All 12 text effect goldens match within tolerance"], ["M2-compositor"]),
    ("M5-text-anim", "M5", "Text animations and templates",
     "Animations in and out, templates, save as template, safe area guides.",
     ["Animation phases match mobile TextMotion"], ["M5-text-render"]),
    ("M5-caption-render", "M5", "Caption styles",
     "Clean, Bold pop, Boxed, Karaoke, Minimal; position, size, max 2 lines, word highlight.",
     ["All caption goldens match"], ["M5-text-render"]),
    ("M5-text-panel", "M5", "Text panel",
     "TabletText: templates, effects, text inspector.",
     ["Matches TabletText"], ["M5-text-anim", "M3-editor-layout"]),
    # M6
    ("M6-encoders", "M6", "Encoder selection and capabilities",
     "Vulkan Video, VA-API and software encoders; capability checks for codec, resolution and 10-bit; reasons for disabled codecs.",
     ["The export screen disables what the machine cannot encode and says why"], ["M1-gpu-device", "M1-ffmpeg-sys"]),
    ("M6-export", "M6", "Export pipeline",
     "Snapshot, own decoders, render at output size, NV12 on the GPU, encode, AAC audio, MP4; pause, resume, cancel; progress.",
     ["A 42 s 3-layer 4K30 export to HEVC takes under 42 s on the reference machine", "Output plays in common players and has the expected bitrate"], ["M6-encoders", "M2-player"]),
    ("M6-extras", "M6", "Export extras",
     ".srt, .m4a, .jpg and .otio saved after the video; metadata replaced with the export time.",
     ["Extras match the mobile outputs for the fixtures"], ["M6-export", "M0-model-text-export"]),
    ("M6-screens", "M6", "Export screens and notification",
     "TabletExport, progress in the header, Saved screen, desktop notification.",
     ["Matches TabletExport", "Editing during export does not change the output"], ["M6-export", "M3-editor-layout"]),
    # M7
    ("M7-loudness", "M7", "Loudness normalization and gain",
     "Port ClipGain and the loudness meter; volume, fades, normalization, limiter.",
     ["Loudness tests match the mobile LoudnessMeter numbers"], ["M2-audio-playback"]),
    ("M7-noise", "M7", "Noise reduction and AI voice cleanup",
     "Spectral gate; DeepFilterNet 3 on ONNX Runtime (WebGPU, CPU fallback); RNNoise.",
     ["DeepFilterNet output matches the mobile golden within tolerance", "10 s of audio cleans in under 1 s on the reference machine"], ["M7-loudness"]),
    ("M7-ducking-beats", "M7", "Ducking, speech and beat detection",
     "Port speech and beat detectors; ducking envelopes; beat markers with snapping.",
     ["Detector tests match the mobile numbers"], ["M7-loudness"]),
    ("M7-voiceover", "M7", "Voiceover recording and waveforms",
     "cpal input to AAC .m4a on the first free layer; waveform peaks every 20 ms.",
     ["A recording lands on the first free layer at the playhead"], ["M2-audio-playback"]),
    ("M7-panel", "M7", "Audio panel",
     "TabletAudio wired to the audio commands.",
     ["Matches TabletAudio and its music state"], ["M7-noise", "M7-ducking-beats", "M3-editor-layout"]),
    # M8
    ("M8-models", "M8", "Model catalog, downloads and the AI models screen",
     "Port ModelCatalog, ModelDownloader, ModelStore and TarReader; metered prompt; Models screen.",
     ["Downloads resume and fail on a wrong SHA-256", "Sizes show in decimal units"], ["M3-settings-i18n"]),
    ("M8-whisper", "M8", "whisper.cpp on Vulkan",
     "Build whisper.cpp with the Vulkan backend; FFI; word timing; language choice.",
     ["Whisper base transcribes 42 s in under 3 s on the reference machine", "Word times match the mobile golden within 0.1 s"], ["M8-models"]),
    ("M8-captions", "M8", "Auto captions flow and editing",
     "Setup, generation, caption clips linked to sources, editing, words to check, search and replace, .srt import and export.",
     ["Matches TabletCaptions and its transcribe tab"], ["M8-whisper", "M5-caption-render"]),
    ("M8-translate", "M8", "Offline caption translation",
     "Marian browsermt build and FFI; language pairs en-pl and en-de with English pivot.",
     ["Translation tests reach chrF 50 on the mobile test set"], ["M8-models"]),
    ("M8-edit-by-text", "M8", "Edit by text",
     "Transcript panel, cut fillers and pauses, click to cut or restore, ripple through every layer, cut bands.",
     ["Matches TabletTranscript and its nothing-cut state"], ["M8-whisper"]),
    # M9
    ("M9-onnx-models", "M9", "Convert the MediaPipe models and run them on the GPU",
     "xtask models converts the pinned .tflite files to ONNX with provenance; ONNX Runtime WebGPU execution.",
     ["Converted outputs match the TFLite outputs within tolerance", "CI checks the conversion is reproducible"], ["M8-models"]),
    ("M9-cutout", "M9", "Cutout and chroma key",
     "Person masks per frame cached by media id; edge refine and hair detail; behind modes; chroma key with eyedropper.",
     ["Cutout goldens match", "Cutout runs in real time on a 1080p preview on the reference machine"], ["M9-onnx-models", "M4-masks-color"]),
    ("M9-face-reframe", "M9", "Follow face and auto-reframe",
     "Face tracks for masks; reframe copies with Subject, Face and Fixed paths and keyframes.",
     ["Face tracking and reframe tests match the mobile numbers"], ["M9-onnx-models"]),
    ("M9-stabilize", "M9", "Stabilize on the GPU",
     "Port the motion estimator to wgpu compute; correction with crop.",
     ["Motion estimates match the CPU port within tolerance"], ["M2-compositor"]),
    # M10
    ("M10-budgets", "M10", "Meet the budgets on both machines",
     "cargo xtask budgets on the reference and minimum machines; profile and fix.",
     ["Every budget of ADR 0006 holds"], ["M6-export", "M8-whisper", "M9-cutout"]),
    ("M10-a11y", "M10", "Accessibility",
     "Accessible names, clip announcements, focus order, contrast checks.",
     ["Orca reads every control and timeline clip"], ["M3-input"]),
    ("M10-onboarding", "M10", "Onboarding and first-run checks",
     "Onboarding with model choice; GPU and codec checks with explanations.",
     ["Matches Onboarding", "Missing H.264 hardware decode is explained once"], ["M8-models"]),
    ("M10-update-check", "M10", "Check for updates",
     "Settings, About: version and a click-only GitHub latest release check.",
     ["No network request happens without a click"], ["M3-settings-i18n"]),
    # M11
    ("M11-ffmpeg-build", "M11", "LGPL FFmpeg build",
     "xtask ffmpeg builds FFmpeg 9.x as shared libraries without GPL parts, with Vulkan, VA-API, dav1d, SVT-AV1, openh264 and libopus.",
     ["configure shows no gpl, version3 or nonfree", "The app runs against it",
      "It carries a patch (sent upstream) so av1_vulkan writes the real render size: FFmpeg 9.0.2 writes the 16-aligned surface size, so a 1080p AV1 export decodes as 1088 lines"], ["M6-export"]),
    ("M11-flatpak", "M11", "Flatpak for Flathub",
     "tech.idct.Clipra manifest on the freedesktop runtime with vendored crates and our FFmpeg module.",
     ["The Flatpak decodes and encodes H.264 in hardware on stock Fedora Mesa through Mesa Extra"], ["M11-ffmpeg-build"]),
    ("M11-packages", "M11", "GitHub release packages",
     "tar.gz, rpm and deb with the private FFmpeg, SHA256SUMS and an SPDX SBOM, built by a release workflow on tags.",
     ["Packages install and run on Fedora and Ubuntu"], ["M11-ffmpeg-build"]),
    ("M11-licenses", "M11", "Open source licenses screen",
     "Generated from the dependency tree; FFmpeg source offer; Slint attribution.",
     ["Every shipped component is listed"], ["M0-licenses"]),
]

STATUS = {}  # key -> "done" | "in progress"
STATUS_FILE = os.path.join(ROOT, 'scripts', 'plan', 'status.json')
if os.path.exists(STATUS_FILE):
    STATUS = json.load(open(STATUS_FILE))

LABELS = [
    {"name": "type:epic", "color": "5319E7", "description": "A milestone-sized goal with sub-issues"},
    {"name": "type:task", "color": "1D76DB", "description": "A unit of implementation work"},
    {"name": "type:spike", "color": "FBCA04", "description": "Time-boxed research that decides the architecture"},
] + [{"name": f"milestone:{m}", "color": "C5DEF5", "description": t} for m, t, _ in MILESTONES]


def build():
    issues = []
    for m, title, goal in MILESTONES:
        keys = [t[0] for t in TASKS if t[1] == m]
        issues.append({"key": f"E-{m}", "kind": "epic", "milestone": m, "title": f"{m} {title}",
                       "goal": goal, "tasks": keys, "labels": ["type:epic", f"milestone:{m}"]})
    for key, m, title, goal, acc, deps in TASKS:
        kind = "spike" if m == "M1" else "task"
        issues.append({"key": key, "kind": kind, "milestone": m, "title": title, "goal": goal,
                       "acceptance": acc, "depends": deps, "epic": f"E-{m}",
                       "labels": [f"type:{kind}", f"milestone:{m}"]})
    plan = {"repo": "ideaconnect/clipra-desktop",
            "project": {"owner": "ideaconnect", "title": "ClipraDesktopPlan"},
            "milestones": [{"id": m, "title": f"{m} · {t}", "description": g} for m, t, g in MILESTONES],
            "labels": LABELS, "issues": issues}
    with open(os.path.join(ROOT, 'scripts', 'plan', 'issues.json'), 'w') as f:
        json.dump(plan, f, indent=1, ensure_ascii=False)
        f.write('\n')

    def mark(k):
        s = STATUS.get(k)
        return "[x]" if s == "done" else ("[~]" if s == "in progress" else "[ ]")

    out = ["# Clipra Desktop roadmap", "",
           "The plan that turns the spec into a working app. It is generated from `scripts/plan/plan.py` "
           "(run `python3 scripts/plan/plan.py` after editing it); task status comes from `scripts/plan/status.json`. "
           "`scripts/plan/publish.py` turns it into GitHub issues and a project.", "",
           "Status: `[x]` done, `[~]` in progress, `[ ]` not started.", "", "## Milestones", "",
           "| Milestone | Goal | Tasks | Done |", "|---|---|---|---|"]
    for m, t, g in MILESTONES:
        keys = [x[0] for x in TASKS if x[1] == m]
        done = sum(1 for k in keys if STATUS.get(k) == "done")
        out.append(f"| {m} · {t} | {g} | {len(keys)} | {done} |")
    out += ["", "## Order", "",
            "1. M0, then the M1 spike: it gates M2 and M3. If Slint cannot take our device, fall back to iced (ADR 0001).",
            "2. M2 (engine core) and M3 (editor UI) unblock everything else.",
            "3. M4 to M7 can run in parallel once the player and the timeline exist.",
            "4. M8 and M9 need the model catalog; M9 also needs masks and colour from M4.",
            "5. M10 and M11 close the Linux release.", ""]
    for m, t, g in MILESTONES:
        out += [f"## {m} · {t}", "", g, ""]
        for key, mm, title, goal, acc, deps in TASKS:
            if mm != m:
                continue
            dep = f" - depends on {', '.join(deps)}" if deps else ""
            out.append(f"- {mark(key)} `{key}` {title}{dep}")
            out.append(f"  - {goal}")
            for a in acc:
                out.append(f"  - Done when: {a}")
        out.append("")
    with open(os.path.join(ROOT, 'docs', 'plan', 'ROADMAP.md'), 'w') as f:
        f.write("\n".join(out))


if __name__ == '__main__':
    build()

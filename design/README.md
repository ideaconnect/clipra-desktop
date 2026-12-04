# Clipra Desktop design

This folder is the visual spec for Clipra Desktop. It is a copy of the mobile app's `design/` folder (`ideaconnect/clipra` at `ac5c58b`, 2026-11-30), without the ad and Clipra Pro boards, which the desktop does not have. Six of the kept boards still show some of mobile's ads and Clipra Pro (the ad line on Export and on export progress, Clipra Pro on Home and on Export done) and mobile words such as "Gallery" and "Tap", none of which the desktop has (`docs/product/spec.md` sections 1 and 17, `docs/product/spec.md:14` and `docs/product/spec.md:235`); the app's own pictures are the snapshot references. From here on the desktop owns this copy.

**The desktop layout is built from the tablet boards** (`screens/tablet/`, 1280×800 dp, mapped 1:1 to logical pixels at the reference window size). Phone boards are kept for behaviour that has no tablet board (New project, Cutout, Reframe, Masks, AI models, Onboarding, export progress). Desktop differences (resizable window, mouse and keyboard, no ads, no Pro) are in `docs/product/spec.md`.

The mobile source of truth was the Clipra design canvas on claude.ai (private to the owner): https://claude.ai/artifact/BPYfomvHnzKjBB8MLLVt5t.

## What is in here

| Path | What it is | Use it for |
|---|---|---|
| `screens/phone/<Board>.png` | Phone screens, 390×844 pt at 2x | Looking at a screen |
| `screens/tablet/<Board>.png` | Tablet screens, 1280×800 dp at 1.25x | Looking at a tablet screen |
| `screens/states/<Board>--<state>.png` | The same boards after an interaction (another tab, a toggle, a finished export) | Behaviour that the default screenshot does not show |
| `screens/flows/*.png` | Strips of several screens with arrows | Understanding a whole flow |
| `static/<Board>.html` | Rendered HTML snapshot, no scripts | Exact sizes, colours, spacing, copy (open in a browser, inspect) |
| `canvas/<Board>.dc.html` | Interactive source of each board | Behaviour rules and formulas (read the `renderVals()` script) |
| `canvas/canvas.json` | Board positions and titles on the canvas | Grouping of screens into flows |
| `tokens.json` | Colours, type, radii, spacing, timeline metrics | Building the Slint theme (`crates/clipra-ui/ui/theme.slint`) |
| `design-system.md` | Components and rules, in words | Building shared components |
| `logo/` | The Clipra logo and mark as SVG, and where each is used | App icon, in-app logo, store graphics |

## Reading a `.dc.html` source

Each board is one HTML file in the "Design Component" format used by the canvas:

- Markup is plain HTML with inline styles. Inline styles are the spec.
- `{{name}}` is a value computed in the `renderVals()` method of the `Component` class at the bottom of the file.
- `<sc-for list="{{items}}" as="x">` repeats markup per item; `<sc-if value="{{flag}}">` shows markup conditionally.
- `onClick="{{fn}}"` wires a handler returned by `renderVals()`. State lives in `this.state`.
- `<a href="Other.dc.html">` is a prototype link to another board.

The scripts contain real product rules worth copying, for example the export size estimate (`Export.dc.html`), filler and pause detection (`Transcript.dc.html`), model storage maths (`Models.dc.html`), the timeline geometry (`Editor.dc.html`, `TabletEditor.dc.html`).

These files need the canvas runtime (`support.js`) to run, which is not in this repo. Use the PNGs and the static HTML to view them.

## Board index

Phone boards are 390×844, tablet boards 1280×800. "States" lists the extra screenshots in `screens/states/`.

### Start and edit

| Board | Screen | States | Plan area |
|---|---|---|---|
| `Onboarding` | First run: privacy promise, pick models to download | `small-checked` | Onboarding |
| `Main` | Home: new project, quick actions, on-device AI status, recent projects (desktop: no "Pro" entry) | | Projects |
| `NewProject` | Aspect ratio, mosaic layout, resolution, frame rate, background, output size | `16x9-2x2-4k` | Projects |
| `Editor` | Preview, transport, layered timeline (L1 to L6), clip tools | `no-clip-selected`, `after-split` | Timeline |
| `Layers` | Blend modes and opacity, transform, layer list with hide, mute, lock | `transform`, `layer-list` | Compositing |

### Effects and look

| Board | Screen | States | Plan area |
|---|---|---|---|
| `Filters` | 24 filters incl. Mosaic, strength, categories | `looks` | Effects |
| `Transitions` | 24 transitions, duration, categories | `motion` | Effects |
| `Text` | Text card: colour, 12 effects, animations | | Text |
| `Masks` | None, rectangle, oval; invert, feather, radius; follow face; keyframe | `rectangle-inverted` | Effects |
| `Color` | Adjust, HSL, LUT; before and after split | `hsl`, `lut` | Effects |

### On-device AI

| Board | Screen | States | Plan area |
|---|---|---|---|
| `CaptionsSetup` | Whisper model choice, language, options | `small-model` | Captions |
| `CaptionsEdit` | Caption styles, segment list, words to check, translate | `karaoke` | Captions |
| `Transcript` | Edit by text: cut fillers and pauses, tap words to cut | `fillers-kept` | Captions |
| `Cutout` | AI background removal and chroma key | `chroma-key` | Vision |
| `Reframe` | Auto-reframe 16:9 to 9:16, 1:1, 4:5 | `square-face` | Vision |

### Export

| Board | Screen | States | Plan area |
|---|---|---|---|
| `Export` | Resolution, frame rate, codec, quality, captions, extras, size estimate (desktop: no ad notice) | `4k-hevc-high` | Export |
| `ExportProgress` | Rendering progress, background notice, files being saved | `paused`, `finished` | Export |
| `ExportDone` | Saved screen (desktop: Show in folder, Open, Copy path; no Pro card) | | Export |

### Audio and AI models

| Board | Screen | States | Plan area |
|---|---|---|---|
| `Audio` | Per-clip volume, fades, loudness, noise reduction, AI voice cleanup, ducking | `before` | Audio |
| `Models` | Downloaded models, storage (desktop: metered prompt instead of Wi-Fi only, Use the GPU) | `tiny-downloaded` | Captions |

### Tablet (the desktop layout)

| Board | Screen | States | Plan area |
|---|---|---|---|
| `TabletHome` | Projects with inline new-project panel (desktop: no "Go Pro") | `9x16-split3` | Tablet |
| `TabletEditor` | Tool rail, media bin, preview, inspector (Clip, Color, Audio, Speed, Animate), full timeline | `color-tab`, `audio-tab`, `speed-tab`, `animate-tab`, `after-split` | Tablet |
| `TabletEffects` | Filter and transition library, effect stack with mask | `transitions` | Tablet |
| `TabletText` | Templates, effects, text inspector | | Tablet |
| `TabletCaptions` | Transcript, language chips, style and transcribe tabs | `transcribe-tab` | Tablet |
| `TabletAudio` | Audio sources, cleanup inspector, ducking and beats for music | `music-selected` | Tablet |
| `TabletTranscript` | Edit by text with cut bands on the timeline | `nothing-cut` | Tablet |
| `TabletExport` | Export settings with preview, extras (desktop: no ad notice) | `720p-h264` | Tablet |

## Flows

| Image | Flow |
|---|---|
| `screens/flows/first-run.png` | Onboarding, Home, New project, Editor |
| `screens/flows/captions.png` | Caption setup, caption editing, edit by text |
| `screens/flows/effects.png` | Clip tools, filters, mask, colour |
| `screens/flows/ai-tools.png` | Cutout, chroma key, reframe, voice cleanup |

## Placeholders and demo-only controls

- Ad notices, the crown "Pro" entry, "Go Pro" and Pro cards that still appear inside some boards are not built on the desktop.
- Model sizes in the design are approximate. The app shows the real sizes of the official files in decimal units: Whisper Tiny 78, Base 148, Small 488 and Large v3 Turbo 574 MB, and an onboarding total of 156 MB.
- The export progress board animates from 62% to 100% to demo the finish. Real progress comes from the export engine.
- Gradients stand in for real video frames and photos.

## Updating this folder

1. Change the design (the desktop copy now has no canvas of its own; edit the `.dc.html` sources or add new boards).
2. Re-export: screenshots and static snapshots are produced by rendering each board with a headless browser and the canvas runtime, at 2x for phone and 1.25x for tablet. States are captured by clicking the controls listed in the table above.
3. Copy the updated `.dc.html` files and `canvas.json` into `canvas/`.
4. Note what changed in the pull request.

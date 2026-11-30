# Clipra (Android) inventory for the desktop port

Source: `ideaconnect/clipra` at `ac5c58b` (merge of PR #283, 2026-11-30), read through a shallow clone. Paths below are relative to that repo. Statements marked **(outside repo)** are general knowledge, not something the repo says, and should be checked before relying on them.

---

## 1. Feature list (from `docs/product/spec.md`, numbers as the spec gives them)

**Principles (spec §1):** on-device only (network only for model downloads, ads, billing); generic layers L1 (bottom) to Ln, any content on any layer, layers have only hide, mute and lock; edit on proxies, export from originals; nothing behind Pro except removing ads; phone first, tablet first-class (landscape three-pane).

**Projects and formats (§2)**
- Ratios: 9:16, 16:9, 1:1, 4:5, 4:3, 21:9.
- Mosaic layouts: Single, Split 2, Split 3, 2×2, 3×3 (cells clips drop into).
- Resolution = short side: HD 720, FHD 1080, 2K 1440, 4K 2160; long side follows ratio, rounded to even (9:16 FHD 1080×1920, 21:9 FHD 2520×1080). Code: `core/model/.../Format.kt`.
- Frame rate 24, 25, 30, 50, 60. Background Black, White, Yellow, Blur.
- Home: New project, quick actions (Auto captions, Text card, Mosaic layout, tablet adds Import), AI status, recent projects, Pro entry. Continuous autosave, versioned format.

**Editor and timeline (§3)**
- Header (close, name, `9:16 · FHD · 30 fps · proxies`, Export), preview with selection handles, transport (timecode, play, undo, redo, add keyframe).
- Timeline: ruler, fixed centre playhead (phone), L1-L6 in design (more can be added), transitions on cuts, linked clips, beat markers.
- Main tools: Edit, Audio, Text, Layers, Filters, Transitions, Captions, Transcript, Color, Cutout, Reframe, Masks, Format.
- Clip tools: Split, Speed, Audio, Filters, Mask, Layer, Color, Cutout, Stabilize, Linked, Duplicate, Delete, Crop, Freeze, Reverse, Extract, Replace.
- Tablet toolbar: Split, Delete, Duplicate, Speed, Freeze, Stabilize, Detach audio, Linked, Add layer, Snap, Ripple, zoom.
- Stabilize strength 0-100 (default 50), analysed in background.
- Snapping on, ripple delete on by default; split at playhead, trim handles, drag between layers, drop above top layer creates a layer. Linked clips move and cut together. Undo/redo for every edit.

**Layers, transform, blending (§4):** 16 blend modes (Normal, Multiply, Screen, Overlay, Soft light, Hard light, Darken, Lighten, Dodge, Burn, Add, Difference, Exclusion, Hue, Color, Luminosity); opacity 0-100%; transform X/Y, scale, rotation, crop, flip, fit/fill, reset; keyframes for transform, opacity, masks; layer list reorder/hide/mute/lock. PiP = scaled clip on a higher layer.

**Speed and animation (§5):** 0.25×, 0.5×, 1×, 1.5×, 2×, 4×, pitch kept; ramps Montage, Hero, Bullet, Flash in, Flash out, Custom; clip animations In (Fade, Zoom in, Slide up, Spin), Out (None, Fade, Zoom out, Slide down), Loop (Ken Burns, Shake, Pulse); freeze frame; reverse.

**Filters (§6):** 24 + None, strength slider default 80, hold to compare. Looks (13): Vivid, Warm, Cool, Cinematic, Matte, Mono, Noir, Sepia, Vintage, Film, Night, Neon, Pastel. Stylized (11): Mosaic, Blur, Glitch, VHS, Grain, Vignette, RGB split, Light leak, Halftone, Duotone, Soft glow. Per-clip effect stack, apply to all.

**Transitions (§7):** 24 + None, duration 0.1-2.0 s (default 0.6), easing Linear / Ease in-out / Ease out, apply to all cuts. Basic (8): Dissolve, Fade black, Fade white, Wipe left, Wipe down, Clock, Iris, Split. Motion (9): Slide left, Slide up, Push, Zoom in, Zoom out, Whip pan, Spin, Shake, Cube. Stylized (7): Glitch, Flash, Blur, Pixelate, Light leak, Film burn, Ink.

**Masks (§8):** None, Rectangle, Oval; invert, feather 0-40 px, corner radius; a mask limits one effect (e.g. Mosaic over a face); Follow face; manual keyframes.

**Color (§9):** Exposure, Contrast, Saturation, Temperature, Tint, Vignette (-100..+100); HSL with 8 hue ranges × (hue, sat, lum); LUT built-in (5: teal_orange, warm_film, cool_night, silver_mono, faded, `core/model/.../CubeLut.kt`) and imported `.cube` (2-129 points a side) with strength; before/after split, Auto, Reset, Paste; adjustment clips grade every layer below.

**Text (§10):** text card (full-frame, bg Black/White/Yellow/Red/Blue/Green/custom); text on any layer; font, weight, alignment, size; 12 effects (None, Outline, Shadow, Glow, Neon, Box, Gradient, Extrude, Glitch, Hollow, Retro, Marker); animation in (None, Typewriter, Fade up, Pop, Slide, Bounce, Wave, Glitch in) and out; templates (Text card, Title, Lower third, Subtitle, Callout, End credits) plus save as template; safe-area guides. Fonts limited to the 3 bundled families.

**Audio (§11):** volume 0-200%, fade in/out, before/after with waveform and loudness readout; normalization to -14 / -16 / -23 LUFS with true peak -1 dBTP; spectral-gate noise reduction with strength (default 40%); AI voice cleanup DeepFilterNet 3 (~8 MB) or RNNoise (built in), strength (default 70%); ducking default -12 dB, range -3 to -24 dB, plus "Auto-duck under speech" for music; beat markers with snapping; record voiceover to first free layer; detach audio; apply to all clips with speech.

**Auto captions (§12):** whisper.cpp; Tiny 78 MB, Base 148 MB (default), Small 488 MB, Large v3 Turbo q5_0 574 MB; listen to Main clips / Voiceover / All tracks; language auto or pick; optional translate to English; word highlight, remove fillers, new top layer; captions are clips linked to their source; styles Clean, Bold pop, Boxed, Karaoke, Minimal; position Top/Middle/Bottom, size, max 2 lines; tap word to edit, split, merge, words to check (confidence < 0.5), search and replace; `.srt` export/import; offline translation into extra caption languages.

**Edit by text (§13):** transcript with source and time; cut fillers in one tap (count shown); cut pauses over threshold 0.3-2.0 s (default 0.5); tap word/pause to cut or restore; cuts ripple through every layer; shows new length, cut count, time saved; tablet shows removed ranges as bands.

**Cutout and chroma key (§14):** AI person segmentation per frame, edge refine (default 40), hair detail (default 70); behind = layer below, blur, clear, colour. Chroma key: eyedropper, similarity (42), smoothness (18), spill (60).

**Auto-reframe (§15):** copy of project in 9:16, 1:1 or 4:5; Follow Subject / Face / Fixed; camera motion smooth-quick; keep titles in frame; crop path editable as keyframes.

**Export (§16):** 720p/1080p/2K/4K; 24-60 fps; H.264, HEVC, AV1 (disabled "Not on this phone" without encoder); quality Smaller/Recommended/High; captions Burn in / Separate `.srt` / Off; extras cover `.jpg`, `.srt`, audio-only `.m4a`, project `.otio`; size estimate formula (section 4); 4K needs a 2160p hardware encoder; background with notification, pause/resume/cancel; Saved screen.

**Ads and Pro (§17), AI models (§18), first run (§19), tablet (§20):** see sections 5-7. Out of scope v1 (§21): cloud sync, accounts, collaboration, stock media, **desktop or iOS versions**, subscriptions.

---

## 2. Implementation status

- **Issues:** 129 total, **121 closed, 8 open** (`gh issue list -R ideaconnect/clipra --state all`). 157 PRs. Work ran 2026-10-28 to 2026-11-30.
- **Milestones:** 12 (M0-M11); all still marked "open" on GitHub, but **M0, M1, M2, M3, M4, M5, M7, M10 have 0 open issues**.
  - Open per milestone: M6 1 (epic #42), M8 1 (epic #55), M9 2 (epic #61, #66), M11 1 (#78).
- **Open issues:**
  - #42 M6 epic: open exit criterion "captions for a 42 s clip with Whisper Base, styled, edited and exported burned in and as .srt" unchecked; all 6 tasks closed.
  - #55 M8 epic: exit criterion "42 s 6-layer 1080p30 export under 60 s on a mid-range phone" unchecked (no mid-range test phone; budget changed to 120 s, #199); all 5 tasks closed.
  - #61 M9 epic and **#66 Play Console** (product, prices, ads declaration, data safety): not done.
  - **#78 Release pipeline and Google Play listing**: production release not published.
  - #194 test run on attached device, #281 Play Store videos, #286 "Music archive" (a new feature request: integrate a free music archive into sounds; not in the spec).
- **Implemented in code vs only designed:** every spec feature has a closed issue and code (feature modules `feature/home|editor|effects|text|captions|audio|export|models|settings`, plus `core:*`, `ml:*`, `monetization`). Gaps found in the code:
  - "Use the phone's NPU or GPU" switch (Models screen) is stored (`core/data/.../SettingsRepository.kt` `useAccelerator`) but no runtime reads it: LiteRT runs on CPU with 4 threads (`ml/vision/.../SelfieSegmenter.kt`, `FaceDetector.kt`), whisper.cpp is a CPU-only build.
  - Subject follow via a MediaPipe object detector is "planned" (`docs/third-party.md`); Reframe's Subject mode uses the cutout person masks instead (`docs/architecture.md` §6).
  - HDR: no handling code (see section 4).
  - The arm64 fp16/dotprod whisper build recommended by the spike was not made (`ml/whisper/src/main/cpp/CMakeLists.txt` has no such variant).
  - Not shipped to Google Play yet.
- Code size (main / test lines of Kotlin+C): `core:model` 6,675 / 5,487; `core:engine` 10,982 / 10,904; `feature:editor` 8,990 / 3,641; `feature:effects` 6,249 / 1,544; `feature:captions` 4,034 / 1,640; `core:designsystem` 2,947 / 607; `feature:export` 2,245; `feature:home` 2,022; `monetization` 1,686; `feature:text` 1,597; `feature:audio` 1,477; `feature:settings` 1,102; `core:models` 933; `feature:models` 911; `core:audio` 757; `core:data` 682; `ml:vision` 626; `ml:whisper` 567; `ml:translate` 257; `ml:voice` ~1,100 own code plus vendored RNNoise (5 MB, mostly weights).

---

## 3. Project model and on-disk format (ADR 0002, `docs/adr/0002-project-format.md`)

- **File:** one JSON document per project, `<filesDir>/projects/<id>/project.json` (`core/data/.../ProjectFiles.kt`, `DataModule.kt`). Written via a temp file; autosave after each committed edit, debounced (`ProjectAutosaver.kt`). Room holds only the Home index (`core/data/.../db/ClipraDatabase.kt`, schemas in `core/data/schemas`).
- **Serializer:** kotlinx.serialization, `ProjectJson` (`core/model/.../ProjectJson.kt`): `ignoreUnknownKeys = true`, `encodeDefaults = true`, `explicitNulls = false`. `SCHEMA_VERSION = 1`, **no migrations yet**. Older docs migrate step by step on the JSON tree; newer docs throw `NewerVersionException` (refused, not misread). New fields need defaults.
- **Schema (Kotlin data classes, no separate JSON Schema file):**
  - `Project(id, name, format, layers, media, transitions, links, transcripts, captionOptions, exportSettings?, createdAtMillis, version)` (`Project.kt`).
  - `Format(ratio, layout, resolution, frameRate, background)` (`Format.kt`).
  - `Layer(id, hidden, muted, locked, clips)`; `layers[0]` is L1.
  - `Clip(id, type: Video|Photo|TextCard|Text|Caption|Audio|Adjustment, startUs, durationUs, source: MediaRef(mediaId, inPointUs, outPointUs)?, speed, transform: Keyframed<Transform>, opacity: Keyframed<Float>, blend, effects: List<Effect(type, strength, params, enabled)>, mask?, maskKeyframes, color: ColorGrade?, audio: AudioSettings, text: TextSpec?, caption: CaptionSpec?, animation?, stabilize?, cutout?, cell?)` (`Clip.kt`).
  - `MediaAsset(id, uri, kind: Video|Photo|Audio, displayName, durationUs, width, height, rotation, hasAudio, recorded, sizeBytes, takenAtMillis)`.
  - `Transition(id, layerId, cutTimeUs, type, durationUs=600000, easing)`; `LinkGroup(id, clipIds)`; `Transcript(clipId, language, words: Word(text, startUs, endUs, confidence, kind: Word|Filler|Pause), model, detected)` (word times in media time).
  - Effects, transitions, LUTs, text effects and animations are **string ids** (`Filters.all`, `Transitions.all`, `"builtin:<name>"` / `"imported:<hash>"`).
  - Times are microseconds (`Long`); colours are ARGB `Long`.
- **Media:** referenced by id + URI, never by cache path. **Media id = SHA-256 of (file size as decimal string + first 1 MB + last 1 MB)** (`core/engine/.../media/MediaInspector.kt`). Relink by fingerprint (`RelinkMedia`, `Project.withAsset`) restores clips with in/out points; a different file needs user consent.
- **Proxies and caches** (`core/engine/.../media/MediaCache.kt`, in the cache dir, all keyed by media id and rebuildable): `proxies/<id>.mp4` (720p short side H.264, key frame every 1 s, only for media above 720p, `ProxyGenerator.kt`), `thumbnails/`, `filmstrips/<id>/<n>.jpg` (1 per second), `waveforms/<id>.peaks` (1 byte / 20 ms), `voice/*.wav` (mono 48 kHz recorded, cleaned, mixes, gated), `reversed/`, `sounds/<id>.wav` (PCM decodes below Android 12), `analysis/<id>.speech|.beats`, `stabilize/<id>.motion`, `cutout/<id>.masks` (8-bit 256×256 per frame, deflated).
- **Other user data outside project.json:** imported LUTs in app storage as `<hash>.cube` + `<hash>.name` (`LutLibrary.kt`); voiceover recordings in `files/recordings` (`VoiceRecorder.kt`, AAC .m4a mono 48 kHz, referenced by `file://` URI); saved text templates in DataStore (`TextTemplateRepository.kt`); settings and Pro entitlement in DataStore.
- **Could a desktop app read/write the same files?** The format is plain JSON and `core:model` is a **pure JVM module** (`clipra.jvm.library`, depends only on kotlinx.serialization; uses `java.util.Locale`, `java.util.UUID`, `java.net.URLEncoder`), so a JVM desktop app could use it unchanged; a non-JVM app would have to re-implement the schema from the data classes. Android-specific parts:
  - `MediaAsset.uri` holds **`content://` URIs** (photo picker / SAF with persistable grants, `MediaImporter.kt`) or `file://` paths inside Android app storage. These don't resolve on a desktop, so every clip would open as Missing media. The fingerprint relink flow is the existing way back.
  - Imported LUTs and recordings live outside the project, so a moved project loses them.
  - There is no project export/import or bundle format today; `.otio` export is the only interchange (`core/model/.../export/Otio.kt`; video track per layer, LinearTimeWarp, media by URI, text/captions in metadata).

---

## 4. Media engine (ADR 0001, `docs/spikes/engine.md`, `docs/architecture.md` §4)

- **Pipeline:** Media3 1.11 does the clock and preview (`CompositionPlayer`), decoding, encoding and muxing (`Transformer`), and audio mixing. Clipra draws every layer itself in one Media3 `GlEffect`, `LayerCompositor` (`core/engine/.../render/LayerCompositor.kt`, 1,148 lines). A composition is **one blank video sequence** as long as the timeline (export: an image; preview: a generated blank H.264 clip, `BlankAvc.kt`/`CanvasClips.kt`) carrying the compositor, plus **one audio sequence per layer** with gaps. Media3's own multi-sequence compositor is unused (alpha blending only, not replaceable in Transformer).
- **Compositor:** clears to background, draws L1 up. Each active video clip has its own `MediaCodec` decoder on its own thread into an external OES texture, copied at once into a compositor-owned texture (≤ 2× frame long side), 2 frames ready ahead (`VideoFrameSource.kt`). Photos, text and captions are bitmaps → textures. `ClipGeometry` (core:model) computes quad corners shared with editor handles. Per clip: stabilization correction → grade → filters (stack, masked) → cutout → blend (Normal = fixed alpha; others ping-pong shader). Adjustment clips run grade/filters/mask over the canvas so far. Transitions: both clips drawn into textures, combined by the transition shader. Reversed clips: `ReversedFrameSource` (≤ 128 MB frame cache per clip) plus pre-rendered reversed proxies for preview. `StillRenderer` draws single frames (thumbnails, cover). `ProjectRender.kt` maps `Project` → `RenderTimeline`.
- **Shaders:** **GLSL ES 1.0** (`precision mediump`, `texture2D`, `gl_FragColor`), held as Kotlin string constants in `core/engine/.../render/Shaders.kt` (767 lines): `VERTEX`, `CLIP_EXTERNAL` (`samplerExternalOES`, Android-specific), `CLIP_2D`, `BLEND` (16 modes, W3C Compositing formulas), `GRADE` (line-by-line port of `ColorMath`, LUT as a tiled 2D texture), `FILTER` (all 24 filters via uniforms), `BLUR` (2-pass Gaussian), `TRANSITION` (all 24 in one shader, `uType` switch), `CUTOUT` (person mask + chroma key), `COPY`: 10 programs. Filters follow the design's CSS recipes folded into a colour matrix plus sampling mode and overlay (`FilterRecipes.kt`, 292 lines, pure Kotlin). Noise effects use a `sin()` hash, which varies by GPU.
- **Text and captions:** drawn with Android Canvas into bitmaps at output size (`TextRenderer`, `TextEffectPainter`, `TextMotionPainter`, `CaptionRenderer`), using the bundled variable fonts' weight axis. Text animations split into per-frame pieces. This part isn't portable as is.
- **Animations, keyframes, speed:** pure functions in core:model (`Animations.kt`, `Keyframes.kt`, `SpeedCurve.kt`: ramps in ~0.1 s media steps, `rampSteps` 32). Sound speed via Media3 `setSpeed` with pitch kept (Sonic).
- **Audio:** `ClipGain` (a Media3 AudioProcessor: volume, fades, normalization gain, peak limiter, ducking envelope). Own BS.1770-4 loudness meter, spectral gate, FFT, speech detector, beat detector in `core:audio` (pure Kotlin math). Waveform peaks every 20 ms.
- **Colour:** 8-bit RGBA (`useHighPrecisionColorComponents = false` in `LayerCompositor.kt`), SDR BT.709 assumed. Spike: "SDR BT.709 only. HDR sources are tone-mapped or rejected, decided in M8". No HDR, 10-bit or tone-mapping code found. Colour-tag correctness (BT.601 vs 709) was an issue (#201); premultiplied vs straight alpha matters (spike).
- **Proxies:** 720p short side H.264, 1 s GOP, made at import in the background, one at a time; export always reads originals.
- **Export** (`core/engine/.../export/ExportRenderer.kt`, `core/model/.../export/ExportSettings.kt`): MP4 via Transformer, video `video/avc|hevc|av01`, audio AAC. Bitrate = base H.264 at ≤30 fps (720p 7.5, 1080p 12, 1440p 24, 2160p 45 Mbps) × 1.5 if fps > 30 × quality (0.6 / 1.0 / 1.6) × codec (H.264 1.0, HEVC 0.6, AV1 0.5). Size MB = Mbps × seconds / 8 + 1.3 MB audio. Output size = project ratio at the chosen short side. Encoder capability check via `MediaCodecList`; frame rate set on the encoder (`FrameRateEncoderFactory`, #228); metadata replaced with export time (#219); missing-media check before export (#212); cover JPEG, `.m4a` (AAC track copied), `.srt`, `.otio` saved after the video. Foreground service with pause, resume, cancel.

---

## 5. AI features (ADR 0003, ADR 0007, `core/models/.../ModelCatalog.kt`, `docs/architecture.md` §6)

| Model | Purpose | Runtime (Android) | Size | Source (pinned) | License | Desktop runtime? |
|---|---|---|---|---|---|---|
| Whisper ggml tiny / base / small / large-v3-turbo-q5_0 | Captions, edit by text, language detection, translate-to-English | whisper.cpp v1.9.5 via JNI (`ml/whisper`, `whisper_jni.cpp` 203 lines), CPU, 4 threads, greedy, token timestamps | 77,691,713 / 147,951,465 / 487,601,967 / 574,041,195 B | HF `ggerganov/whisper.cpp` @ `5359861c…` | MIT | whisper.cpp is plain C/C++ and builds on Linux/Windows **(outside repo)**; the JNI glue works on any JVM |
| DeepFilterNet 3 (`DeepFilterNet3_onnx.tar.gz` → enc/erb_dec/df_dec .onnx + config.ini) | AI voice cleanup | ONNX Runtime Android 1.31.0 (telemetry removed/disabled); libDF DSP ported to Kotlin (`ml/voice/.../DeepFilterNet.kt`, no Android imports) | 7,983,136 B download, ~8.6 MB unpacked | GitHub `Rikorose/DeepFilterNet` @ `978576aa…` (v0.5.6) | MIT or Apache-2.0 | ONNX Runtime has official desktop builds and a Java API **(outside repo)**; `ai.onnxruntime.*` code is the same API. Check its Windows telemetry **(outside repo)** |
| RNNoise v0.2 | Lite voice cleanup | Vendored C + weights via JNI (`ml/voice/src/main/cpp/rnnoise`, `rnnoise_jni.c`) | built in (~5 MB source dir) | xiph/rnnoise | BSD-3-Clause | Portable C |
| MediaPipe selfie segmenter `float16/1` | Person cutout (256×256 mask per frame) | LiteRT 2.3.0 Interpreter, CPU 4 threads, own pre/post-processing | 249,537 B, built into APK | `storage.googleapis.com/mediapipe-models/image_segmenter/selfie_segmenter/float16/1` | Apache-2.0 | `com.google.ai.edge.litert:litert` is an Android AAR; desktop needs the TFLite/LiteRT C library or another runtime **(outside repo)** |
| MediaPipe BlazeFace short range `float16/1` | Follow face (128×128, 896 anchors) | LiteRT | not recorded | `mediapipe-models/face_detector/blaze_face_short_range/float16/1` | Apache-2.0 | same as above |
| MediaPipe full-range BlazeFace (`face_detection_full_range_sparse.tflite`) | Reframe Face mode (192 px input) | LiteRT | not recorded | `mediapipe-assets/.../face_detection_full_range_sparse.tflite?generation=1782183500697062` | Apache-2.0 | same as above |
| Firefox Translations "base-memory" models en↔pl, en↔de (model .intgemm.alphas.bin + vocab .spm + lex shortlist, gzipped) | Offline caption translation (pivot via English) | Marian NMT browsermt fork @ `2781d735` via JNI (`ml/translate`, `marian_jni.cpp` 204 lines), int8 CPU (ruy on arm64, intgemm on x86_64) | ~25 MB download, ~36 MB unpacked per direction | `storage.googleapis.com/moz-fx-translations-data--303e-prod-translations-data/models/<pair>/<run>/exported/` | MPL-2.0 (model data, allowed only downloaded and unmodified, ADR 0007) | Marian browsermt builds on x86_64 with intgemm (the repo already builds it for the x86_64 emulator); desktop Linux/Windows builds exist upstream **(outside repo)** |
| (none) Stabilization | Shi-Tomasi + pyramidal Lucas-Kanade + RANSAC similarity on 320 px grey frames | Pure Kotlin `ml/vision/.../MotionEstimator.kt` (378 lines) | - | - | own code | Portable as is |

- Rules: models are downloaded only from official sources, pinned (never `main`/`latest`), SHA-256 checked, never hosted or mirrored by Clipra; Wi-Fi only by default; resumable range downloads (`ModelDownloader.kt`, pure JVM), own tar reader (`TarReader.kt`); sizes shown in decimal units.
- No runtime may send telemetry (MediaPipe Tasks rejected #50; ML Kit translation rejected, ADR 0007; ONNX Runtime 1DS telemetry stripped).
- Spike numbers (emulator, x86_64 desktop CPU): 42 s English tiny 1.7 s, base 3.7 s, small 11.0 s; Polish base 4.9 s (32% WER), small 17.9 s (26% WER); base uses ~315 MB. Galaxy S9: Whisper base 42 s in 11.9 s, DeepFilterNet 10 s in 1.0 s (`docs/release/performance.md`).
- Transcription logic in `core/engine/.../media/Transcriber.kt` (Android-bound: decoding), with pure parts in `ml/whisper/.../WordTiming.kt`, `LanguageChoice.kt` and `core/model/.../TextCuts.kt`, `Captions.kt`, `CaptionText.kt`, `Srt.kt`.

---

## 6. UI and layout

**Tablet boards** (1280×800 dp, `design/screens/tablet/*.png`, `design/static/Tablet*.html`, `design/canvas/Tablet*.dc.html`):
- `TabletHome`: project grid with an inline New project panel, crown "Go Pro" (state `9x16-split3`).
- `TabletEditor`: tool rail, media bin, preview, inspector (Clip, Color, Audio, Speed, Animate), full timeline (states `color-tab`, `audio-tab`, `speed-tab`, `animate-tab`, `after-split`).
- `TabletEffects`: filter and transition library, effect stack with mask (`transitions`).
- `TabletText`: templates, effects, text inspector.
- `TabletCaptions`: transcript, language chips, Style and Transcribe tabs (`transcribe-tab`).
- `TabletAudio`: audio sources, cleanup inspector, ducking and beats for music (`music-selected`).
- `TabletTranscript`: edit by text with cut bands on the timeline (`nothing-cut`).
- `TabletExport`: export settings with preview, extras, ad notice (`720p-h264`).
- `TabletAd`: fullscreen landscape ad, both slots (`closable`).
- `TabletPro`: Clipra Pro dialog (`owned`).

Phone has 23 boards plus 27 phone states; 6 flow strips in `design/screens/flows/`.

**TabletEditor layout** (`design/canvas/TabletEditor.dc.html`, `design/design-system.md` Layout):
- Frame 1280×800: 28 dp status area, **52 dp header** (44 dp close, project name, `16:9 · 4K` format line, undo/redo, Export).
- **Main row 400 dp tall:** tool rail **72 dp** (items 64×58, active tile `#2B2716`; Media, Audio, Text, Effects, Transitions, Captions) | media library **300 dp** | preview **flex** (≈588 dp; padding 12/24; 16:9 frame 540×304; transport prev frame / play / next frame / full screen) | inspector **320 dp** (5-tab segmented control, keyframe button, sliders).
- **Timeline 320 dp tall**, background `#111114`: a 48 dp toolbar (44 dp tool buttons: Split, Delete, Duplicate, Speed, Freeze, Stabilize, Detach audio, Linked, Add layer; Snap and Ripple pills 36 dp; zoom slider 120 wide), then a **120 dp layer header column** (`#141417`) and lanes at **48 px per second**. Lane top/height (tokens): L6 26/24, L5 56/28, L4 90/34, L3 130/56, L2 192/32, L1 230/32. Clips radius 7, trim handles 12 dp.
- Breakpoint used on Android: tablet layout when window ≥ 840 dp wide and ≥ 560 dp high in landscape (`WindowLayout`, #68); phone and tablet share view models; feature panels plug into the editor as `TabletPanels`.

**Fonts** (`core/fonts/src/main/res/font`, from google/fonts, SHA-256 pinned in `docs/third-party.md`): Bricolage Grotesque (variable opsz/wdth/wght; display 700/800), Geist (variable wght; UI 400-700), Geist Mono (variable wght; measurements 400-600). All **SIL OFL 1.1**, bundled, never downloaded. The same files render text clips.

**Design tokens** (`design/tokens.json`): dark only; background `#0D0D0F`, surfaces `#131316` / `#17171A` / `#1F1F23`; single accent `#FFD23F` (on-accent `#141210`); green `#8FE388` only for "on device"; clip colours text `#A8431A`, photo `#5B45C4`, caption `#1F4FC2`, music `#0E4F49` / wave `#5EE0C8`, voice `#5A2238` / wave `#FF9CC2`, adjustment hatch; danger `#FF8A70`, cut band rgba(255,90,54,0.2). Type scale: screen title 22/700, hero 34/800, brand 26/800, header 15/600, section label 13/600, body 14/500, caption 12/400, button 15/700, meta mono 11, clip label mono 10/600. Radii chip 999, card 16/20, button 14/16, segment 10/14, clip 7, thumb 6. Spacing 2-32. Sizes: touch target 48, primary button 56, secondary 48, segment 44, chip 36, switch 48×28 knob 22. Timeline 32 px/s phone, 48 px/s tablet. Icons: inline stroke 1.8-2.2, 24 grid, no emoji; filled crown only for Pro. Theme implemented in `core/designsystem` (`ClipraTheme.colors/.typography/.shapes`, `ClipraIcons`, icons drawn from the design SVGs, no third-party license).

---

## 7. Monetization (ADR 0004, `docs/product/monetization.md`)

1. Free with **two fullscreen interstitials per successful export**: Ad 1 once the render has started, Ad 2 at finish only if the user is still on the progress screen; never back to back (Ad 2 skipped if Ad 1 closed < 30 s before), never while editing, never blocking the export, skipped if offline or not loaded in 2 s, no ads anywhere else; rules in `monetization/.../ads/AdGate.kt` (pure Kotlin, 108 lines).
2. SDKs: Google Mobile Ads Next-Gen SDK 1.5.0, UMP 4.0.0 consent (EEA/UK, "Ad privacy choices"), Play Billing 9.1.0: all closed, Android-only Google SDKs.
3. **Clipra Pro** = non-consumable `clipra_pro`, 10 PLN (price always from Play), removes ads only, nothing else gated; scoped to the Google account.
4. Verify signature on device (no backend), grant at once, acknowledge within 3 days, restore on every start, revoke on refund, cache entitlement in DataStore for offline use; Pro users never initialise the ads SDK.
5. Play Console setup (#66) and production release (#78) are still open.

---

## 8. Platform-independent logic worth porting

**`core:model`: 6,675 lines main, 5,487 lines tests, pure JVM** (`core/model/build.gradle.kts` uses `clipra.jvm.library`, only kotlinx.serialization):
- Model and format: `Project.kt` 241, `Clip.kt` 465, `Format.kt` 85, `ProjectJson.kt` 62, `Microseconds.kt`, `Cells.kt` 63 (mosaic), `ClipGeometry.kt` 115 (quad corners and handles).
- Edit commands and undo/redo (`edit/`, about 2,300 lines): `EditCommand.kt` (`EditCommand`, `AllOf`, `EditRejected`), `EditHistory.kt` (unlimited undo; stacks of immutable projects), `ClipCommands.kt` 504, `CaptionCommands.kt` 325, `EffectCommands.kt` 217, `CaptionTranslation.kt` 169, `CutTimeRanges.kt` 111, `RelinkMedia.kt` 111, `LayerCommands.kt` 109, `KeyframeCommands.kt` 100, `TransitionCommands.kt`, `MosaicCommands.kt`, `Links.kt`, `LinkCommands.kt`, `Snapping.kt`, `FollowFace.kt`, `SetCutout.kt`, `SetStabilize.kt`, `TextCommands.kt`, `ApplyTextTemplate.kt`, `ColorCommands.kt`, `AddAdjustment.kt`.
- Timeline and rendering math: `Keyframes.kt` 127, `Animations.kt` 157, `SpeedCurve.kt` 202, `Transitions.kt` 139 (ids, easing, keep-on-cut), `Filters.kt`, `ColorMath.kt` 225 (CPU reference of the grade shader), `CubeLut.kt` 210 (`.cube` parser and built-in LUTs), `CutoutMath.kt` 167 (mask alpha, chroma key, despill, key guess), `Stabilizing.kt` 216, `FaceTracking.kt` 213, `Reframe.kt` 347.
- Captions and edit by text: `Captions.kt` 264, `CaptionText.kt` 108, `TextCuts.kt` 138 (`CutChoices`), `Srt.kt` 102, `TextTemplates.kt` 112, `Fillers` (in `Project.kt`, EN/PL/DE/ES/FR).
- Export: `export/ExportSettings.kt` 131 (bitrate and size formula), `ExportWork.kt` 93, `LeftOut.kt` 66, `Otio.kt` 252.

**Pure Kotlin elsewhere (no Android/Google imports), ≈5,200 lines:**
- `core:audio` 757: `LoudnessMeter.kt` (BS.1770-4/R128), `SpectralGate.kt`, `AudioAnalysis.kt` (speech and beat detection). Pure code, but the module builds as an Android library.
- `core:engine`: `Shaders.kt` 767 (GLSL strings), `FilterRecipes.kt` 292, `CutoutMasks.kt` 200 (mask file format), `BlankAvc.kt` 174 (H.264 bitstream writer), `WavFile.kt` 131, `MediaCache.kt` 112 (cache layout), `LiveEdits.kt` 73, `PauseGate.kt` 31. `ProjectRender.kt` (444) and `RenderTimeline.kt` (223) only import `android.graphics.Bitmap`, so they are close to portable.
- `core:models`: `ModelCatalog.kt` 288 (manifest with URLs, sizes, SHA-256), `ModelDownloader.kt` 204, `ModelStore.kt` 52, `TarReader.kt` 94.
- `core:data`: `ProjectFiles.kt`, `ProjectAutosaver.kt`, `ProjectSession.kt`, `CellPictures.kt` (~240).
- `ml:voice`: `DeepFilterNet.kt` 336 (libDF DSP port), `Fft.kt` 98, `Resampler.kt` 100, `OnnxDeepFilterModel.kt` 70 (ORT Java API), `RnNoise.kt` 85 (JNI wrapper).
- `ml:vision`: `MotionEstimator.kt` 378. `ml:whisper`: `Whisper.kt` 187 (JNI wrapper), `WordTiming.kt` 152, `LanguageChoice.kt` 25. `ml:translate`: `Marian.kt` 53 (JNI wrapper).
- `monetization`: `AdGate.kt` 108, `Entitlement.kt`. `feature:editor`: `timeline/TimelineGeometry.kt` 104. `feature:home`: `HomeFormat.kt` 78.
- JNI C/C++ glue (`whisper_jni.cpp`, `marian_jni.cpp`, `rnnoise_jni.c`) is standard JNI; the CMake files target the Android NDK (arm64-v8a, x86_64) and download sources pinned by SHA-256 at build time.
- The design canvas scripts also hold reference rules (`design/canvas/Export.dc.html` size estimate, `Transcript.dc.html` filler and pause cutting, `Models.dc.html` storage maths, `Editor.dc.html` / `TabletEditor.dc.html` timeline geometry, `AdStart.dc.html` countdown).

**Android-bound (would need rewriting):** Media3 composition, preview and export (`CompositionFactory`, `PreviewPlayer`, `ExportRenderer`, `ExportManager`), `MediaCodec` frame sources, EGL/OES textures, Android Canvas text rendering, `MediaInspector` (ContentResolver, MediaMetadataRetriever, EXIF), `MediaImporter` (persistable URI grants), WorkManager jobs, foreground services, MediaStore output, `VoiceRecorder` (MediaRecorder), LiteRT AAR, ads/consent/billing, Hilt/Room/DataStore wiring, all Compose UI (`feature:*`, `core:designsystem`).

---

## 9. Other things a desktop port must know

- **Localisation:** English and Polish everywhere: about 1,029 EN / 1,019 PL string and plural entries in `res/values*/strings.xml`; Play listing and privacy policy in EN and PL (`app/src/main/play/`, `docs/release/privacy-policy*.md`). Polish strings were shortened where they didn't fit (#76, #237). Seconds and dB follow the user's number format; timecodes keep the point. Sentence case; feature names fixed ("Edit by text", "Cutout", "Auto captions", "Clipra Pro", "AI models"); regular hyphen, never an em dash.
- **Accessibility** (`design/design-system.md`, #75): 48 dp touch targets (timeline 28 dp lanes are the exception, with the Layers list as the alternative); text contrast ≥ 4.5:1; content descriptions on icon-only controls; timeline clips announce type, name, duration, layer, linked/selected; switches have `role=switch`; disabled options stay visible and say why (e.g. AV1). Checked on device with Compose a11y checks / ATF. The desktop will also need keyboard and focus handling, which the mobile design doesn't specify.
- **Performance budgets** (`docs/architecture.md` §11, `docs/release/performance.md`): cold start < 1.5 s; timeline scroll 60 fps with 6 layers; preview real time at 1080p with 3 video layers and 2 effects (≥ 27 fps); export 1080p30 42 s 3 layers < 120 s; Whisper base 42 s < 20 s; reversed layer and cutout in real time. The S9 (Android 10) run on 2026-11-18 held all of them except timeline scrub, which missed by 0.4 ms in one run (export 61 s, Whisper 11.9 s, preview 30 fps, memory peak 466 MB PSS).
- **Testing approach:** JVM unit tests for model, commands, formulas, ad rules, entitlement (204 `*Test.kt` files overall). **Golden-image GL tests** (13 classes, e.g. `BlendGoldenTest` against a CPU implementation, `ColorGoldenTest` against `ColorMath`, `TransitionGoldenTest`; 118 golden PNGs plus audio and video in `core/engine/src/androidTest/assets/golden`). Noise-based effects are compared by colour distribution (`Offscreen.likeness`, 3×4 grid), not per pixel. Colour checks allow tolerances (preview 28 levels, export 8). Roborazzi screenshot tests (154 reference PNGs, 52 of them Polish). Translation tests use chrF ≥ 50. Benchmarks via Macrobenchmark and `scripts/perf/budgets.py`.
- **License policy (ADR 0006):** app Apache-2.0; only permissive deps; fonts OFL; **no GPL/AGPL; LGPL only as a separately loaded library after review**; MPL-2.0 model data only when downloaded and unmodified; every dep in `docs/third-party.md` and on the in-app licenses screen (`OpenSourceComponents`, `LicensesTest`). Any desktop media backend (FFmpeg, GStreamer, codecs) has to pass this. FFmpeg is listed only as a dev tool.
- **Privacy:** no analytics; network only to model hosts (Hugging Face, GitHub, Google storage, Mozilla registry), ads and billing; runtimes with telemetry must have it removed.
- **Spec explicitly lists "Desktop or iOS versions" as out of scope for v1** (`docs/product/spec.md` §21). There is no desktop ADR yet.
- **Known engine pitfalls recorded:** decoder instance limits, backward-seek cost (1 s GOP proxies), reverse playback cost (#229), audio decode stalls (#243, #268), encoder frame-rate and bitrate (#228), colour-tag mismatches (#201), premultiplied alpha in text, export metadata leakage (#219), missing-media handling (#212-#217).
- **Branding:** IDCT logo on About is not Apache-licensed (`docs/third-party.md`); the app logo is in `design/logo/`.

# Glossary

The words Clipra Desktop uses in code, docs, issues and the UI. Most come from the mobile app (`ideaconnect/clipra`); desktop-only terms are marked. Feature names are fixed and keep their capitals in the UI: Edit by text, Cutout, Auto captions, AI models.

## Projects and media

- **Project**: one edit: its format, layers, clips, media, transitions, links, transcripts and settings. Stored as one `project.json` (ADR 0003). Never "timeline file" or "document".
- **Project library** (desktop; `Library` in code): the app-managed folder of projects shown on Home (`$XDG_DATA_HOME/clipra/projects`).
- **Media library**: the editor's column next to the tool rail with the project's media (This project) and the computer's files (Files; Gallery on mobile). Import adds media there, and its items drag onto any layer. The column shows the panel of the tool chosen on the rail (Audio, Text, Effects, Transitions, Captions).
- **Format**: the project's ratio (9:16, 16:9, 1:1, 4:5, 4:3, 21:9), mosaic layout, resolution (HD, FHD, 2K, 4K, named by the short side), frame rate (24, 25, 30, 50, 60) and background.
- **Background**: what fills the frame where no clip covers it, and the colour of new text cards: Black, White, Yellow or Blur. **Blur** ("Blurred fill" in the desktop's New project) fills it with the lowest video or photo, scaled to cover the frame or its cell and blurred; its cards are black.
- **Mosaic layout** and **cell**: a split-screen layout (Single, Split 2, Split 3, 2×2, 3×3) and one of its areas, which clips drop into.
- **Media asset** (`MediaAsset`): a source file used by the project: video, photo or audio.
- **Media id** or **fingerprint**: SHA-256 of the file size (as decimal text), the first and the last MiB (1,048,576 bytes). It identifies a file across moves and devices.
- **Missing media**: a media asset whose file cannot be found. **Relink** finds it again by fingerprint.
- **Original**: the user's source file. Export always reads originals.
- **Proxy**: a smaller copy of an original (1080p on the short side on desktop, key frame every second) used for editing when the original cannot be decoded in real time. Setting: Auto, Always, Off.
- **Cache**: proxies, thumbnails, filmstrips, waveforms, analysis and cutout masks, keyed by media id, always rebuildable.

## Timeline

- **Timeline**: the project's time axis with its layers. Times are microseconds (`i64`, "us").
- **Layer**: a track. **L1** is the bottom layer; higher layers cover lower ones; every layer plays sound. A layer has only hide, mute and lock. Never "video track" or "audio track": any content can go on any layer.
- **Clip**: one item on a layer: Video, Photo, Text card, Text, Caption, Audio or Adjustment. A clip has a start, a duration and, for media clips, a source range (in point, out point).
- **Adjustment clip**: a clip whose colour grade, filters and mask apply to every layer below it.
- **Linked clips** (`LinkGroup`): clips that move and cut together, for example a video and its detached audio, or captions and their source. Moves, deletes, ripples, Copy, Cut and snapping take everything linked to a clip, as far as the links reach (the **linked chain**), so a detached sound's captions go with its video.
- **Selection**: the selected clips. A click selects one clip; Ctrl+click or Shift+click adds a clip or takes it out; a rectangle dragged over the lanes (the **marquee**) or Ctrl+A selects several. The first clip of the selection is the one the inspector shows. A move, Delete, Cut, Copy, Split and a change in the inspector take the whole selection.
- **Playhead**: the current time. **Split** cuts each selected clip that the playhead crosses, at the playhead.
- **Snap**: magnetic alignment to cuts, the playhead and beat markers. **Ripple**: deleting a clip closes its gap on its layer, and everything linked to the clips after it, as far as the links reach, moves with them; a caption is deleted alone and never ripples. Trimming never ripples.
- **Transition**: an effect over a cut between two clips on one layer, with a type, duration and easing.
- **Keyframe**: a value at a time for transform, opacity or a mask; values in between are interpolated.
- **Speed**: a constant speed (0.25× to 4×) or a **speed ramp** (Montage, Hero, Bullet, Flash in, Flash out, Custom). Pitch is kept.
- **Freeze frame**, **Reverse**, **Detach audio** (named Extract on the phone), **Replace**: clip tools as on mobile.

## Look

- **Effect**: an entry in a clip's effect stack: a **filter** (24, Looks and Stylized) with a strength.
- **Blend mode**: how a clip combines with the layers below (16 modes, W3C compositing formulas).
- **Colour grade** (`ColorGrade`): exposure, contrast, saturation, temperature, tint, vignette, HSL and a **LUT** (built-in or an imported `.cube` file).
- **Mask**: a rectangle or oval that limits one effect, with invert, feather and corner radius; it can **follow a face**.
- **Cutout**: AI person segmentation that removes the background behind a person. **Chroma key**: removal of a colour (green screen).
- **Auto-reframe**: a copy of the project in another ratio with a crop path that follows a subject or a face.
- **Stabilize**: motion analysis and correction of camera shake, strength 0 to 100.

## Text and captions

- **Text card**: a full-frame text clip with a background. **Text**: a text clip over other layers. Both have a font, an effect (11, or none) and animations.
- **Text template**: a saved text style (Title, Lower third, Subtitle, Callout, End credits, or the user's own).
- **Auto captions**: captions made from speech by Whisper, with a style (Clean, Bold pop, Boxed, Karaoke, Minimal).
- **Transcript**: the words, fillers and pauses of a clip with their times (`Word`, kind Word, Filler or Pause), in media time.
- **Edit by text**: editing the video by deleting words, fillers and pauses from the transcript; cuts ripple through every layer.
- **Filler**: a word like "um" or "yyy", listed per language.

## Audio

- **Normalization**: loudness to a target (-14, -16 or -23 LUFS) with a true peak limit of -1 dBTP.
- **Noise reduction** (spectral gate), **AI voice cleanup** (DeepFilterNet 3, or RNNoise as the lite option), **ducking** (lowering music under speech), **beat markers**, **voiceover** (a recording added to the first free layer).

## Export

- **Export**: rendering the project from originals into an MP4 (H.264, HEVC or AV1 with AAC), with quality Smaller, Recommended or High, or a custom bitrate in Mbps (Custom; on mobile, the Custom bitrate switch), and extras (cover `.jpg`, `.srt`, audio-only `.m4a`, project `.otio`).
- **Only sound**: a project with something to hear and nothing to see. It exports a **sound file** (WAV, 16-bit stereo, at a **sample rate** of 44.1 or 48 kHz) instead of a video. Not the audio-only extra, the `.m4a` saved next to a video.
- **Export defaults**: the codec, quality and captions a project's first export starts with, chosen in Settings. The resolution and frame rate follow the project's format; a project that was exported keeps its own export settings.
- **Snapshot** (desktop): the copy of the project an export renders from, so editing can continue.
- **OpenH264** (desktop): Cisco's H.264 encoder, the software fallback when the GPU cannot encode H.264. Never shipped: downloaded from Cisco only when the user asks, turned on and off in Settings, loaded by FFmpeg at run time. In the UI next to "OpenH264 Video Codec provided by Cisco Systems, Inc.". Never "openh264 plugin" or "codec pack".

## AI models

- **AI models**: the downloadable models (Whisper sizes, DeepFilterNet 3, translation pairs) and the bundled ones (MediaPipe segmenter and face detectors, RNNoise).
- **Model catalog**: the pinned list of model URLs, sizes and SHA-256 sums.
- **On device**: the promise that media, transcripts and edits never leave the machine.

## Engine (desktop)

- **Shared device**: the one Vulkan device the app creates, with video queues, used by FFmpeg, the compositor and the UI.
- **Compositor**: the GPU pass that draws every layer of one frame, L1 up.
- **Render graph**: the per-frame plan the engine derives from the project: which clips, which source frames, which passes.
- **Golden image**: a reference picture a rendering test compares against, within a tolerance.
- **Reference machine**: the Strix Halo machine the main budgets are set on. **Minimum machine**: the weaker machine (Suseł, Radeon 760M) with its own budgets.

# Clipra Desktop architecture

How the app is built. The decisions behind it are in `docs/adr/`; the research in `docs/research/`. Names follow `GLOSSARY.md`.

## 1. Platform

- Linux x86_64, Wayland (KDE Plasma is the test desktop). Windows 10 22H2 and 11 after v1; nothing in v1 may prevent it (ADR 0006).
- Vulkan 1.3 with video queues where available. AMD RDNA2 or newer is supported; NVIDIA and Intel are expected to work through the same code.
- Rust stable (edition 2024), pinned in `rust-toolchain.toml`.

## 2. Crates

```
crates/
  clipra-model     project model, commands, undo, maths (pure, serde)
  clipra-media     FFmpeg bindings and wrapper, probing, fingerprints
  clipra-gpu       shared Vulkan device, WGSL shaders, compositor passes
  clipra-text      text and caption layout and rendering
  clipra-audio     mixing, time stretch, DSP, audio I/O
  clipra-engine    render graph, preview player, export, proxies, caches, jobs
  clipra-ml        whisper.cpp, ONNX Runtime, Marian; model catalog and downloads
  clipra-platform  directories, portals, notifications, network state, the agents' socket, the GPU's render node
  clipra-control   AI agents: the MCP server (clipra --mcp), its tools, the link to the window
  clipra-ui        Slint UI and view models
  clipra           the binary
  clipra-bench     the performance budgets' runs (cargo xtask budgets), not shipped
xtask/             developer tasks
```

Dependency direction (an arrow means "may depend on"):

```
clipra -> clipra-ui -> clipra-control -> clipra-engine -> clipra-gpu, clipra-media, clipra-audio, clipra-text, clipra-ml -> clipra-model
                \-> clipra-platform                                                           clipra-ml -> clipra-audio
```

Rules:

- `clipra-control` never depends on the UI: the window implements its `Host` seam (`clipra-ui`'s `control.rs`).
- `clipra-ml` uses `clipra-audio` for the libDF signal processing around DeepFilterNet 3 (`DeepFilterModel`); `clipra-audio` knows nothing of the AI runtimes.
- `clipra-media` uses `clipra-platform` for one thing: the device file of the GPU's render node, which VA-API is opened on.
- `clipra-model` has no I/O, no threads and no GPU. Everything in it is a pure function of its inputs and is unit tested; it is the port of the mobile `core:model`.
- Only `clipra-ui` depends on Slint. Only `clipra-platform` contains `cfg(target_os)` code. `clipra-engine` never depends on the UI.
- GPU features (video queues, codecs, formats, limits) are queried at run time and described by a `GpuCaps` value; no code checks a vendor name to decide behaviour.

## 3. Project model (`clipra-model`)

- The mobile schema, version 1 (ADR 0003): `Project`, `Format`, `Layer`, `Clip`, `MediaAsset`, `Transition`, `LinkGroup`, `Transcript`, `CaptionOptions`, `ExportSettings` and their parts, with the mobile JSON names, defaults and omission rules (`serde` with `#[serde(default)]`, skip `None`).
- Times are microseconds (`i64`), colours ARGB (`i64` in JSON, as Kotlin `Long`).
- Edits are `EditCommand`s: a command takes a `Project` and returns a new `Project` or an `EditRejected`. `EditHistory` keeps stacks of immutable projects (unlimited undo, as on mobile). Projects are shared as `Arc<Project>`; commands clone only what they change.
- Also here: keyframe interpolation, clip animations, speed curves and ramps, transition ids and easing, filter recipes, colour maths (the CPU reference of the grade shader), `.cube` LUT parsing and built-in LUTs, cutout and chroma maths, stabilization and face tracking smoothing, reframe paths, captions, `.srt`, edit by text cuts, fillers, text templates, export settings and size estimate, `.otio` writer, clip geometry (quad corners shared by preview handles and the compositor).

## 4. Media (`clipra-media`)

- `clipra-media-sys`: `bindgen` bindings to FFmpeg 9.x (`libavformat`, `libavcodec`, `libavutil`, `libswresample`, `libswscale`), including `hwcontext_vulkan.h`. Linked dynamically. Development builds use the system FFmpeg; release builds use the one `xtask ffmpeg` builds (LGPL only).
- A safe wrapper: `Demuxer`, `VideoDecoder`, `AudioDecoder`, `VideoEncoder`, `AudioEncoder`, `Muxer`, `Frame` (CPU, `AVVkFrame` or a VA surface), `HwDevice` (FFmpeg's Vulkan context built from our device, and VA-API on the same GPU: `HwDevice::vaapi`, opened on first use).
- VA-API (`vaapi.rs`): FFmpeg can't derive a VA-API device from a Vulkan one, so it is opened (`av_hwdevice_ctx_create`) on the render node of the shared device, `GpuCaps::render_node` (from `VK_EXT_physical_device_drm`), whose device file `clipra-platform` finds; never the first node. What its encoders take is asked from libva, loaded at run time (FFmpeg built with VA-API links it already; nothing is linked at build time, so the Windows build is unchanged): per codec, the profile and entry point FFmpeg's encoder takes, and the largest surface of that configuration (FFmpeg's `av_hwdevice_get_hwframe_constraints`) with the alignment FFmpeg rounds a picture up to first (16 for H.264, 64 for AV1, HEVC's smallest coding block or the surfaces' alignment). What its decoders decode too (`VaapiDevice::decode`, #33): per codec and depth, the profile FFmpeg's decoder uses (H.264 High or High 10, HEVC Main or Main 10, VP9 Profile 0 or 2, AV1 Profile 0) with the `VLD` entry point and that depth's 4:2:0 render target format. No render node (lavapipe), no driver or off Linux: no VA-API.
- Encoder selection per codec (`choose_encoders`): Vulkan Video when the GPU encodes that codec, then VA-API when it does, then the allowed software encoder (OpenH264, SVT-AV1; none for HEVC). `VideoEncoder::available` lists them with their largest frame, the export screen's rules read the same list, and `VideoEncoder::open` tries them in that order, skipping one whose limit refuses the size. VA-API encoders take Vulkan images of the shared device where the GPU shares NV12 images as dma-bufs (`GpuCaps::nv12_dmabuf_modifiers`, #53): a Vulkan frames context of NV12 images with one of those DRM format modifiers and exportable memory, as large as the codec codes the picture (its blocks), which the bridge fills as it fills a Vulkan encoder's images, taking each from the external queue family first and releasing it back in the general layout after the copy (waited for on the CPU). `VideoEncoder::send` exports the image as a DRM PRIME frame (`dmabuf.rs`: the memory's dma-buf, the modifier, each plane's offset and pitch) and FFmpeg's VA-API code creates a surface on it (`av_hwframe_map`); the surface holds the image until the encoder has encoded it. No frame is read back, and no FFmpeg submission touches these images: FFmpeg's own Vulkan to DRM map leaves the frame in a submission's dependencies, which deadlocks its frame pool (FFmpeg 9.1). One frame is made a surface when the encoder opens; where that fails, or the GPU shares no dma-bufs, VA-API encoders get NV12 frames in memory (the bridge's readback, as for software encoders), uploaded into their surfaces with `av_hwframe_transfer_data` (#22).
- A Mesa bug reaches VA-API encoders on the reference machine (#58). radeonsi takes an encode session's 128 KiB session buffer from its buffer cache without clearing it (26.2.8, and Mesa's main branch on 2026-12-03), and the VCN's firmware (4.0.6, encode firmware 1.24) reads that buffer before it writes it. So a session that gets a buffer an earlier session in the process used can read old data as addresses and fault the GPU, and Mesa then aborts the process. AV1 after H.264 and HEVC does this; any of the three faults when the buffer holds other data. Clipra can't clear the driver's memory, and no generic check tells which firmware minds, so the encoder choice is unchanged: on that GPU Vulkan Video encodes every codec and size VA-API does, and VA-API encoders are reached only with `CLIPRA_HIDE_VULKAN_VIDEO=encode`. The VA-API round trip test runs each encoder in a process of its own; `vaapi_encoders_in_one_process` (ignored) runs them in one, to check a Mesa update. The fix in Mesa is to allocate that buffer cleared (`SI_RESOURCE_FLAG_CLEAR`).
- `probe(path)` returns duration, streams, size, rotation, colour space and transfer (for HDR detection), and whether audio is present. `fingerprint(path)` computes the media id.
- Photos (#84): import (`clipra-engine`'s `inspect`) takes a file as a photo by its demuxer (`png_pipe`, `jpeg_pipe`, `webp_pipe`, `bmp_pipe`, `tiff_pipe`, `gif`, `image2`), or, for the MP4 demuxer that reads HEIF, HEIC and AVIF, by an image major brand (`heic`, `heix`, `heim`, `heis`, `mif1`, `mif2`, `avif`, `avci`; image sequence brands stay videos). The compositor, face tracks and cutouts read JPEG and PNG with the `image` crate (EXIF orientation applied) and every other photo with FFmpeg (`read_photo`), as do thumbnails and stills for every photo: the main stream's first frame, or for a HEIF tile grid that is the primary item (a phone's HEIC; `Demuxer::tile_grid`) every tile's stream decoded and placed on the grid's canvas and the picture cut from it, then turned by the display matrix `irot` becomes; RGBA with its alpha, YUV read with the range and matrix it is tagged with. Only stream group fields FFmpeg 9.0 has are read (the Linux CI links Fedora's 9.0). The test photos in `tests/media/` are made by `scripts/goldens/photos.py`.
- Decoder selection per stream (`choose_decoder`, #33): Vulkan Video when the GPU's video queues decode the codec (`GpuCaps::video`), else VA-API when it decodes the codec at the stream's depth, else software; pictures other than 4:2:0 at 8 or 10 bits, and codecs video decoders don't take, decode in software (ADR 0004). A profile the chosen hardware decoder refuses falls back to software inside FFmpeg (`get_format` is asked again without it). AV1 is the exception (#73): its default decoder, libdav1d, has no hwaccel, so the hardware paths take FFmpeg's first decoder of the codec that has one, its own `av1`, which decodes nothing in software. Where its hwaccel refuses the stream (at the first frame, or at a key frame whose sequence header changes the pictures' format), `VideoDecoder` opens dav1d on the stream's parameters and hands it the packets since the last key packet again (kept until the GPU puts out a frame of them), leaving out the frames the GPU put out already. FFmpeg before 9.1 keeps its Vulkan AV1 session through such a change, and the GPU faults, so with an older FFmpeg (a development build on the system's) AV1 is not taken to Vulkan Video but to VA-API or dav1d (`HwDevice::decode_support`); the 9.1 we ship asks again. `VideoDecoder::new` opens what the rule says (VA-API is opened only for a stream Vulkan Video doesn't decode); proxies (Auto) and the first-run notice read the same rule through `HwDevice::decode_support`. A VA-API frame stays a VA surface: `Frame::map_drm` maps it as a DRM PRIME frame for reading (FFmpeg waits for its decode, then exports a dma-buf per plane with the driver's DRM format modifier), and the engine imports that (section 5); `Frame::download` copies it to memory where the GPU can't.

## 5. GPU (`clipra-gpu`)

- `SharedDevice::create()` picks the adapter, creates the Vulkan device through `wgpu-hal` with the graphics, compute, transfer, video decode and video encode queues and the needed extensions, and wraps it as a `wgpu::Device` and `wgpu::Queue`. The same device is handed to FFmpeg (filling `AVVulkanDeviceContext`, with queue locking) and to Slint (`WGPUConfiguration::Manual`).
- `GpuCaps` also has the device numbers of the GPU's DRM render node, read from `VK_EXT_physical_device_drm` when the device lists it (without enabling it), for VA-API. `CLIPRA_HIDE_VULKAN_VIDEO=encode` (a developer switch, CLAUDE.md) leaves the encode operations and their extents out of `GpuCaps`, so the export screen and the encoders both see a GPU without Vulkan Video encode; `decode` leaves out the decode operations, so the decoders, proxies and the first-run notice see a GPU without Vulkan Video decode and take VA-API; `dmabuf` in the same list leaves out the NV12 dma-buf modifiers and `GpuCaps::dmabuf_import` (dma-bufs imported as images with their DRM format modifier), so VA-API encoders take their frames in memory and VA-API's decoded frames are copied through memory.
- `import_vk_frame(&AVVkFrame)` wraps the decoded `VkImage` planes as wgpu textures with their current layout and registers the frame's timeline semaphore as a wait on the next submission.
- VA-API's decoded frames reach the compositor without a copy too (`clipra-engine`'s `dmabuf_import`, #33): each plane of the DRM PRIME frame (`R8` and `GR88` for NV12, `R16` and `GR1616` for P010) becomes a Vulkan image of its own with the plane's DRM format modifier, offset and pitch (`VkImageDrmFormatModifierExplicitCreateInfoEXT`), bound to its dma-buf imported as dedicated memory where the driver asks, and wrapped as a wgpu texture that owns the image and memory. Which modifiers a plane format takes for sampling and import is asked once per format and modifier. The images start owned by the external queue family in no layout, as FFmpeg's own import makes them; the frame's first `transition` takes them for wgpu's queue in the sampling layout, which keeps what the VA driver wrote. The mapping holds the VA surface until the GPU work that sampled it is done. Where the import fails (a modifier the GPU doesn't sample, no `dmabuf_import`), the frame is copied to memory and uploaded, and the log says so once.
- Passes (WGSL, ported from the mobile `Shaders.kt`, `crates/clipra-gpu/src/shaders/`): `yuv_to_rgb` (NV12, P010, BT.601/709/2020, full or limited range; HLG and PQ tone-mapped to SDR BT.709 on the way, see below), `clip` (draw a transformed, cropped quad), `blend` (16 modes), `grade` (adjust, HSL, LUT as a 3D half-float texture), `filter` (24 filters; the rectangle or oval mask with feather and invert is applied inside it, as on mobile), `blur` (25-tap Gaussian, a fragment pass as on mobile), `transition` (24), `cutout` (person mask and chroma key), `copy`.
- HDR sources (HLG, PQ) are tone-mapped to SDR BT.709 inside `yuv_to_rgb` (`crates/clipra-gpu/src/nv12.rs`, ADR 0004, point 7), so the preview, the export and proxies draw the same SDR picture: the signal becomes display light (PQ's EOTF, or HLG's inverse OETF and its OOTF on the nominal 1000 cd/m² display), BT.2020 primaries become BT.709 (colours outside it come onto its edge toward their own luminance's grey), and the brightest channel goes through BT.2390's EETF from the source's assumed 1000 cd/m² peak to SDR white, which stands for BT.2408's reference white (203 cd/m²), before BT.1886's gamma. The goldens are `tests/golden/hdr/`, made by `scripts/goldens/hdr_tone_map.py`. Thumbnails, filmstrips and the analysis passes still read HDR frames untoned through swscale.
- Textures between passes keep straight alpha, as on mobile (premultiplied only inside the transition and gradient maths), in `Rgba16Float`, clamped to 0..1 after each pass.
- The Blur background (#93, desktop only: mobile draws it black) is drawn after the clear to the background colour and before L1. The frame plan (`FramePlan::fills`, `clipra-engine`) gives, for the frame and each mosaic cell, its lowest video or photo on screen; across a transition both sides, the incoming one over the outgoing one by the progress. The compositor runs that picture through the clip's look without its cutout, draws it to cover a texture a quarter of the region's size (centred, cropped as the clip is), blurs it across and down (deviation 5% of the short side, `FILL_BLUR`) and draws it back up over the region at the clip's opacity. A clip that covers its region upright, opaque, blended normally and not cut out hides its fill, so that fill is not drawn: with the default Fill placement it costs nothing. The preview and the export draw it alike, as everything else.
- Render targets are `Rgba16Float`. The final frame is converted to the output format (`Rgba8Unorm` for the preview, NV12 for the encoder) in a last pass.

## 6. Engine (`clipra-engine`)

### Render graph

`RenderTimeline::build(&Project, time)` lists the active clips per layer at a time, their source times (through speed curves and reverse), transforms, effects, masks and transitions. It is a pure function, tested without a GPU. The compositor walks it L1 up.

### Preview player

Threads and data flow:

```
UI thread (Slint) --commands--> Session (project, history, autosave)
                                   | Arc<Project> snapshots
                                   v
                        PreviewPlayer thread --render--> wgpu texture --> Slint Image
                             |        ^
            decode requests  v        | frames (AVVkFrame)
                    Decoder workers (one per active video clip, 2-3 frames ahead)
Audio mixer thread --ring buffer--> cpal callback (audio clock = master clock)
```

- The audio clock decides which video frame is due; video frames are dropped, never audio.
- Seeks cancel pending decodes and decode from the previous key frame, leaving undecoded the frames before the target that no other frame refers to; a seek just ahead of the frames decoded (a frame step, a short scrub forward) decodes on from them instead. A frame cache keeps recently shown frames per clip for scrubbing.
- The preview renders at the preview panel's size (device pixels), never above the project resolution.
- Reversed clips (#22, `frame_builder::clip_read`): a source reads the media back to front (`backwards`, mobile `ReversedFrameSource`): it decodes from the key frame before the time up to it once, keeps the last frames as planes of their own within a memory budget, hands them out last first and decodes the stretch before them meanwhile. Once the clip's copy laid out back to front is made (`reversed::ReversedVideos`, at most proxy size, on a job of its own, one at a time), the preview plays that forwards instead, its frames given the media's times (`Playback::Mirrored`). The export always reads the original back to front. A reversed clip's sound plays from a WAV made back to front (`reversed::ReversedSounds`) once that is made; the export makes it first.

### Jobs

A background job queue with priorities runs proxies, thumbnails, filmstrips, waveforms, beat and speech analysis, stabilization analysis, cutout masks, transcription and voice cleanup. Results are cached by media id under `$XDG_CACHE_HOME/clipra` (layout as in mobile `MediaCache`).

`Cutouts` (mobile `Cutouts`) runs the selfie segmenter over every frame of a media (its proxy when there is one) on a job, steadies each mask with `CutoutMath::smooth`, and writes the mobile CLPM mask file; `DesktopResolver::cutout` opens it for the compositor.

`FaceTracks` (mobile `FaceTracks`) finds the face along a clip ten times a second for Follow face, on a job with progress and cancel: BlazeFace on each sampled frame (in tiles too, around the mask, for small faces), then `FaceTracking::follow`; `FaceTracking::track` smooths the path and the `FollowFace` command writes it as mask keyframes. What the detector finds in whole frames is kept per media and range in `faces/<media id>.<short|full>.faces` (desktop only), so following again decodes only new frames. `Reframer` (mobile `Reframer`) tracks every shot of a project for Auto-reframe: faces with the full-range detector, or people by the middle of the cutout masks (made first where missing); `Reframe::apply` turns the paths into a copy with crop keyframes.

### Export

An export takes a snapshot `Arc<Project>`, opens its own decoders on the originals, renders each frame at output size, converts to NV12 on the GPU, and encodes with the chosen encoder (Vulkan Video, VA-API or software). Audio is mixed at 48 kHz and encoded to AAC. The muxer writes MP4. Extras (`.srt`, `.m4a`, `.jpg`, `.otio`) are written after the video. Progress, pause, resume and cancel go through a channel.

## 7. Audio (`clipra-audio`)

- Decoded audio is resampled to 48 kHz stereo `f32`.
- Per clip: `ClipGain` (volume, fades, normalization gain, limiter, ducking envelope), time stretch (Sonic port) for speed with pitch kept, spectral gate and voice cleanup results (cached).
- Per layer mute; layers summed; master limiter.
- Voice cleanup and noise reduction (`clipra-engine` `VoiceCleaner`, ported from mobile): a media's sound is decoded once to mono 48 kHz WAV in the media cache, cleaned once per engine, mixed back with the recording per strength and gated per noise reduction strength, on background jobs. The resolver hands the result to the preview and the export once it is ready, the clip plays as recorded until then, and the export makes what is missing before it starts and measures normalized clips on what they play. Speech and beats (`SoundAnalyzer`) are found on jobs and cached the same way, for ducking and beat markers.
- Ported from mobile `core:audio`: BS.1770-4 loudness meter, spectral gate, FFT, speech detector, beat detector.
- I/O through `cpal`: output for playback, input for voiceover recording (saved as AAC `.m4a`, mono 48 kHz).

## 8. Text (`clipra-text`)

- `parley` lays out text with the bundled variable fonts (weight axis), alignment, size and wrapping (max 2 lines for captions).
- `vello` draws glyph outlines, fills, strokes, gradients and boxes on the shared device into a texture; our shader passes add glow, shadow, neon and blur. Per-character animation (Typewriter, Pop, Wave, Glitch in) draws glyph runs with per-glyph transforms.
- Results are cached per clip and time when the text and animation phase are unchanged.

## 9. AI (`clipra-ml`)

- `Whisper`: our FFI to whisper.cpp built with the Vulkan backend; greedy decoding with token timestamps; word timing and language choice ported from mobile. `build.rs` downloads the pinned whisper.cpp, SPIR-V headers and Marian archives into the developer cache; offline builds (the Flatpak) give it the unpacked trees through `CLIPRA_WHISPER_SOURCE`, `CLIPRA_SPIRV_HEADERS_SOURCE` and `CLIPRA_MARIAN_SOURCE`.
- `onnx`: ONNX Runtime 1.31 through `ort` (`load-dynamic`): the shared library `cargo xtask onnxruntime` builds from source (WebGPU execution provider with Dawn on Vulkan, CPU provider, no telemetry) is loaded at run time, so the workspace builds without it and the tests skip without it (`CLIPRA_NO_ONNX=1` turns it off). The release packages and the Flatpak ship it as `lib/libonnxruntime.so.1` beside `bin/`, where it is looked for first; `check::check_ai` (`clipra --check-ai`) loads it and runs the bundled models on the CPU, says whether whisper.cpp and Marian are built in and runs them when a Whisper or translation model is downloaded, for the packaging checks and for support. `OnnxModel` is one session on a `Device` (GPU through WebGPU, or CPU); asking for the GPU falls back to the CPU when the GPU path is not available, and the model says where it runs. Each model's default device is the one ADR 0005 measured.
- `deep_filter_net`: DeepFilterNet 3's three ONNX stages behind `clipra-audio`'s `DeepFilterModel`, so `DeepFilterNet` (the libDF signal processing ported from mobile) cleans a voice with them.
- `vision`: the MediaPipe selfie segmenter and BlazeFace short and full range, converted to ONNX by `cargo xtask models` and built into the app (`assets/models/`, with `PROVENANCE.md`), with mobile's pre- and post-processing (squeeze, letterbox, anchors, weighted non-maximum suppression).
- `Marian`: FFI to the browsermt Marian fork, CPU, int8 (intgemm).
- `RnNoise`: the C library, vendored.
- `ModelCatalog`, `ModelDownloader` (resumable range downloads, SHA-256 check, tar reader), `ModelStore` under `$XDG_DATA_HOME/clipra/models`; ported from mobile `core:models`.

## 10. Platform (`clipra-platform`)

- Directories: data (`projects/`, `models/`, `luts/`, `recordings/`, `templates.json`, `settings.json`), cache, default export folder (`~/Videos/Clipra`).
- File chooser, notifications and network status (metered) through XDG desktop portals (`ashpd`) on Linux; Windows implementations come with the port.
- `render_node_path`: the device file of a DRM render node by its device numbers (Linux: the character device in `/dev/dri`; elsewhere none), for VA-API.
- `Dmabuf`: a dma-buf's file descriptor, closed when dropped (Linux; no driver gives one elsewhere), for the Vulkan images VA-API encoders take and the VA surfaces imported into Vulkan (`Dmabuf::duplicate`: a descriptor of its own, which the import takes).
- "Show in file manager" and "Open" through the OpenURI portal.
- Files dragged in from other apps (`file_drop`, ADR 0007). On Wayland the drag reaches the clipboard's `wl_data_device`, the client's only one: winit 0.30 takes no drags there, so the workspace patches `smithay-clipboard` (Slint's clipboard) with Clipra's copy in `third_party/smithay-clipboard`, which hands the drag to a `DropTarget`. `listen_for_file_drops` sets that target for the window's surface; it takes `text/uri-list` (in the Flatpak the file transfer portal's types first, asking the document portal for the files), only a copy, and only while `accept_file_drops` says the screen takes files. The UI gets `FileDrop::Over`, `Left` and `Dropped` with the place in the window. Elsewhere winit gives `WindowEvent::DroppedFile` without a place, which the UI takes itself (`clipra-ui/src/file_drop.rs`).
- The app id `tech.idct.Clipra` (`APP_ID`), the name of the desktop file in `packaging/linux`. The window sets it before it shows (`slint::set_xdg_app_id`): Wayland has no window icon of its own, so the desktop finds the window's name and icon through that desktop file. The window also carries the logo as its icon for X11 and Windows. A build run from the tree has no installed desktop file; `cargo xtask desktop` adds one, with the icons, to `~/.local/share` (`--remove` takes them out).

## 11. UI (`clipra-ui`)

- Slint files under `crates/clipra-ui/ui/`: a theme module from `design/tokens.json` (colours, type, radii, spacing, sizes), shared components (buttons, chips, segmented controls, sliders, switches, cards, tool rail, inspector), screens (Home, New project, Editor and its panels, Export, AI models, Settings, Onboarding).
- The timeline is a custom component: lanes, clips, trim handles, transitions, beat markers, cut bands, waveforms and filmstrips, virtualized to the visible range.
- View models in Rust translate between the Session and Slint properties and callbacks; they hold no project state of their own.
  - `app.rs` holds the window, the `AppContext` (GPU, library, cache, jobs, settings, the background services) and `post`/`with_ui`, which bring work from job threads back to the UI thread.
  - `home.rs`, `editor.rs` and one module per screen (`export_vm`, `models_vm`, `settings_vm`, `onboarding`, `licenses`, `reframe`), `support` (Buy me a coffee and Sponsor on GitHub on Home, in About and at the end of the first run), `panes` (the editor's dragged pane sizes, kept in the settings), and `file_drop` (files dragged in from other apps: a new project on Home, imported in the editor, placed at the drop point on the timeline). The editor's parts are modules of their own: `editor/` (inspector tabs, proxies, missing media, stabilize, sound), `library/` (Text, Effects, Transitions, Audio), `captions/`, `cutout/`, `masks/`.
  - The editor keeps its list models (clips, layers, media) and updates rows in place, so a gesture on a clip survives the refresh it causes. Gestures in progress show through the player's live edits and land as one undo step.
- Strings use `@tr()` in Slint and `tr`/`trf`/`tr_n` (`src/tr.rs`) in the view models, both from the same gettext `.po` files bundled at build time (English, Polish); `tests/translations.rs` checks that every string has a Polish translation and none is stale.

## 12. Testing

- Unit tests next to the code; `clipra-model` carries the ported mobile tests.
- Compatibility fixtures: project files produced by the mobile app under `crates/clipra-model/tests/fixtures/`.
- Golden-image tests of every GPU pass and of text rendering, against the mobile reference images (`tests/golden/`) with the mobile tolerances, comparing noise-based effects by colour distribution. They run on lavapipe in CI and on real GPUs locally.
- Slint screenshot tests against the design boards with a tolerance, and gesture tests that send pointer events to the timeline through Slint's software renderer (`crates/clipra-ui/tests/`).
- Keyboard and screen reader tests (`crates/clipra-ui/tests/accessibility.rs`) on Slint's headless testing backend: every control on every screen and dialog has a role and a name, Tab reaches the controls in reading order with a focus ring, dialogs keep the keyboard (they open in a popup with `DialogKeys`), and text fields keep their keys from the editor shortcuts. They need the UI's element names, which builds with debug assertions keep.
- The contrast test (`crates/clipra-ui/tests/contrast.rs`) reads the theme's colours from the compiled UI and checks that `Disabled.reason`, the text that says why an option is unavailable, has at least 4.5:1 against every background it is drawn on, so a change to the tokens can't make it faint. The disabled option's own name keeps `Theme.text-disabled`.
- The screen reader pass (`scripts/a11y/orca-pass.sh <screen> [language]`): Orca and the app in a virtual KWin session, Tab pressed through a screen, and what Orca said for each control printed (OK or MUTE). It is not in CI (it needs KWin, Xwayland and Orca); run it on the screens a change touches before a release.
- Editing in the real app (`scripts/drive/session.sh start`, then `app`, and `drive.py` for the accessibility tree, the pointer, the keys and screenshots): the release build in a virtual KWin session on its own data, with its file dialogs on the same display, for walking a feature end to end on real media. The sample videos of 2026-11-30 (Big Buck Bunny, Tears of Steel and the Sintel trailer cut, titled, captioned, translated, reframed and exported) were made this way. Not in CI.
- Hardware tests (Vulkan Video decode and encode, budgets) run with `cargo xtask hw` on the reference and minimum machines.

## 13. Performance budgets

See ADR 0006: the reference machine (Strix Halo) and the minimum machine (Suseł, Radeon 760M). `cargo xtask budgets` measures them with `clipra-bench`, here or on another machine over ssh (`--remote HOST`); the method and the results are in `docs/benchmarks.md`.

## 14. AI agents (`clipra-control`)

`clipra --mcp` is a Model Context Protocol server (stdio) with a tool for each editing feature, so an AI agent edits with Clipra as a person would (`docs/agents/control.md`):

```
agent --stdio--> clipra --mcp: mcp.rs, router.rs --control socket (link.rs)--> the window: LiveHost on the UI thread
                                          \--------------------------------> headless: HeadlessHost (its own Session)
```

- The tools (`tools/`) are written once against the `Host` seam: the open project, `apply(EditCommand)`, undo, the playhead and the selection. Every edit is a `clipra-model` command, as the editor's own buttons apply, one undo step per call; arguments are checked against each tool's schema, ids against the catalogs, and a command's panic becomes a refusal, so an agent never takes the window down.
- Where a call runs is chosen for each call: in the open window when there is one (the window listens on a per-user socket from `clipra-platform`: a Unix socket in `$XDG_RUNTIME_DIR`, shared by the Flatpak's sandboxes), headless otherwise. The window takes precedence; switching closes the project open headless, so a project is never edited in two places. `open_window` starts the window with the project open headless (`clipra --project <id>`).
- In the window, `LiveHost` hands each step to the UI thread and waits (`on_ui`); the UI thread never waits for a tool. Edits go through `EditorVm::apply_from_agent`, so they refresh the timeline and the preview like a click.
- Frames for the agent to look at (`render_frame`) are drawn with decoders of their own (`clipra-engine`'s `stills`, as the export's cover), never through the preview player. Export, Auto captions, translation, Stabilize, Cutout, Follow face, Auto-reframe and model downloads run as jobs with progress and cancel; their results go into the project they started on (Auto-reframe's is a new project). The analyses share the window's own services (`Engine::of_window`: the stabilizer, person masks, face tracker and reframer), so a media is never analysed twice whoever asks.
- Nothing is sent anywhere by the server: the agent's client decides what it does with the answers. The only network use is a model download the agent asks for, through `ModelDownloader` (pinned, SHA-256 checked), asking first on a metered connection as the settings say.

## 15. Licensing

ADR 0002. `cargo deny check` enforces the allowlist; `docs/third-party.md` lists every dependency; the Open source licenses screen is generated at build time.

# Clipra Desktop product spec

Clipra Desktop is the desktop version of Clipra, the Android video editor (`ideaconnect/clipra`), and competes with CapCut and Filmora on the desktop. Its promise is the mobile one: **no account, no upload, no watermark**. Every AI feature runs on the machine with local models, on the GPU where that is faster. The app is free: there are no ads and nothing to buy.

**Parity baseline.** On day one Clipra Desktop does everything the mobile app does at commit `ac5c58b` (2026-11-30), as specified in the mobile `docs/product/spec.md` and as the mobile code behaves. After day one each app evolves at its own pace; mobile changes after `ac5c58b` (for example the "Music archive" request, mobile #286) are ordinary desktop feature requests.

Screens referenced below live in `design/screens/` (see `design/README.md`). The desktop layout is built from the tablet boards (`design/screens/tablet/`); phone boards are kept for the behaviour they document. The numbers are the design's numbers; where a value is a product rule it is written as one. Sections that differ from mobile say "Desktop:".

## 1. Principles

1. **On-device only.** Media, transcripts and edits never leave the machine. There is no telemetry and no crash upload. The network is used for three things only: downloading models from their official sources (the app asks first on a metered connection), downloading Cisco's OpenH264 codec from Cisco when the user asks (section 16), and the "Check for updates" button, which runs only when clicked (section 22).
2. **Generic layers.** A project is a stack of layers L1 (bottom) to Ln (top). Any content (video, photo, text, caption, audio, adjustment) can go on any layer. A higher layer covers lower ones; every layer contributes sound. Layers only have hide, mute and lock; all other settings belong to clips.
3. **Edit fast, export from originals.** Desktop: preview decodes originals on the GPU and uses proxies only where needed (Proxies: Auto, Always, Off; section 3). Export always renders the original media.
4. **Everything is free.** There are no ads, no Clipra Pro and no purchase. (Mobile's Pro only removes ads, so there is nothing to sell on an ad-free desktop.)
5. **Desktop-native.** A resizable window, mouse and keyboard first, drag and drop, native file dialogs. Built from the tablet layout, not a stretched phone UI.

## 2. Projects and formats

Screens: `TabletHome`, `NewProject`, `Main`.

- Home shows the project library as a grid with format badge, duration and last edited, an inline New project panel, quick actions (Auto captions, Text card, Mosaic layout, Import media), and the on-device AI status with a link to AI models. Desktop: no "Go Pro" entry. Each project has "Show in file manager"; Home has "Import project", which copies a `project.json` (for example one from the phone) into the library and starts relinking its media. A file that can't be read is not imported, and Home says "Couldn't read that file" (the media rule in section 3 says the same for the editor). Under the library, the support bar (section 17).
- Auto captions on Home starts a new project: after Create the file dialog opens, and once the picked media brings sound, Auto captions (section 12) opens over the editor. Without sound the editor says to add a clip with sound first.
- Aspect ratios: 9:16 (Reels), 16:9 (YouTube), 1:1 (Square), 4:5 (Feed), 4:3 (Classic), 21:9 (Cinema).
- Layouts ("mosaic" = split screen): Single, Split 2, Split 3, 2×2, 3×3. Each cell is a region clips can be dropped into.
- Resolution: HD 720p, FHD 1080p, 2K 1440p, 4K 2160p. The number is the short side in every ratio; the long side follows the ratio, rounded to an even number. Output size is shown live (for example 9:16 FHD = 1080 × 1920, 16:9 4K = 3840 × 2160, 21:9 FHD = 2520 × 1080).
- Frame rate: 24, 25, 30, 50, 60.
- Background: Black, White, Yellow, Blur. Fills empty space and is the default colour of text cards.
- Blur ("Blurred fill" in the desktop's New project, "Blur" on mobile) fills the empty space of the frame, and of each mosaic cell, with its lowest video or photo on screen, turned and mirrored as the clip is, scaled to cover it and blurred, behind every layer, in the preview and the export alike; where there is none it is black. Across a transition the two clips' fills cross-fade. Videos and photos added to a Blur project are placed whole (Fit) so the fill shows around them; on a colour they cover the frame (Fill).
- New text cards (Home's Text card and the Text card template) take the project's background colour, with black words on White and Yellow and white words on Black; on a Blur project they are black. Saved templates keep their own colours.
- Projects autosave continuously. A save that fails (a full disk) keeps the edits and is tried again every 5 s, and the editor says "Couldn't save your edits. Free up disk space and they'll be saved." when saving starts to fail. Closing a project saves it first: while that save fails, Home, Close project and opening another project (an agent's, Auto-reframe's copy) leave the project open with its edits and the editor says the same again. Closing the window is refused once the same way; a second close while the save still fails closes it, and the edits since the last save are lost. The project format is the mobile one, versioned (ADR 0003).
- Desktop: a project is open in one place at a time. Opening, renaming or deleting a project that another Clipra window or an AI agent has open is refused, and Home says "This project is open in another Clipra window, or an AI agent is working on it. Close it there first."
- Desktop: media is added with Import media on Home (a new project) or Import in the editor's media library, both with the file dialog, or by dragging files from the file manager onto the media library, the preview or the timeline (section 3.1).

## 3. Editor and timeline

Screens: `TabletEditor`, `TabletEditor--after-split`, `Editor`, `Editor--no-clip-selected`, `Editor--after-split`.

- Header: close, project name, format line (`16:9 · 3840×2160 · 30 fps · auto-saved`, with `making proxies` before `auto-saved` while proxies are being made, and `proxies` while some play in the preview), undo, redo, Export. Desktop: the project name and the pencil after it are one button that opens Rename project (the dialog Home uses), and Undo takes the rename back.
- Tool rail: Media, Audio, Text, Effects, Transitions, Captions. The media library column next to it, then the preview, then the inspector.
- Preview with selection handles on the selected clip (move, scale, rotate with the mouse). Transport: timecode, previous frame, play, next frame, hold to compare (while the selected clip has a filter), preview zoom, full screen. Previous frame and next frame (Left and Right) move the playhead by one frame of the project's frame rate, rounded up to a whole microsecond (33,334 µs at 30 fps), so one step from a clip's edge lands where Split works. Add keyframe (Delete keyframe on a keyframe) is in the Clip tab's Transform row.
- Inspector tabs for a clip: Clip, Color, Audio, Speed, Animate. With several clips selected (#261) the inspector shows the first one (the clip last added to the selection), says how many are selected, and a change in a tab goes to every selected clip that has the tab, as one undo step, each clip keeping its other values: a volume dragged sets each clip's volume and leaves its fades, Mute silences them all while one of them can be heard, and Unmute gives each the volume it had before, so a clip that was silent stays silent (#276), Normalize measures each clip, a speed preset leaves out photos and text. A locked clip among them refuses the whole change, as Delete does. The preview's handles, Crop, the keyframes, the mosaic cell, Color's Auto, Paste to other clips, the before and after split and importing a LUT still change the clip shown only. A text or a text card shown has the Text inspector in place of the tabs, with the same line (#314): font, weight, size, alignment (all take the next one of the text shown), text colour, effect and a template go to every selected text and text card, and In, Out and their lengths go as in the Animate tab. A card colour picked on a card goes to the cards only, one picked on a title makes cards of all the texts, and No card goes to all of them. The words and Save as template stay with the text shown.
- Timeline: ruler, playhead (desktop: a movable playhead, not the phone's fixed centre), layer header column with hide, mute and lock (drag a header up or down to reorder the layers: a line shows where the layer lands, Esc cancels; the header's right-click menu has Move layer up and Move layer down), layers L1 to L6 shown in the design (more can be added), transitions on cuts, linked clips, beat markers on music.
- Timeline toolbar: Split, Delete, Duplicate, Speed, Freeze, Stabilize, Detach audio, Linked, Add layer, Snap, Ripple, zoom.
- Clip tools (also on the clip's right-click menu): Split, Speed, Audio, Filters, Mask, Layer, Color, Cutout, Stabilize, Linked, Duplicate, Delete, Crop, Freeze, Reverse, Detach audio (the phone's Extract), Replace. The right-click menu lists the tools the clip's kind takes, in this order, then Cut, Copy and Paste, then Delete; Detach audio only for a clip with a sound to take (section 11).
- Replace: the clip plays another file from its start at normal speed, in the same place, with its length (a shorter video or sound shortens it), effects and color. With other media the clip's transcript goes (Auto captions makes a new one) and the captions made from it stay; a loudness target stays and the clip is measured on the new media, all in one undo step.
- Stabilize: smooths out handheld shake. Clipra tracks the camera motion, smooths it and moves each frame onto the smooth path, zooming in just enough that no edge shows. Strength 0 to 100 (default 50) trades smoothness against crop, and the crop is shown. The analysis runs in the background; the clip plays unstabilized until it is ready. An export made before then analyses the clip first, so the video is steadied. A clip whose analysis the cache lost (Clear cache, a project from the phone) is analysed again when the project opens. An analysis that failed starts again by itself once there is another file to read (a relink, the original put back, a proxy made), and Try again asks for it at once. A freeze frame's still is steadied as the part it was frozen from, so it keeps the look of the frame it holds. In a transition a clip also shows frames from outside its in and out points: those are steadied too, as far as the clip's crop allows, and nothing inside the clip changes by it.
- Selection (#261): a click on a clip selects it alone; Ctrl+click or Shift+click adds a clip to the selection or takes it out. A drag from an empty place on the timeline draws a rectangle: the clips it touches, on the layers it spans, become the selection, or join it when Ctrl or Shift is held at the press; clips on locked layers are left out, as with Ctrl+A. A click on an empty place keeps the selection (Esc clears it). A drag of one of several selected clips moves them all by as much, along and across layers, as one undo step; what is linked to them follows in time on its own layer. The clip dragged snaps, the selection stops at 0 s and at L1, gets new layers on top when moved past the top one, and a locked layer or an overlap refuses the move. A click on one of them without a drag selects it alone. Delete, Cut, Copy and Split take the whole selection; Duplicate, Freeze and the other clip tools take the clip shown.
- Editing rules: snapping on by default; ripple delete on by default; split at playhead; trim with handles (trimming a caption, by a handle or with I and O, keeps every word where it is said, drops the words left outside it, and refuses a trim that would take its last word, #253); drag between layers; drop above the top layer creates a new layer.
- Linked clips: a caption or a sound can be linked to a source clip so they move and get cut together. Moves, deletes, ripples (after a delete or a freeze frame), Copy, Cut and snapping take everything linked to a clip, as far as the links reach, not only the clips linked to it directly: a detached sound's captions go with its video, though they are linked to the sound (#208, the phone's #352). A speed change moves the linked clips scene by scene (#293): each picture of the lowest layer among them goes where its layer puts it, and takes along the linked sounds, titles, captions and B-roll that play with it. So one part of a talk can change its speed when all parts are linked. Split with one clip selected, and a speed change's retiming of the clip's own captions, still take only the clips linked to it directly. Everything linked to the selected clips, as far as the links reach, is outlined.
- Copy, Cut and Paste (#196): Copy keeps the selected clips together with the clips that Delete would remove with them (everything linked to them, as far as the links reach: their detached sounds, their captions and those sounds' own captions, with their links and transcripts; a caption goes alone), also on a locked layer. With several clips selected, Copy takes the same clips as Delete of the whole selection would remove, each once. Cut is Copy, then Delete; on a locked layer it changes nothing and the copy kept before stays. Paste puts the earliest of the copied clips at the playhead and the clips that came with them at the same distance from it, and moves nothing else. Each clip goes on the layer it was copied from when that layer is unlocked and free for its whole length, otherwise on the first such layer above it, otherwise on a new layer on top (also when its layer is gone), so a title or a caption stays above what it was over. If a linked clip would start before 0 s, nothing is pasted. The pasted clips are linked with each other, not with the originals, and keep their transcripts, so they can be edited by text. A pasted clip brings its media back if the media has left the project since the copy (an undone import, a relink to other content). The copies of the selected clips are selected. Each paste is one undo step, and the same copy can be pasted again. Ctrl+C, Ctrl+X and Ctrl+V, and Cut, Copy and Paste on the clip's right-click menu, work the same way. What is copied lives while the editor is open; it can't be pasted into another project.
- Missing media: a clip whose file can't be found is tinted red, and its label says "Missing media" in place of the clip's name; clicking the label opens the Missing media sheet to find the file (relink). The clip's spoken label still gives its name. Desktop: on L3, the one lane tall enough for two rows, the name stays along the top and Missing media goes along the bottom.
- Undo and redo for every edit.
- Desktop: **Proxies** setting Auto (default), Always, Off. Auto makes proxies only for sources the GPU cannot decode in real time (no hardware decoder for the codec or profile, Vulkan Video or VA-API, above 4K, 4:2:2 or 4:4:4) and for reversed clips; proxies are 1080p on the short side, made in the background.

### 3.1 Desktop window and input

- One window, one project open at a time. Minimum size 1280 × 720; the design's 1280 × 800 is the reference size. The splitters between library, preview, inspector and timeline can be dragged; sizes are remembered. No floating or dockable panels in v1.
- Mouse: hover states, right-click menus on clips, layers and media, wheel to scroll the timeline, Ctrl+wheel to zoom it. Ctrl+click and Shift+click add a clip to the selection or take it out, and a drag from an empty place on the timeline selects with a rectangle (section 3). On a clip among several selected ones, the clip menu's Cut, Copy and Delete act on the whole selection, and Speed, Audio, Layer and Color show that clip in the inspector, where a change goes to the whole selection; its other clip tools (Split, Replace and the rest) select that clip alone and act on it. A touchpad pinch to zoom waits for gesture support in winit's Wayland backend, which Slint uses.
- Keyboard: every control is reachable with Tab and has a visible focus ring. Shortcuts, in the editor (Ctrl+, also on Home; Esc as its row says):

| Shortcut | Action |
|---|---|
| Space | Play or pause |
| J, K, L | Play backwards, pause, play forwards (press again to speed up: 2x, 4x, 8x; sound only when L plays at 1x) |
| Left, Right | Previous, next frame |
| Shift+Left, Shift+Right | One second back, forward |
| Home, End | Start, end of the project |
| Up, Down | Previous, next cut |
| I, O | Mark in, mark out on the selected clip (trim to playhead) |
| S or Ctrl+B | Split the selected clips at the playhead (with several selected, each one it crosses, as one edit) |
| Delete, Backspace | Delete the selection (ripple when Ripple is on) |
| Ctrl+Z, Ctrl+Shift+Z, Ctrl+Y | Undo, redo |
| Ctrl+C, Ctrl+X, Ctrl+V, Ctrl+D | Copy, cut, paste at the playhead, duplicate |
| Ctrl+A | Select all clips except those on locked layers |
| Ctrl+Enter, Shift+Enter, Ctrl+Space, Shift+Space | On a clip (reached with Tab): add it to the selection or take it out |
| N | Snap on or off |
| Ctrl+Plus, Ctrl+Minus | Zoom the timeline |
| F | Full-screen preview (Esc leaves it) |
| Esc | Leave full screen; otherwise stop a Linked pick ("Click the clip to link it with") and clear the selection. On Settings, Open-source licenses, Export and Auto-reframe: go back |
| \ (held) | Show the selected clip without its filter while held |
| Ctrl+E | Export |
| Ctrl+I | Import media |
| Ctrl+, | Settings |
| Menu, Shift+F10 | The right-click menu of the focused clip or project |

- Focus: Tab and Shift+Tab move through the controls in reading order (on the timeline: the layers' toggles, then the clips); Space or Enter presses the focused control. A control that is off keeps the keyboard, and Space, Enter and a slider's arrow keys do nothing on it. Esc on a control, or a click on the preview or the timeline, gives the keyboard back to the shortcuts, so Space plays again. When a pressed control gives way to another (Download to Cancel), that one takes the keyboard; when nothing takes its place, the shortcuts do. A pick in the inspector (a chip, a tab, a button of a list) leaves the keyboard where it is, unless a value field has it; a click on another inspector tab gives the keyboard back to the shortcuts, unless that tab has it. A value typed in the inspector counts on Enter, when the field is left, when a control is clicked (or pressed by a screen reader) and when the window closes. It goes to the clips that were selected and to the time the playhead was at while it was typed: at a click the value counts first, and the field gives the keyboard back to the shortcuts. The text is dropped only when another clip or another panel is shown without a click, by an agent for example. A text field keeps its keys: typing never reaches the shortcuts, except Ctrl+E, Ctrl+I and Ctrl+,.
- Dialogs keep the keyboard while they are open: their first control takes the focus, Tab goes round their controls only, Esc closes them, and the focus goes back where it was. A dropdown opens onto its first entry.

- Files open with native dialogs (the file chooser portal on Linux). Touchscreens are not a v1 target.
- Videos, photos and sounds open in Clipra from the file manager ("Open with", `clipra <files>`): a new project with them. Files dragged in from the file manager (or any app that drags files) are taken on Home and in the editor, and refused on the other screens:
  - On Home: a new project with them, as with "Open with".
  - On the timeline's lanes: a marker shows where they land while they are dragged. Dropped, they are imported and placed one after another from the time under the pointer (snapped, as a clip being moved), on that lane, or on a new layer when dropped above the top one. If they don't fit there (an overlap, a locked layer), the editor says why and they go to the media library only. One undo step.
  - Anywhere else in the editor (the media library, the preview): imported as Import media does.
  - Files that can't be read are left out, and the editor says "Couldn't read that file". So are files that Clipra has no decoder for: a video whose picture is of such a type (some cameras' raw video), or a sound. So are videos and sounds that nothing says the length of (raw H.264, for one). A recording that was never finished is as long as what it holds.
  - On Wayland the drop comes with the pointer's place. Elsewhere (X11; later Windows) winit gives the files without one, so they are imported as Import media does wherever they are dropped. In the Flatpak, files offered through the file transfer portal (GNOME's Files, for one) are taken that way, so files outside the home folder and removable media can be dropped too.
- Media already in the library drags onto any layer.

## 4. Layers, transform and blending

Screens: `TabletEditor` (Clip tab), `Layers`, `Layers--transform`, `Layers--layer-list`.

- Blend modes (16): Normal, Multiply, Screen, Overlay, Soft light, Hard light, Darken, Lighten, Dodge, Burn, Add, Difference, Exclusion, Hue, Color, Luminosity. Opacity 0 to 100%.
- Transform: position X/Y, scale, rotation, crop, flip, fit/fill, reset. Keyframes for transform, opacity and masks.
- Layer list: order (drag), hide, mute, lock, add layer.
- Picture-in-picture is just a scaled clip on a higher layer.

## 5. Speed and animation

Screens: `TabletEditor--speed-tab`, `TabletEditor--animate-tab`.

- Constant speed 0.25×, 0.5×, 1×, 1.5×, 2×, 4×. Pitch is kept.
- Speed ramps: Montage, Hero, Bullet, Flash in, Flash out, Custom.
- Desktop: a picture and its detached sound that change speed together stay in sync, also after a J or L cut and reversed (#278). The picture keeps its place and the sound starts earlier or later; the picture waits only when the sound has no room in front of it. A ramp runs over the picture, as if it changed alone, and the sound goes on with it before and after the picture at the ramp's first and last speed (#282): they are in sync at every moment. Two sounds can need more room after a ramp than they had, and then the picture waits. Pictures that touch stay together at a new speed, also with a pause between their sounds: the pause gets shorter with the scenes (#283). Reverse alone moves no picture. When a sound could stay in sync only if one moved, nothing moves, also no sound of another scene that had the room: the sounds are off by their J or L cuts until the clips play forwards again. Only where the captions have no place then, a picture waits for its sound after all.
- Clip animations: In (Fade, Zoom in, Slide up, Spin), Out (None, Fade, Zoom out, Slide down), Loop (Ken Burns, Shake, Pulse).
- In and Out last 0.6 s, or half a shorter clip. Desktop: each has a Length, typed in seconds (at least 0.1 s; at most half the clip when it animates both ways, the whole clip when it animates one way). It is saved as the optional `enterUs` and `exitUs` of the animation. The mobile app keeps them and plays them by the same rule, and offers a Length as a menu of the lengths that fit (0.1, 0.3, 0.6, 1, 1.5, 2, 3 and 5 s).
- Freeze frame, reverse.
- A new speed, a ramp or Reverse keeps every keyframe (transform, opacity, mask) on the picture it was set for, as a split and a trim do: at 2× it comes twice as soon, and reversed the animation runs backwards. A followed face stays covered, and Auto-reframe's crop stays on the person. A linked caption's own keyframes go with its words, and a caption split at a word goes on with its animation. On a ramp the values between two keyframes far apart are only near the old ones.

## 6. Filters

Screens: `TabletEffects`, `Filters`, `Filters--looks`.

- 24 filters plus None, with a strength slider (default 80) and hold-to-compare (desktop: hold the mouse button on the preview's compare button, or hold `\`).
- Looks (13): Vivid, Warm, Cool, Cinematic, Matte, Mono, Noir, Sepia, Vintage, Film, Night, Neon, Pastel.
- Stylized (11): Mosaic, Blur, Glitch, VHS, Grain, Vignette, RGB split, Light leak, Halftone, Duotone, Soft glow.
- Effects stack per clip, shown in the inspector. Apply to all clips.

## 7. Transitions

Screens: `TabletEffects--transitions`, `Transitions`, `Transitions--motion`.

- 24 transitions plus None, duration 0.1 to 2.0 s (default 0.6), easing (Linear, Ease in-out, Ease out), apply to all cuts, remove.
- A transition plays half in each of its two clips, so it is at most twice as long as the shorter one. A clip with a transition on both cuts gives each up to half of itself, or what the other leaves when that is more, so the two never play at once. Setting one can shorten the one beside it, in the same undo step.
- Basic (8): Dissolve, Fade black, Fade white, Wipe left, Wipe down, Clock, Iris, Split.
- Motion (9): Slide left, Slide up, Push, Zoom in, Zoom out, Whip pan, Spin, Shake, Cube.
- Stylized (7): Glitch, Flash, Blur, Pixelate, Light leak, Film burn, Ink.

## 8. Masks

Screens: `TabletEffects`, `Masks`, `Masks--rectangle-inverted`.

- Shapes: None (whole clip), Rectangle, Oval. Invert, feather (0 to 15% of the frame's short side, shown in px: 0 to 162 px at FHD), corner radius on a rectangle (0 to 25%).
- A mask limits an effect (for example Mosaic over a face).
- Follow face: the mask tracks a face frame by frame, on the machine. It shows for clips with a picture from media; without ONNX Runtime it is disabled, in the effect stack and the Mask panel alike, and says "Not available: ONNX Runtime is missing". Each clip tracks on its own (desktop): turned on for a clip while another is tracked, it starts that clip's tracking too, with its own progress and its own "No face found in this clip" or failure; clips of the same media take turns, the waiting one at 0%, and so do clips beyond what the computer tracks at once, which always leaves room for thumbnails and waveforms; turned off while it waits, a clip stops waiting at once. The tracking goes on while the clip is edited, and the path lands only while it still fits the clip, as on the phone: a clip moved, cut shorter at its end or split (its left part) keeps it, from the clip's own moment where Follow face began; a clip cut at its start, sped up, slowed down, reversed, steadied, put on other media or made longer at its end says "The clip changed during tracking" and is left as it is; a deleted clip is forgotten, with no note.
- Manual keyframes for the mask.

## 9. Color

Screens: `TabletEditor--color-tab`, `Color`, `Color--hsl`, `Color--lut`.

- Adjust: Exposure, Contrast, Saturation, Temperature, Tint, Vignette (-100 to +100).
- HSL: 8 hue ranges, each with hue, saturation, luminance.
- LUT: built-in and imported `.cube` files, with strength.
- Before and after split, Auto, Reset, Paste to other clips.
  - Desktop: a Before and after switch in the Color tab of a clip with a picture of its own (not an adjustment clip). On, a divider crosses the clip's picture on the preview: Before, ungraded, on the source's left (the screen's right on a flipped clip), After on the other side. A press or a drag on the picture moves it, and so do Left and Right on its handle, 5% of the picture per step. It replaces the preview's handles while on, is never saved or exported, and ends with another tab or clip, or when a panel takes the inspector's place.
- Adjustment clips: a clip on any layer that grades every layer below it for its duration.
- Desktop: the picture is composited in 16-bit float and output as SDR BT.709. HDR sources are tone-mapped to SDR. HDR editing and export come after v1.

## 10. Text

Screens: `TabletText`, `Text`.

- Text card: a full-frame clip with a background colour (Black, White, Yellow, Red, Blue, Green, custom) and text.
- Text on any layer over video. Font, weight, alignment, size. Fonts are the three bundled families (Bricolage Grotesque, Geist, Geist Mono).
- Effects: None, Outline, Shadow, Glow, Neon, Box, Gradient, Extrude, Glitch, Hollow, Retro, Marker.
- Animation in: None, Typewriter, Fade up, Pop, Slide, Bounce, Wave, Glitch in. Animation out. Desktop: each has a Length, as clip animations do (section 5).
- Templates: Text card, Title, Lower third, Subtitle, Callout, End credits. Save as template.
- Safe area guides.

## 11. Audio

Screens: `TabletAudio`, `TabletAudio--music-selected`, `Audio`, `Audio--before`.

- Per clip: volume (0 to 200%), fade in, fade out, before and after compare with waveform and loudness readout.
  - Desktop: the compare sits at the top of the Audio tab. Before is the clip's stretch of its media as recorded; After is what plays and exports: the cleaned or noise-reduced voice once it is ready, with the volume, fades and normalization, the -1 dBTP ceiling only with a loudness target. A measurement belongs to the file and the stretch it was taken of: after a trim, a new cleanup or a new noise reduction the readout says "Measuring…" until the new one is in, instead of keeping the last numbers. Measuring for the readout changes nothing in the project.
- Loudness normalization per clip: -14 LUFS (Social, YouTube), -16 LUFS (Podcast, voice), -23 LUFS (Broadcast, EBU R128); true peak limited to -1 dBTP.
- Noise reduction: spectral gate for steady hum and hiss, with strength.
- AI voice cleanup on the machine: DeepFilterNet 3 (best, about 8 MB) or RNNoise (lite, built in), with strength.
- Ducking: lower other clips under speech (default -12 dB, range -3 to -24 dB). On a voice it lowers the other clips while that voice speaks; on music it is "Auto-duck under speech", which lowers the music while any other clip speaks. A clip nobody hears (at volume 0 or on a muted layer) ducks nothing, and a cut in the music doesn't change how far it is ducked.
- Beat markers on music; cuts snap to beats.
- Record voiceover onto the first free layer at the playhead (desktop: from the system's default or a chosen input device). Detach audio from a video clip to a free layer. Detach audio is off where there is no sound to take: a video without a sound track, one at volume 0 (as after a detach) and a frozen frame (#349). With several clips selected, the Audio tab's button takes those that have a sound and leaves the others.
- Detach audio, unlink the two and delete the video, and the project is only sound: Export then makes a sound file (section 16).
- "Apply to all clips with speech".

## 12. Auto captions

Screens: `TabletCaptions`, `TabletCaptions--transcribe-tab`, `CaptionsSetup`, `CaptionsSetup--small-model`, `CaptionsEdit`, `CaptionsEdit--karaoke`.

- Whisper runs on the machine (whisper.cpp, on the GPU). Models: Tiny 78 MB, Base 148 MB (recommended, default), Small 488 MB, Large v3 Turbo (quantized) 574 MB. Choosing a model that is not installed offers "Download N MB and generate".
- Listen to: Main clips, Voiceover, All layers. Spoken language: auto-detect or pick. Optional translate to English (Whisper translate task).
- Options: highlight each word as it is spoken, remove filler words, put captions on a new top layer.
- Captions are clips on a layer, linked to the source clip they came from.
- Generate does not replace captions on a locked layer, translations included. Auto captions says "That layer is locked" and Generate is off. A run whose layer is locked while it transcribes changes nothing and says the same. Import .srt from Auto captions over captions on a locked layer says it too.
- A run adds captions only to the clips that still play what it heard. A clip deleted or replaced meanwhile is left out and keeps the captions it has, and a part cut off meanwhile gets its own. With no clip left nothing changes and Auto captions says "Transcription failed. Try again."
- Styles: Clean, Bold pop, Boxed, Karaoke, Minimal. Position Top, Middle, Bottom; size; max 2 lines per caption.
- Editing: click a word to edit, split, merge with next, words to check (low confidence, underlined), search and replace.
- Export and import `.srt`.
- Offline translation into extra caption languages (language chips), using downloadable language pairs.

## 13. Edit by text

Screens: `TabletTranscript`, `TabletTranscript--nothing-cut`, `Transcript`, `Transcript--fillers-kept`.

- Shows the transcript of clips and voiceover with source and time.
- Cut filler words (um, uh, you know and similar) in one click; shows how many were found.
- Cut pauses longer than a threshold (0.3 to 2.0 s, default 0.5 s).
- Click any word or pause to cut or restore it.
- Cuts ripple through every unlocked layer so everything after stays in sync; a locked layer stays as it is.
- The words of a clip on a locked layer, or whose detached sound or video is on one, are not shown and can't be cut; when that is all the speech, the panel says so.
- Shows new length, number of cuts and time saved; removed ranges show as bands on the timeline.

## 14. Cutout and chroma key

Screens: `Cutout`, `Cutout--chroma-key`.

- Remove background (AI): person segmentation frame by frame on the machine, edge refine (default 40), hair detail (default 70). A search that failed starts again by itself once there is another file to read (a relink, the original put back, a proxy made), and opening the Cutout panel again asks for it at once.
- Show behind the subject: the layer below, blur, clear (transparent), colour.
- Chroma key: key colour with eyedropper, similarity (42), smoothness (18), spill removal (60).

## 15. Auto-reframe

Screens: `Reframe`, `Reframe--square-face`.

- Creates a copy of a project in a new ratio (9:16, 1:1, 4:5 or 16:9, never the project's own) with a crop window that follows the subject.
- Follow: Subject, Face, Fixed. Camera motion from smooth to quick. Keep titles and captions inside the frame.
- The crop path can be adjusted later with keyframes.
- Desktop: the same, a copy opened in the editor; the open project stays as it was (the owner kept the copy on 2026-11-30).
- Desktop: on a Blur project, a video or photo shown whole as it was added (Fit at scale 1, not moved or turned, without transform keyframes, outside a mosaic cell) is cropped and follows like one that covers the frame; in the copy it covers the frame (Fill). A Fit clip the user scaled, moved or turned keeps its place, and so does a Fit clip on a colour background, as on mobile.

## 16. Export

Screens: `TabletExport`, `TabletExport--720p-h264`, `Export`, `ExportProgress`, `ExportProgress--paused`, `ExportProgress--finished`, `ExportDone`.

- Resolution 720p, 1080p, 2K, 4K. Frame rate 24 to 60. Codec H.264 (plays everywhere), HEVC (smaller), AV1 (smallest). A codec the machine cannot encode is shown disabled with the reason (desktop: "Not on this GPU"); HEVC needs a hardware encoder, H.264 and AV1 fall back to slower software encoders with a notice.
- Desktop: H.264 is encoded on the GPU first. Its software encoder is Cisco's OpenH264 binary, which Clipra never ships (ADR 0002): when the GPU cannot encode H.264 and no OpenH264 that the user allows works, the H.264 option says "Needs OpenH264" and offers to download it from Cisco, with its size ("Download · 629 kB"), the metered-connection prompt (section 18), progress and Cancel; once it is installed, H.264 encodes in software with the notice. When OpenH264 is downloaded but turned off, the offer turns it back on. The offer is never shown when the GPU encodes H.264. The download comes from Cisco's server, pinned to OpenH264 2.7.0 and checked (the archive and the unpacked library, SHA-256), into the data folder's `codecs`. Without a download, a system OpenH264 (Fedora's Cisco-built `openh264`) is used when the user allows it. Wherever the user controls it, the app shows "OpenH264 Video Codec provided by Cisco Systems, Inc."
- 4K needs a 2160p hardware encoder; the app checks before export.
- Desktop: the check is per resolution, for the chosen codec, in the project's ratio. A resolution whose output frame (9:16 4K is 2160 × 3840) the codec's encoder can't encode is shown disabled, with the reason under the row ("This GPU encodes HEVC up to 4096 × 2304."). The GPU's limit is the Vulkan Video maximum coded extent of the codec's 8-bit 4:2:0 profile, read at start-up and compared with the frame's width and height, each rounded up to the encoder's granularity as FFmpeg does. The software encoders' limits come from their own documentation: OpenH264 takes up to 36,864 macroblocks (4096 × 2304, or another frame of that area), SVT-AV1 up to 16384 × 8704. Where the GPU can't encode a size and the software encoder can, the export uses the software encoder, with the notice. A saved or default resolution that doesn't fit moves down to the largest that does.
- Quality: Smaller, Recommended, High. Captions: Burn in, Separate `.srt`, Off.
- Desktop: Quality also has Custom, a video bitrate typed in Mbps (0.5 to 200). It starts from the bitrate shown when it is picked and stays whatever the resolution, frame rate and codec. The typed bitrate counts as it is typed, as on the phone: the estimate and Export take it without Enter, and text that is not a number changes nothing. It is saved as the optional `customMbps`, beside the preset under it. The mobile app keeps it and exports with it, and offers it as a Custom bitrate switch under the three presets.
- Also save: cover `.jpg`, project `.otio`, captions `.srt` (when the project has captions) and audio-only `.m4a` (when something plays sound). The cover is the frame picked on the strip of the project's frames (click, drag, or the arrows, Home and End), at first the one at the playhead.
- Estimated size. Base H.264 bitrates at 30 fps: 720p 7.5, 1080p 12, 1440p 24, 2160p 45 Mbps. Multipliers: frame rate above 30 ×1.5; quality ×0.6 / ×1 / ×1.6; HEVC ×0.6; AV1 ×0.5. Size = bitrate × duration / 8 + about 1.3 MB of audio.
- Desktop: the output file is chosen with a Save dialog; the default folder is `~/Videos/Clipra`. The export never replaces a file the user did not pick there: a default name, or a name `.mp4` had to be added to, gets a number (`trip (1).mp4`) when the video or one of its extras is taken; an extra whose own name is taken gets a number of its own, as on mobile; an output that is one of the project's originals is refused.
- Desktop: export renders from a snapshot of the project, from original media, in the background. Editing can continue and does not change the running export. Progress shows in the header; pause, resume, cancel. One export at a time. When the window doesn't have the keyboard focus, a desktop notification says "Video saved" with the file's name, or "The export didn't finish" with the reason. A cancelled export shows none, and neither does an export that ends while the window has the focus (the header's status and the Saved screen show it). When a clip's video can't be read to where the clip needs it, also by the software decoder, or its sound can't, or a photo that a frame draws can't be read, the export fails and names the file; a file that is only damaged exports with the pictures and the sound it has (a JPEG or GIF cut short, with the part of its picture that is left). Apart from a file that goes away while the export gets ready (below), a sound that isn't heard (a muted layer, volume 0) and a photo that isn't drawn (a hidden layer, opacity 0) fail nothing. Closing the window during an export asks "Quit and cancel export?". Closing the project during an export asks "Close project and cancel export?". When some clips' files are missing, Export first asks "Some media is missing", listing them: Export anyway leaves those clips out, Cancel or Esc goes back to the settings. A file that goes away after that, before the first frame, fails the export, which names it. The clips that count are the question's: one at volume 0 or opacity 0 counts here too, while a photo on a hidden layer or a sound on a muted one doesn't.
- When done: the Saved screen with play, "Show in folder", "Open", "Copy path" and Back to editing (desktop replaces Share and Open Gallery).
- **Only sound (#326, mobile ideaconnect/clipra#523).** A project with something to hear and nothing to see exports a sound file instead of a video. Nothing to see means no video, photo, text card, text or caption on a layer that isn't hidden; an adjustment clip alone shows nothing, and captions count as a picture whatever Captions is set to. Something to hear means a sound on a layer that isn't muted, at a volume above 0 and not held by a freeze. So a hidden video whose sound plays exports as a sound. Clipra works this out from the project each time. There is no board for it; the screens reuse the Export boards' parts.
  - In place of Resolution, Frame rate, Codec, Quality and Captions: Format, WAV (lossless, 16-bit stereo), and Sample rate, 44.1 or 48 kHz (default 48). MP3 is to follow (#348). An icon stands where the cover and the strip of frames are, and Also save offers only the project `.otio`.
  - Estimated size: sample rate × 4 bytes × duration.
  - Desktop: it needs no video encoder, so Export is on whatever the GPU encodes, and OpenH264 is not offered.
  - Desktop: the file is `<project-name>.wav` in the same default folder as a video, with the same rules for taken names and originals. The progress counts time ("0:12 of 0:42") instead of frames, and the texts, notifications included, speak of a sound. Each page speaks of the project it shows: a video added while a sound exports changes the next export, not the running one's page.
  - When the files of all its sounds are missing, the export fails and says so, instead of saving silence. A sound too long for a WAV file (4 GB: 6 h 12 min at 48 kHz) is refused before it starts.
  - The project keeps the choice as `soundFormat` (`Wav` or `Mp3`) and `soundRate` (in Hz) of its export settings, as the phone does, beside the picture's, which stay as they were chosen. A project that asks for MP3, or for another rate, opens and exports as WAV, at 48 kHz.

## 17. Ads and Clipra Pro

Not on desktop. There are no ads, no consent form, no purchase and no Pro entry points.

Support links, as in the mobile app's About: "Clipra is free and open-source software, made in spare time and kept going by goodwill and coffee. If it saves you time, please support its development." Buy me a coffee (Buy Me a Coffee's yellow, the coffee icon) opens `https://buymeacoffee.com/idct`; Sponsor on GitHub (GitHub's dark button, the pink heart) opens `https://github.com/sponsors/ideaconnect?frequency=one-time`. Both open the page in the browser and unlock nothing. They are on Home (the support bar under the library), in Settings, About (Support Clipra) and in the question that ends the first run (section 19).

## 18. AI models

Screens: `Models`, `Models--tiny-downloaded`, `Onboarding`.

- Lists Whisper models, voice cleanup models and offline translation pairs with size and state (Get, Installed, Built in, Default).
- Shows total storage used by speech and voice models.
- Desktop: "Ask before downloading on a metered connection" (default on) replaces Wi-Fi only. "Use the GPU" (default on) runs models on the GPU where that is faster (ADR 0005).
- Face and subject tracking models are built into the app.
- Models come straight from their official sources: Whisper from the whisper.cpp project on Hugging Face, DeepFilterNet 3 from its GitHub repository, translation models from Mozilla's Firefox Translations registry. Each file is checked before use.
- Sizes are real: before a download, the size of the official file; once installed, the size of the files on disk, in decimal units (1 MB = 1,000,000 bytes), so Whisper Base shows 148 MB.

## 19. First run

Screen: `Onboarding`.

- Promise: No account. No upload. No watermark.
- Three on-device highlights: captions and editing by text offline, voice cleanup, face blur and reframing.
- Choose what to download now (Whisper Base and DeepFilterNet 3 preselected, Whisper Small optional) with the total size; skip is allowed.
- Desktop: if the GPU or its driver misses something the app needs (Vulkan 1.3, a hardware decoder for H.264 or HEVC, Vulkan Video or VA-API), the first run says so once and explains how to fix it.
- Desktop: when the first run ends (Start editing or Skip downloads for now), "Free software runs on coffee" asks once over Home, after any metered-connection question: why Clipra asks, Buy me a coffee, Sponsor on GitHub and Not now (section 17). A button opens its page and closes it; Not now, Esc or a click outside close it. Once answered it is not shown again; until then it asks whenever the app starts on Home, so it also reaches those whose first run came before the question.

## 20. Desktop layout

Screens: all `Tablet*` boards.

- Landscape layout: tool rail (Media, Audio, Text, Effects, Transitions, Captions), the media library column, the preview, an inspector, and a full-width timeline with layer headers.
- Desktop: the borders between the panes can be dragged: the timeline's top (the timeline keeps at least 200 px and the row above at least 348 px), the library's right edge and the inspector's left edge (from the boards' 300 and 320 px up to 640 px, leaving the preview at least 400 px). A double-click puts a border back. The sizes are kept between sessions. By default the timeline takes 40% of the height under the header, at least the board's 320 px, so the boards' 1280 × 800 shows the board's sizes and a larger window gives the preview the room.
- Desktop: a transport too narrow for its controls (a side pane dragged wider; in Polish, `Dopasuj · 100%` beside compare at the boards' 540 px) keeps previous frame, play and next frame in the middle, and the sides give way in steps so no control overlaps another: the timecode drops the duration (a screen reader still hears it with the timecode), the zoom chip shows only its percentage (`100%` for `Fit · 100%`), then it goes. Compare and full screen always stay.
- Inspector tabs for a clip: Clip, Color, Audio, Speed, Animate.
- Home combines the project grid with an inline New project panel.
- Dark theme only, as on mobile.

## 21. Settings

- Language: System (default), English, Polski.
- Proxies: Auto, Always, Off.
- Export defaults: the codec (as on Export: a codec this machine cannot encode is shown disabled with the reason), the quality (Smaller, Recommended, High) and the captions (Burn in, Separate `.srt`, Off) that a project's first export starts with; the resolution and frame rate follow the project's format. Until they are changed: H.264, Recommended, Burn in. A project that was exported keeps its own settings. A default codec the machine cannot encode becomes H.264 on the first export, as a saved one does (section 16). Desktop: Custom quality is not a default, as a bitrate that stays the same at every resolution and frame rate doesn't follow the project's format.
- Storage: "Proxies and caches" with their size and "Clear" (named "Clear proxies and caches" for screen readers), which asks "Clear proxies and caches?" first and is off while a project is open or an export runs (the note under it says why); "AI models" with the size of the installed ones, which follows each download and removal as it finishes, opening the AI models screen (section 18).
- Folders: Projects, Exports, AI models and Proxies and caches, each with its path and "Show in file manager".
- AI models: metered-connection prompt, Use the GPU.
- Desktop: H.264 encoding: the switch "OpenH264 Video Codec provided by Cisco Systems, Inc." (default on; downloading turns it on; off, Clipra never loads OpenH264, downloaded or not), Download with its size or Remove, and what Clipra uses (section 16). Turning it off keeps the file; Remove deletes it.
- Privacy: "On this computer" (media, transcripts and edits never leave it), what goes online (no account and no telemetry; only downloads of AI models and OpenH264 when the user asks, and Check for updates), and a privacy policy link (desktop: the desktop's own policy, not the Android app's: `https://clipra.idct.tech/desktop/privacy`, in Polish `https://clipra.idct.tech/desktop/prywatnosc`, which names every host the app contacts, as listed in sections 1, 16, 18 and 22).
- About: version, "Check for updates" (section 22), open source licenses (including FFmpeg's license and source offer, Slint's attribution, and Cisco's OpenH264 binary license in full, always shown), who makes Clipra (IDCT: name, what it is, its address, and a link to idct.tech), and "Ideas and bugs", which opens the mail program with the running version in the subject.

## 22. Check for updates

- Settings, About shows the running version and a "Check for updates" button. Nothing is checked automatically or in the background.
- About also has Open-source licenses, Releases on GitHub and Support Clipra (section 17).
- A click asks GitHub for the latest published release of `ideaconnect/clipra-desktop` (drafts and pre-releases excluded) and shows "Clipra is up to date" or "Clipra X is available" with a link to the release page; a pre-release of X is older than X. A release build newer than the latest published release (a release candidate, or a release installed from its draft before publishing) shows "Clipra X is newer than the latest published release (Y)."; a release build that cannot be compared with the latest release shows "The latest release is Y." Development builds show their build instead of comparing.
- Desktop: a build is a release when `cargo xtask package` or the Flatpak built it (with `CLIPRA_VERSION`). Any other build is a development build: About shows its version with "(development build)", and Check for updates still asks GitHub but answers "This is a development build (version). The latest release is X."
- In a Flatpak build, "Clipra X is available" adds "To update, install the new .flatpak file from the release page.", and a screen reader hears it with the result. Every Flatpak today is the release's single-file bundle (ADR 0006 item 9). It does not update itself, and no software centre or `flatpak update` finds a new version for it. A Flathub install would look the same from inside the sandbox (`/.flatpak-info` does not name the installation's remote), so this line has to change when Clipra is on Flathub.

## 23. Languages and accessibility

- English and Polish, as on mobile: the same strings, sentence case, fixed feature names, regular hyphens. The language follows the system, with an override in Settings.
- Pointer targets at least 24 × 24 px (WCAG 2.5.8): where a mark is drawn smaller (a keyframe diamond, a trim handle), the area that takes the pointer is 24 px around it. A trim handle's area also reaches 12 px past the clip's edge, over the neighbour's, so it is at least 24 px wide on a clip of any width; where two selected clips meet, each one's own bar wins. On a selected clip a keyframe's area takes the pointer before the trim handle's, so a keyframe at the clip's first or last frame can be clicked and dragged; where two keyframes' areas meet, each takes the half nearer to it; on a missing clip the handle stops where the Missing media label begins (mobile: the handle's bar wins). The accessibility tests check every control on every screen, and the trim handles' areas.
- Text contrast at least 4.5:1. Icon-only controls have accessible names; timeline clips announce type, name, duration, layer, and linked or selected state, and a selected clip holds its keyframes as buttons ("Keyframe 1") that move the playhead to them; disabled options stay visible and say why.
- Screen readers are supported through Slint's accessibility (AccessKit / AT-SPI).

## 24. Out of scope for v1

- Windows and macOS releases (the code stays portable to Windows; ADR 0006).
- HDR editing and export.
- Cloud sync, accounts, collaboration, stock media libraries, plugins.
- Multiple windows, floating panels, touch input.
- Sharing project bundles between devices (a project file can be imported; its media is relinked).

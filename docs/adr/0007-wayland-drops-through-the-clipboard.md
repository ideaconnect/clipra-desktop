# 0007 - Files dropped on Wayland come through the clipboard's data device

Status: accepted, 2026-12-03

## Context

The spec (sections 2 and 3.1) has media dragged from the file manager onto the media library, the preview or the timeline (#12). On Wayland a client takes drags with a `wl_data_device`, the same object that carries the clipboard.

- winit 0.30, which Slint 1.19 uses, has no drag and drop on Wayland. winit 0.31 has it (rust-windowing/winit#1881, #4571), but it is still in beta, and Slint's move to it (slint-ui/slint#11243) is open. Slint 1.19's winit backend also passes no drops from outside on to the UI on any platform.
- Slint's clipboard on Wayland is `smithay-clipboard`, on the event loop's own connection. It makes the client's one data device and ignores the drags that reach it.
- A second data device of Clipra's own does not work everywhere. KWin (6.8) and wlroots send a drag to every data device of a client, but GNOME's mutter keeps one per client: a new one takes the place of the older one (`get_data_device`), and which one gets a drag then depends on the order of focus changes. Either the clipboard's paste or the drop would stop working on GNOME.

## Decision

1. The workspace patches `smithay-clipboard` (`[patch.crates-io]`) with a copy in `third_party/smithay-clipboard`: version 0.7.3 as published, MIT, plus a `drop` module. Its data device takes drags too and hands them to a `DropTarget` the app sets: the MIME types offered, the surface and place while the drag moves, and the data on a drop. It takes only a copy, never a move, so the source keeps its files. Without a target it refuses drags, as the published crate does.
2. `clipra-platform` (`file_drop`) is the target: it takes `text/uri-list` (and in the Flatpak the file transfer portal's types first, asking the document portal for the files), over the window's surface only, while the screen on show takes files. The UI gets `Over`, `Left` and `Dropped` with the window position and the paths.
3. On X11, Windows and macOS winit delivers dropped files itself (`WindowEvent::DroppedFile`), without a place; the UI takes them with `on_winit_window_event` and imports them as Import media does.
4. The copy stays as close to the published crate as it can: Clipra's lines are marked "Clipra's addition", and its `README.md` says what changed. A test (`clipra-platform`, `the_clipboard_is_the_copy_that_takes_drops`) fails when `Cargo.lock` has another `smithay-clipboard` beside it, as a Slint release on a new version would bring.

## Consequences

- Drops work on Wayland now, on every compositor, with the pointer's place, without waiting for Slint and winit 0.31.
- When Slint moves to another `smithay-clipboard`, the copy moves to that version with the `drop` module, or goes, if Slint then passes drops on to the app.
- When Slint passes Wayland drops on itself (winit 0.31), this record is superseded: the copy goes and `clipra-platform` takes the drops from winit's events, as on the other platforms. Until then a winit 0.31 drag and drop would be a second taker of the same drags, so the move to it reviews this record.
- The copy is a shipped crate like the others: in the licenses screen and the SBOM (`cargo xtask licenses`, `cargo xtask package` list it from `third_party`) and in `docs/third-party.md`.

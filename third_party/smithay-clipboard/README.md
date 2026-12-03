# Clipra's copy of smithay-clipboard 0.7.3

This is smithay-clipboard 0.7.3 as published on crates.io (MIT, `LICENSE`), with one addition:
the clipboard's `wl_data_device` also takes drags from other apps and hands them to the app
(`src/drop.rs`, `DropTarget` and `set_drop_target`). Clipra's workspace puts it in place of the
crates.io crate with `[patch.crates-io]`, so Slint's clipboard is this one (ADR 0007 in Clipra's
`docs/adr/`).

- `src/drop.rs` is new. In `src/state.rs`, `State` keeps the drag (`drag`, `Drag`), the data
  device's `enter`, `leave`, `motion` and `drop_performed` handlers call `hover_drag` and
  `receive_drop`, and a data device found is recorded (`found_data_device`). Those lines are
  marked "Clipra's addition". `src/lib.rs` exports the new items. Nothing else changed.
- Without a target, drags are refused, as the published crate does.
- `rustfmt.toml` keeps the stable options of the crate's own, and `Cargo.toml` drops the
  examples and dev-dependencies, which the copy doesn't build.

To move the copy to a new version of smithay-clipboard (a Slint release on it), take the
published sources of that version and apply the same addition.

The published README follows.

---

# Smithay Clipboard

This crate provides access to the Wayland clipboard for applications
already using some sort of GUI toolkit or a windowing library, like
[winit](https://github.com/rust-windowing/winit), since you should
have some surface around to receive keyboard/pointer events.

If you want to access clipboard from the CLI or to write clipboard manager,
this is not what you're looking for.

## Documentation

The documentation for the master branch is [available online](https://smithay.github.io/smithay-clipboard/).

The documentation for the releases can be found on [docs.rs](https://docs.rs/smithay-clipboard).

## Contact Us

If you have questions or want to discuss the project with us, join our chatroom on matrix:
[#sctk:matrix.org](https://matrix.to/#/#sctk:matrix.org).

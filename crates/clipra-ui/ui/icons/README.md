# Icons

The Clipra icon set, converted once from the mobile app's vector drawables (`ideaconnect/clipra` at `ac5c58b`, `core/designsystem/src/main/res/drawable/designsystem_ic_*.xml`), which were drawn from the design's own SVGs. Stroke icons on a 24 grid, white; the UI tints them with `colorize`. They carry no third-party license (see `docs/third-party.md`).

`chevron-up.svg` is `chevron-down.svg` turned up: the mobile app rotates `ChevronDown` for Move up, which the software renderer of the snapshot tests does not draw.

`edit.svg` (the pencil after the project's name in the editor, #260) is desktop's own drawing in the set's style, not converted from the mobile drawables.

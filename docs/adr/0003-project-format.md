# 0003 - The mobile project format, read and written as is

Status: accepted, 2026-11-30. Builds on mobile ADR 0002.

## Context

A mobile project is one JSON document, `projects/<id>/project.json`, written by `core:model` (`ProjectJson`, `SCHEMA_VERSION = 1`) with `ignoreUnknownKeys = true`, `encodeDefaults = true` and `explicitNulls = false`. A newer `version` is refused with `NewerVersionException`. Media is referenced by a URI (`content://` on Android) and an id that is a SHA-256 fingerprint of the file size and its first and last megabyte. Missing media is relinked by fingerprint.

The two apps will evolve at their own pace after day one, but a shared model keeps a future transfer feature cheap.

## Decision

1. Clipra Desktop reads and writes **the mobile schema, version 1**, field for field. `clipra-model` reimplements the Kotlin data classes with `serde`, with the same names, defaults and omission rules.
2. **Desktop always opens mobile projects** of every schema version it knows. Opening a project copied from a phone shows its clips as missing media until they are relinked by fingerprint (the mobile relink flow).
3. On the desktop, `MediaAsset.uri` holds a `file://` URI of an absolute path.
4. **Desktop-only additions are optional fields** with defaults. They never change `version`, so the mobile app can still open desktop projects (and drops the extras when it saves). Unknown fields are ignored on read.
5. A breaking change on either side gets an ADR in that repository and a new `version`; the other app's reader catches up when that app gets to it.
6. Project files live in an app-managed library: `$XDG_DATA_HOME/clipra/projects/<id>/project.json` (in the Flatpak, under `~/.var/app/tech.idct.Clipra/data`). Home shows the library. Desktop adds "Show in file manager" and "Import project", which copies a `project.json` (for example from a phone) into the library and starts relinking. There is no "Save as" to arbitrary files in v1.

## Consequences

- `clipra-model` has compatibility tests that read project files produced by the mobile app and write files that the mobile Kotlin reader accepts.
- Imported LUTs, voiceover recordings and saved text templates live outside `project.json` on both platforms, so a moved project loses them; bundling is a later feature.

# Editing with Clipra from an AI agent (`clipra --mcp`)

`clipra --mcp` is a [Model Context Protocol](https://modelcontextprotocol.io) server with a tool for each editing feature of Clipra but the few under [Not covered yet](#not-covered-yet): projects, media, the timeline and layers, how clips look and sound, text, captions, Edit by text, frames to look at, export and the AI models. An agent edits with it as a person would, through the same commands as the editor's buttons, so the project format, the editor's rules and the undo history hold.

This server edits videos. The one that builds, tests and packages Clipra's code is `clipra-dev` ([mcp.md](mcp.md)).

The code is the `clipra-control` crate; `docs/architecture.md` (section 14) says how it fits.

## Setting it up

The command is the app itself:

| Clipra | Command |
|---|---|
| Installed (release package) | `clipra --mcp` |
| Flatpak | `flatpak run tech.idct.Clipra --mcp` |
| This repository | `cargo run --quiet --package clipra -- --mcp` |

`.mcp.json` registers the last as the `clipra` server for Claude Code; its first start builds the app, which takes a while on a fresh checkout (`make build` first avoids a client's start timeout). Another client takes one of these as a stdio server, for example:

```json
{ "mcpServers": { "clipra": { "command": "clipra", "args": ["--mcp"] } } }
```

Standard output carries only the protocol; logs go to standard error.

## Window or headless

Each call runs where it can be seen:

- **In the open Clipra window** when there is one. The window listens for agents on a socket of the user's (`$XDG_RUNTIME_DIR/clipra/control.sock`, mode 0600, or under `app/tech.idct.Clipra` in it for the Flatpak). The agent's edits appear in the timeline and the preview as they happen and go into the window's undo history; the user can watch, undo, and edit at the same time. The first Clipra window started takes the agents; a second one does not listen.
- **Headless** when no window is open: the tools work on the same project library, with an undo history and autosave of their own, and draw frames and export on the GPU without a window. Exporting a project that is only sound needs no GPU.

The window takes precedence. When it opens while a project is open headless, that project is saved and closed headless (the call's answer says so), so a project is never edited in two places; `open_project` opens it in the window. While that project can't be saved (a full disk), it stays open headless with its edits and calls are answered with the save's error instead of going to the window, until a call finds it saved (#230). When the window closes, calls go on headless with no project open. `open_window` starts the window with the project open headless, and starts none while that project can't be saved. `clipra --mcp --headless` never uses or opens the window, for batch work. Jobs started without the window stay there: while the window is open, `jobs` lists them after the window's own, and `job_wait` and `job_cancel` reach them by their id.

A project is open in one place at a time, across every Clipra running: each holds the project it has open locked. `open_project` on a project open in another Clipra (a second window, or another `clipra --mcp --headless`) is refused and says so, and the project open before stays open; so are `rename_project` and `delete_project` on it. Close it there first, or work on a copy (`duplicate_project` copies the last save). The user sees the same in the window: Home says the project is open elsewhere instead of opening it. A window started on its own while a project is open headless opens that project once the next call has moved to the window, which closes it headless. A Clipra that ends, even by a crash, lets go of its project.

`close_project` and `open_project` save the open project first, in the window and headless; `open_project` on the open project opens it again as it is. When that save fails (a full disk), the call is refused with the save's error and the project stays open with its edits: free up disk space, then call again (#230). `create_project` then makes and saves the new project but doesn't open it, and says so with its id.

`status` says where calls run, what is open, and which AI models are on the machine.

## Conventions

- Ids: projects, clips, layers, media, jobs and transcript tokens have ids; `get_project` lists them, and every edit answers with the clips and layers it made or removed.
- Times are microseconds on the timeline (1 s = 1000000), media times (`in_us`, `out_us`) in the media's own time.
- Layers go bottom up: L1 is the first in `get_project`, higher layers cover lower ones. Any content goes on any layer; a layer only hides, mutes and locks. Everything else is set per clip.
- One call is one undo step. An edit the editor refuses (a locked layer, an overlap, a value out of range) changes nothing and says why.
- `list_catalog` gives the ids the tools take: filters and effects, transitions, animations, text templates and effects, fonts, blend modes, LUTs, speed ramps, caption styles, audio options, formats, export options.
- `update_clip` takes a JSON merge patch over the clip's fields as `get_clip` shows them (the project file's names): `{"audio": {"volume": 0.3}}` changes the volume and leaves the rest. With `at_us`, transform and opacity set the keyframe there. Whether a mask follows a face (`mask.followFace`) is `follow_face`'s, which tracks the face first: `update_clip` refuses to change it.
- Tools that take a time default to the playhead; `playback` moves it.

## Tools

| Area | Tools |
|---|---|
| App and projects | `status`, `list_projects`, `create_project` (with `files` to import), `open_project`, `close_project`, `rename_project`, `duplicate_project`, `auto_reframe` (a copy in another ratio), `delete_project`, `undo`, `redo`, `playback`, `select_clips`, `open_window` |
| Reading | `get_project`, `get_clip`, `get_transcript`, `list_catalog` |
| Timeline | `import_media`, `add_clip`, `move_clip`, `move_clips`, `trim_clip`, `split_clip`, `delete_clips`, `duplicate_clip`, `replace_media`, `freeze_frame`, `detach_audio`, `link_clips`, `unlink_clip`, `set_speed`, `cut_ranges`, `edit_by_text`, `add_layer`, `delete_layer`, `move_layer`, `set_layer`, `set_layout`, `set_cell` |
| Look and sound | `update_clip` (transform, opacity, blend, effects, mask, color and LUT, audio and voice cleanup, text, animation), `set_filter`, `add_effect`, `remove_effect`, `set_transition`, `add_adjustment`, `add_text`, `apply_text_template`, `stabilize`, `cutout`, `follow_face` |
| Captions | `auto_captions`, `translate_captions`, `show_caption_language`, `import_captions`, `save_captions`, `set_caption_look`, `replace_in_captions`, `edit_caption_word`, `split_caption`, `merge_captions` |
| Output | `render_frame` (pictures of the project at given times), `export`, `jobs`, `job_wait`, `job_cancel`, `list_models`, `download_model` |

Arguments are checked against each tool's schema before anything runs: a misspelt name is refused with the names the tool takes.

`export` makes an MP4, or a 16-bit stereo WAV when the project is only sound: something is heard, and no video, photo, text or caption is on a layer that isn't hidden (after `detach_audio`, `unlink_clip` and `delete_clips` on the video, for example). `sound_rate` is the WAV's sample rate, 44100 or 48000. The picture's arguments (`resolution`, `frame_rate`, `codec`, `quality`, `mbps`, `captions`, `cover_us`) then change neither the file nor the project's settings, `Project` is the only extra saved, and the result gives `samples` in place of `frames`.

## Jobs

Long work runs as a job: `export`, `auto_captions`, `translate_captions`, `stabilize`, `cutout` (person), `follow_face`, `auto_reframe` and `download_model`. The call waits `wait_seconds` (50 by default, 0 answers at once) and answers with the result, or with the job's id and progress while it runs on. `job_wait` waits again, `job_cancel` stops it, `jobs` lists them. A job's result goes into the project it started on, as one undo step; if that project was closed meanwhile, nothing is added and the job says so. `follow_face`'s path lands only while it still fits the clip (#221): if the clip was cut at its start, sped up, slowed down, reversed, steadied, put on other media or made longer at its end meanwhile, the job fails and the clip stays as it was. `auto_captions` leaves out a clip that was deleted or put on other media meanwhile and names it in `left_out`; with no clip left the job fails and the project stays as it was. `auto_reframe` is the exception: its result is a new project, saved in the library and opened when the job ends (unless `open` is false, another project or screen was opened meanwhile, or the project it started on can't be saved); the project it started on stays as it was. Progress goes to the client as MCP progress notifications when it asks for them.

## What stays on the machine

The server sends nothing anywhere: it answers the agent's client, and what the client does with the answers (project names, transcripts, frames) is the user's choice in connecting it. Transcription, translation, voice cleanup, cutout, stabilization, face tracking and reframing run on this machine. The only network use is `download_model`, which fetches a model from its official source, pinned and checked against its SHA-256, as the AI models screen does; on a metered connection it asks first when the user's settings say so (`allow_metered` once the user agreed).

## Not covered yet

Voiceover recording, relinking missing media, keyframe easing on its own, and the settings screen have no tools yet; they stay with the window. Each gets a tool the same way as the others.

## Adding a tool

A tool is an entry in one of `crates/clipra-control/src/tools/*.rs`: its name, title, description, effect (reads, edits or destroys), JSON schema, and the function that runs it. The function builds the `EditCommand` the editor's own control applies and passes it to `Call::apply`; it never touches the UI, so the same tool works in the window and headless. Check ids against the model's catalogs before building a command that `require`s them. `cargo test -p clipra-control` checks every schema and calls every tool headless, and `every_tool_is_called_by_a_test` fails when one is not; the tools that need a model, the network, a GPU or the window (`auto_captions`, `translate_captions`, `cutout`'s person mode, `download_model`'s download, `render_frame`, `export`, `open_window`) are called up to their checks, or skip without a GPU.

# The build tasks over MCP (`clipra-dev`)

This is the server for working on Clipra's code. The server that edits videos with the app itself (`clipra --mcp`, registered as `clipra`) is described in [control.md](control.md).

`cargo xtask mcp` serves every developer task of this repository to an AI agent as a [Model Context Protocol](https://modelcontextprotocol.io) server: the Makefile's tasks, every `cargo xtask` task, the release checks and the Flatpak. An agent can build, test, check, package and benchmark Clipra Desktop with it, and read the results without wading through the raw output.

The server is part of `xtask` (`xtask/src/mcp/`), written on `serde_json` alone: no new dependency. It speaks JSON-RPC 2.0 over standard input and output, one message per line (the stdio transport), and offers tools only.

## Setting it up

`.mcp.json` at the repository root registers it as the `clipra-dev` server for Claude Code, which asks once whether to trust it:

```json
"command": "cargo",
"args": ["run", "--quiet", "--package", "xtask", "--target-dir", "target/mcp-server", "--", "mcp", "--wait", "600"]
```

The server is built into `target/mcp-server`, so that it starts while another build holds the lock of `target/` (a server that cannot start in time is dropped by the client), and so that the tasks it runs never rebuild its own binary. The first start builds it (seconds).

Another client takes the same command in its own MCP configuration. Leave out `--wait 600` for a client that stops tool calls after a minute: the default wait is 50 seconds.

## Jobs

Every task runs as a job: its commands one after another (a step list), in the repository root, on a thread of the server. A tool call waits up to `wait_seconds` (the server's `--wait` by default, at most an hour) and answers with:

- the outcome, and each command with its status, time and exit status;
- the errors and warnings found in the output: rustc and clippy diagnostics, rustfmt diffs, failed tests with their output, cargo deny, CMake, make, C and C++ compilers, Python tracebacks; errors first, each block once, at most 120 lines;
- the test totals of every `test result:` line;
- the last lines of the output, or the whole output when it is short;
- the log file (`target/mcp/logs/<server pid>-<job>-<tool>.log`), which has every line.

A job still running when the wait ends keeps running: `job_wait` waits again, `job_log` reads its output (the last lines, a range, or the lines that contain a text) and `job_cancel` stops it. `wait_seconds: 0` starts a job and answers at once. While a call waits, the server sends progress notifications every 10 seconds when the client asked for them.

Each command leads a process group of its own: `job_cancel` sends SIGTERM to the group (rustc, the C compiler, make, the app), then SIGKILL after 5 seconds, and skips the commands after it. Cancelling a tool call stops the job it started. When the client goes away (standard input closes), the server stops its running jobs.

Commands get `CARGO_TERM_COLOR=never`, `GIT_TERMINAL_PROMPT=0`, `~/.cargo/bin` on `PATH` (as the Makefile has it) and no standard input, so nothing waits for a prompt. Every job tool takes `env` for more variables (`CLIPRA_NO_WHISPER`, `NUM_JOBS`, ...).

## Tools

| Tool | What it runs |
|---|---|
| `environment` | Reads the checkout, the toolchain, what is built (the app, our FFmpeg, ONNX Runtime, `dist/`), the models in the developer cache, the environment switches, the programs each tool needs and the running jobs. The first call of a session |
| `build` | `cargo build`, by default `-p clipra`; `release` as `make build`; `packages`, `workspace`, `all_targets`, `features`, `ffmpeg_dir` |
| `run` | Builds and starts the app (`make run`), with `files` to open; answers once it has run for `settle_seconds`, and runs until it is closed or cancelled; `release`, `build`, `ffmpeg_dir` |
| `test` | `cargo test`, by default the workspace; `packages`, `exclude`, `test`, `lib`, `filter`, `exact`, `ignored`, `nocapture`, `test_threads`; `software_gpu` (lavapipe, as CI), `update_snapshots`, `fetch_models`, `ffmpeg_dir` |
| `fmt`, `lint`, `deny` | `make fmt` (or `--check`), `make lint`, `make deny` (`checks` to choose) |
| `check` | What CI runs: format, clippy, `cargo xtask licenses --check`, the tests, cargo deny; `release` adds the desktop file and metainfo validation; `keep_going` |
| `clean` | `cargo clean` (whole, or `packages`, `release`), `dist` as `make distclean`. Refused while jobs run |
| `theme`, `ffmpeg`, `package`, `desktop`, `flatpak_sources`, `licenses`, `budgets`, `onnxruntime`, `models` | The `cargo xtask` tasks of the same names, with their options as arguments |
| `validate_packaging` | `desktop-file-validate` and `appstreamcli validate --no-net` |
| `flatpak_build`, `flatpak_lint` | `flatpak-builder` into `target/flatpak` (and install for the user), `flatpak-builder-lint` on the manifest |
| `cargo`, `xtask` | Any other cargo command or xtask task, from raw arguments |
| `job_list`, `job_wait`, `job_log`, `job_cancel` | The jobs |

Arguments are checked against each tool's schema: a misspelt name is refused with the list of names the tool takes.

## Our FFmpeg (`ffmpeg_dir`)

`build`, `run` and `test` take `ffmpeg_dir`: an FFmpeg prefix to build against instead of the system's, usually `target/ffmpeg-9.1`, which the `ffmpeg` tool builds (a relative path is in the repository, `~/` is the home folder). The tests then run against the FFmpeg the release ships (`docs/architecture.md`, section 12). For cargo it sets:

- `FFMPEG_DIR` to the prefix;
- `CARGO_TARGET_DIR` to a target folder of its own, `target/with-` and the prefix's folder name (`target/with-ffmpeg-9.1`), shared by the three tools: the usual `target/` stays on the system's FFmpeg, and neither rebuilds for the other. `run` starts the app from there (`target/with-ffmpeg-9.1/debug/clipra`);
- `CARGO_ENCODED_RUSTFLAGS` with an RPATH to the prefix's `lib/`: `-C link-arg=-Wl,--disable-new-dtags -C link-arg=-Wl,-rpath,<prefix>/lib`, after the flags of `RUSTFLAGS` in `env` or in the server's environment. `--disable-new-dtags` makes it a DT_RPATH, which also finds the libraries' own dependencies (with a DT_RUNPATH, libavformat could pick up the system's libavcodec). Give more compiler flags as `RUSTFLAGS`: `CARGO_ENCODED_RUSTFLAGS` in `env` is refused with `ffmpeg_dir`, since it would replace the RPATH.

It leaves the library path (`LD_LIBRARY_PATH`) alone. The binaries load our FFmpeg through their RPATH, and the programs they start keep the system's: with our libraries on the library path, the system's `ffmpeg` command that the tests make their media with fails to start (`symbol lookup error`), so those tests skip with `no ffmpeg CLI` and test nothing on the GPU, and a video player the app opens can fail the same way (Haruna on Fedora 45 does). On macOS the RPATH goes without `--disable-new-dtags`. Windows has no RPATH: there the prefix's `bin/` goes first on `PATH` for the tests and the app.

## What stays with a person

The server runs local commands only; the network is used by the tasks that download (pinned FFmpeg, ONNX Runtime and model sources, the RustSec database for `deny`, `budgets` with `remote`). Signing and pushing a release tag, publishing the draft release and the Flathub submission are not tools (`docs/release/publishing.md`).

## Adding a tool

A new `cargo xtask` task is reachable at once through `xtask`. To give it a tool of its own, add an entry to `catalog()` in `xtask/src/mcp/tools.rs` (name, description, JSON schema of its arguments, the function that turns them into commands) and the name to `serves_the_tasks` in `xtask/tests/mcp.rs`. `cargo test -p xtask` checks the schemas and the command lines.

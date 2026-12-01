//! Developer tasks: `cargo xtask <task>`.

mod budgets;
mod desktop;
mod ffmpeg;
mod flatpak;
mod package;
mod sbom;
mod util;

use std::process::ExitCode;

mod licenses;

mod fetch;
mod mcp;
mod models;
mod onnxruntime;

#[path = "../../crates/clipra-ui/src/theme_gen.rs"]
#[allow(dead_code)]
mod theme_gen;

const HELP: &str = "cargo xtask <task>

  theme             generate crates/clipra-ui/ui/theme.slint from design/tokens.json
  ffmpeg            build the LGPL FFmpeg (shared, no GPL, version3 or nonfree parts)
      --prefix DIR    install into DIR (default target/ffmpeg-9.1)
      --programs      also build ffmpeg and ffprobe, for testing (default target/ffmpeg-9.1-programs)
      --force         build again even when the prefix is up to date
      --check         only check the license of an installed prefix
  package           build the release binary against our FFmpeg and make dist/:
                    clipra-<version>-x86_64.tar.gz, .rpm, .deb, the FFmpeg source,
                    the SPDX SBOM and SHA256SUMS
      --version X     the release version (default: the workspace version)
      --ffmpeg DIR    the FFmpeg prefix (default target/ffmpeg-9.1, built when missing)
      --onnxruntime DIR
                      the ONNX Runtime prefix (default the dev cache's, built when missing)
      --skip-build    package the binary already in target/release
  desktop           put the build in target/release in the application menu, with the desktop
                    file and icons in ~/.local/share, so the desktop shows Clipra's name and
                    icon for its window
      --remove        take them out again
  flatpak-sources   write packaging/flatpak/cargo-sources.json from Cargo.lock (the format
                    of flatpak-cargo-generator) and onnxruntime-source.md
  licenses          generate the crate list of the Open source licenses screen
      --check         fail when it is stale
  budgets           measure the performance budgets of ADR 0006 (docs/benchmarks.md): build
                    clipra and clipra-bench against our FFmpeg, make the media, run them
      --machine M     reference or minimum: whose budgets apply (default reference, or
                      minimum with --remote)
      --remote HOST   copy the bundle and the media to ~/clipra-bench on HOST and run there
      --only RUN,...  only these runs (`clipra-bench list`); --skip RUN,... leaves some out
      --ffmpeg DIR    the FFmpeg prefix (default target/ffmpeg-9.1, built when missing)
      --skip-build    use the binaries already in target/bench-build
  onnxruntime       build ONNX Runtime with WebGPU, and its license texts, into the dev cache
      --prefix DIR    install into DIR (for `package --onnxruntime DIR`)
  models            convert the MediaPipe models to assets/models
      --check         verify they reproduce
  mcp               serve these tasks and the Makefile's to an AI agent over MCP (stdio);
                    .mcp.json registers it as clipra-dev, docs/agents/mcp.md describes it
      --wait SECONDS  how long a tool call waits for its job by default (50)";

fn main() -> ExitCode {
    let all: Vec<String> = std::env::args().skip(1).collect();
    let task = all.first().cloned();
    let mut rest = util::Args::new(all.iter().skip(1).cloned());
    let result = match task.as_deref() {
        Some("theme") => theme(),
        Some("ffmpeg") => ffmpeg::task(rest),
        Some("package") => package::task(rest),
        Some("desktop") => desktop::task(rest),
        Some("flatpak-sources") => flatpak::task(rest),
        Some("budgets") => budgets::task(rest),
        Some("mcp") => mcp::task(rest),
        None | Some("help" | "--help" | "-h") => {
            println!("{HELP}");
            Ok(())
        }
        Some("licenses") => {
            licenses::run(&util::root(), rest.flag("--check"));
            Ok(())
        }
        Some("onnxruntime") => {
            onnxruntime::main(&all[1..]);
            Ok(())
        }
        Some("models") => {
            models::main(&all[1..]);
            Ok(())
        }
        Some(other) => {
            eprintln!("unknown task: {other}\n\n{HELP}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn theme() -> anyhow::Result<()> {
    let root = util::root();
    let tokens = std::fs::read_to_string(root.join("design/tokens.json"))?;
    let out = root.join("crates/clipra-ui/ui/theme.slint");
    std::fs::write(&out, theme_gen::generate(&tokens))?;
    println!("wrote {}", out.display());
    Ok(())
}

//! Developer tasks: `cargo xtask <task>`.

use std::path::PathBuf;

mod fetch;
mod models;
mod onnxruntime;

#[path = "../../crates/clipra-ui/src/theme_gen.rs"]
#[allow(dead_code)]
mod theme_gen;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let task = args.first().cloned();
    match task.as_deref() {
        Some("onnxruntime") => onnxruntime::main(&args[1..]),
        Some("models") => models::main(&args[1..]),
        Some("theme") => {
            let tokens =
                std::fs::read_to_string(root().join("design/tokens.json")).expect("tokens");
            let out = root().join("crates/clipra-ui/ui/theme.slint");
            std::fs::write(&out, theme_gen::generate(&tokens)).expect("write theme.slint");
            println!("wrote {}", out.display());
        }
        None | Some("help") => println!(
            "cargo xtask <task>\n\n  \
             theme                    generate crates/clipra-ui/ui/theme.slint from design/tokens.json\n  \
             onnxruntime [--prefix D] build ONNX Runtime {} with WebGPU into the dev cache (or D)\n  \
             models [--check]         convert the MediaPipe models to assets/models (--check: \
             verify they reproduce)",
            onnxruntime::VERSION
        ),
        Some(other) => {
            eprintln!("unknown task: {other}");
            std::process::exit(2);
        }
    }
}

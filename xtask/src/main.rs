//! Developer tasks: `cargo xtask <task>`.

use std::path::PathBuf;

mod licenses;

#[path = "../../crates/clipra-ui/src/theme_gen.rs"]
#[allow(dead_code)]
mod theme_gen;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn main() {
    let task = std::env::args().nth(1);
    match task.as_deref() {
        Some("theme") => {
            let tokens =
                std::fs::read_to_string(root().join("design/tokens.json")).expect("tokens");
            let out = root().join("crates/clipra-ui/ui/theme.slint");
            std::fs::write(&out, theme_gen::generate(&tokens)).expect("write theme.slint");
            println!("wrote {}", out.display());
        }
        Some("licenses") => {
            let check = std::env::args().any(|a| a == "--check");
            licenses::run(&root(), check);
        }
        None | Some("help") => println!(
            "cargo xtask <task>\n\n  theme       generate crates/clipra-ui/ui/theme.slint from design/tokens.json\n  licenses    generate the crate list of the Open source licenses screen\n              (crates/clipra-ui/src/licenses/crates.rs); --check fails when it is stale"
        ),
        Some(other) => {
            eprintln!("unknown task: {other}");
            std::process::exit(2);
        }
    }
}

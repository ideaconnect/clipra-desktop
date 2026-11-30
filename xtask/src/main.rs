//! Developer tasks: `cargo xtask <task>`.

fn main() {
    let task = std::env::args().nth(1);
    match task.as_deref() {
        None | Some("help") => {
            println!("cargo xtask <task>\n\nTasks are added as the milestones need them.")
        }
        Some(other) => {
            eprintln!("unknown task: {other}");
            std::process::exit(2);
        }
    }
}

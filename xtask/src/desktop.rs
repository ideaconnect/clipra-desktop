//! `cargo xtask desktop`: puts the build in `target/release` in the application menu, with the
//! desktop file, metainfo and icons in the user's data folder (`~/.local/share`). A Wayland
//! desktop finds a window's name and icon by its app id (`tech.idct.Clipra`) in that desktop
//! file, so a build run from the tree without it shows a generic icon. `--remove` takes the
//! files out again.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

use crate::package::{APP_ID, share_files};
use crate::util::{self, Args};

pub fn task(mut args: Args) -> Result<()> {
    let remove = args.flag("--remove");
    args.finish()?;
    let share = data_home()?;
    if remove {
        for (_, to) in share_files()? {
            let path = share.join(to);
            if path.exists() {
                fs::remove_file(&path).with_context(|| format!("remove {}", path.display()))?;
                println!("removed {}", path.display());
            }
        }
    } else {
        let binary = util::root().join("target/release/clipra");
        if !binary.is_file() {
            bail!(
                "{} is not built yet: cargo build --release -p clipra",
                binary.display()
            );
        }
        for (from, to) in share_files()? {
            util::install(&from, &share.join(to), 0o644)?;
        }
        let desktop = share.join(format!("applications/{APP_ID}.desktop"));
        let entry = fs::read_to_string(&desktop)?;
        util::write_file(&desktop, launching(&entry, &binary), 0o644)?;
        println!(
            "{} is in the application menu ({}); `cargo xtask desktop --remove` takes it out",
            binary.display(),
            desktop.display()
        );
    }
    refresh(&share);
    Ok(())
}

/// The user's data folder: `$XDG_DATA_HOME`, or `~/.local/share`.
fn data_home() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os("XDG_DATA_HOME").filter(|d| !d.is_empty()) {
        return Ok(PathBuf::from(dir));
    }
    let home = std::env::var_os("HOME").context("HOME is not set")?;
    Ok(PathBuf::from(home).join(".local/share"))
}

/// The desktop entry `entry` with its `Exec` line starting `binary`.
fn launching(entry: &str, binary: &Path) -> String {
    let exec = format!("Exec={} %F", exec_quote(&binary.to_string_lossy()));
    let mut out = String::new();
    for line in entry.lines() {
        out.push_str(if line.starts_with("Exec=") {
            &exec
        } else {
            line
        });
        out.push('\n');
    }
    out
}

/// A path as one argument of an `Exec` key (Desktop Entry Specification, "The Exec key"):
/// quoted when it has a reserved character, with `"`, `` ` ``, `$` and `\` escaped inside the
/// quotes, and every `\` doubled again for the string value.
fn exec_quote(path: &str) -> String {
    const RESERVED: &[char] = &[
        ' ', '\t', '\n', '"', '\'', '\\', '>', '<', '~', '|', '&', ';', '$', '*', '?', '#', '(',
        ')', '`', '%',
    ];
    if !path.contains(RESERVED) {
        return path.to_string();
    }
    let mut quoted = String::from("\"");
    for c in path.chars() {
        match c {
            '"' | '`' | '$' => {
                quoted.push_str("\\\\");
                quoted.push(c);
            }
            '\\' => quoted.push_str("\\\\\\\\"),
            '%' => quoted.push_str("%%"),
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

/// Tells the desktop that the menu changed, with the tools it has for that (best effort).
fn refresh(share: &Path) {
    let quiet = |cmd: &mut Command| {
        cmd.stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .ok();
    };
    quiet(Command::new("update-desktop-database").arg(share.join("applications")));
    quiet(&mut Command::new("kbuildsycoca6"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_entry_starts_the_build() {
        let entry = "[Desktop Entry]\nName=Clipra\nExec=clipra %F\nIcon=tech.idct.Clipra\n";
        assert_eq!(
            launching(entry, Path::new("/home/a/clipra/target/release/clipra")),
            "[Desktop Entry]\nName=Clipra\nExec=/home/a/clipra/target/release/clipra %F\n\
             Icon=tech.idct.Clipra\n"
        );
    }

    #[test]
    fn a_path_with_reserved_characters_is_quoted() {
        assert_eq!(exec_quote("/opt/clipra"), "/opt/clipra");
        assert_eq!(exec_quote("/home/a b/clipra"), "\"/home/a b/clipra\"");
        assert_eq!(exec_quote("/x/$y/100%"), "\"/x/\\\\$y/100%%\"");
        assert_eq!(exec_quote("/x\\y"), "\"/x\\\\\\\\y\"");
    }
}

//! `cargo xtask flatpak-sources`: the generated files of the offline Flatpak build.
//!
//! Writes `packaging/flatpak/onnxruntime-source.md` (where each source in the ONNX Runtime
//! library comes from, installed with its licenses) and `packaging/flatpak/cargo-sources.json`
//! from `Cargo.lock` in exactly the format of
//! flatpak-cargo-generator (`flatpak/flatpak-builder-tools`, `cargo/flatpak-cargo-generator.py`):
//! every crates.io crate as an archive source with the lock file's SHA-256 and its
//! `.cargo-checksum.json`, and a `cargo/config` that replaces crates.io with the vendored
//! directory. Run it after every change to `Cargo.lock`.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::util::{self, Args};

const CRATES_IO: &str = "https://static.crates.io/crates";
const REGISTRY: &str = "registry+https://github.com/rust-lang/crates.io-index";

pub fn task(mut args: Args) -> Result<()> {
    let out = args
        .value("--output")?
        .map(PathBuf::from)
        .unwrap_or_else(|| util::root().join("packaging/flatpak/cargo-sources.json"));
    args.finish()?;
    let lock = std::fs::read_to_string(util::root().join("Cargo.lock"))?;
    let json = generate(&lock)?;
    util::write_file(&out, json, 0o644)?;
    println!("wrote {}", out.display());
    let md = onnxruntime_source_path();
    util::write_file(&md, crate::onnxruntime::source_md(), 0o644)?;
    println!("wrote {}", md.display());
    Ok(())
}

/// `packaging/flatpak/onnxruntime-source.md`.
pub fn onnxruntime_source_path() -> PathBuf {
    util::root().join("packaging/flatpak/onnxruntime-source.md")
}

/// A `[[package]]` of `Cargo.lock`.
#[derive(Default, Debug, PartialEq)]
pub struct LockedPackage {
    pub name: String,
    pub version: String,
    pub source: Option<String>,
    pub checksum: Option<String>,
}

/// Reads the packages of a `Cargo.lock` (version 3 or 4).
pub fn parse_lock(lock: &str) -> Vec<LockedPackage> {
    let mut packages = Vec::new();
    let mut current: Option<LockedPackage> = None;
    for line in lock.lines() {
        let line = line.trim();
        if line == "[[package]]" {
            packages.extend(current.take());
            current = Some(LockedPackage::default());
            continue;
        }
        if line.starts_with('[') {
            packages.extend(current.take());
            continue;
        }
        let (Some(pkg), Some((key, value))) = (current.as_mut(), line.split_once(" = ")) else {
            continue;
        };
        let Some(value) = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) else {
            continue;
        };
        match key {
            "name" => pkg.name = value.to_string(),
            "version" => pkg.version = value.to_string(),
            "source" => pkg.source = Some(value.to_string()),
            "checksum" => pkg.checksum = Some(value.to_string()),
            _ => {}
        }
    }
    packages.extend(current);
    packages
}

pub fn generate(lock: &str) -> Result<String> {
    let mut entries = Vec::new();
    for pkg in parse_lock(lock) {
        let Some(source) = &pkg.source else { continue };
        if source != REGISTRY {
            bail!(
                "{} {} comes from {source}: only crates.io is supported here, use \
                 flatpak-cargo-generator for other sources",
                pkg.name,
                pkg.version
            );
        }
        let checksum = pkg
            .checksum
            .as_deref()
            .with_context(|| format!("{} {} has no checksum", pkg.name, pkg.version))?;
        let dest = format!("cargo/vendor/{}-{}", pkg.name, pkg.version);
        entries.push(object(&[
            ("type", "archive"),
            ("archive-type", "tar-gzip"),
            (
                "url",
                &format!("{CRATES_IO}/{0}/{0}-{1}.crate", pkg.name, pkg.version),
            ),
            ("sha256", checksum),
            ("dest", &dest),
        ]));
        entries.push(object(&[
            ("type", "inline"),
            (
                "contents",
                &format!("{{\"package\": \"{checksum}\", \"files\": {{}}}}"),
            ),
            ("dest", &dest),
            ("dest-filename", ".cargo-checksum.json"),
        ]));
    }
    entries.push(object(&[
        ("type", "inline"),
        (
            "contents",
            "[source.vendored-sources]\ndirectory = \"cargo/vendor\"\n\n[source.crates-io]\nreplace-with = \"vendored-sources\"\n",
        ),
        ("dest", "cargo"),
        ("dest-filename", "config"),
    ]));
    Ok(format!("[\n{}\n]", entries.join(",\n")))
}

/// A JSON object with string values, indented as Python's `json.dump(indent=4)` inside a list.
fn object(fields: &[(&str, &str)]) -> String {
    let body = fields
        .iter()
        .map(|(k, v)| format!("        {}: {}", quote(k), quote(v)))
        .collect::<Vec<_>>()
        .join(",\n");
    format!("    {{\n{body}\n    }}")
}

/// A JSON string as Python writes it (`ensure_ascii`).
fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || (c as u32) > 0x7e => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The path of the generated file, for the checks of other tasks.
pub fn sources_path() -> PathBuf {
    util::root().join("packaging/flatpak/cargo-sources.json")
}

/// Whether `cargo-sources.json` matches `Cargo.lock`.
pub fn sources_up_to_date(root: &Path) -> Result<bool> {
    let lock = std::fs::read_to_string(root.join("Cargo.lock"))?;
    // A Windows checkout may have CRLF line ends.
    let current = std::fs::read_to_string(sources_path())
        .unwrap_or_default()
        .replace("\r\n", "\n");
    let md = std::fs::read_to_string(onnxruntime_source_path())
        .unwrap_or_default()
        .replace("\r\n", "\n");
    Ok(current == generate(&lock)? && md == crate::onnxruntime::source_md())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    const LOCK: &str = r#"# This file is automatically @generated by Cargo.
version = 4

[[package]]
name = "adler2"
version = "2.0.1"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "320119579fcad9c21884f5c4861d16174d0e06250625266f50fe6898340abefa"

[[package]]
name = "clipra"
version = "0.1.0"
dependencies = [
 "adler2",
]
"#;

    #[test]
    fn parses_the_lock_file() {
        let pkgs = parse_lock(LOCK);
        assert_eq!(pkgs.len(), 2);
        assert_eq!(pkgs[0].name, "adler2");
        assert_eq!(pkgs[0].version, "2.0.1");
        assert_eq!(pkgs[1].source, None);
    }

    #[test]
    fn writes_the_generator_format() {
        let json = generate(LOCK).unwrap();
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        let list = value.as_array().unwrap();
        assert_eq!(list.len(), 3);
        assert_eq!(
            list[0]["url"],
            "https://static.crates.io/crates/adler2/adler2-2.0.1.crate"
        );
        assert_eq!(list[1]["dest-filename"], ".cargo-checksum.json");
        assert_eq!(list[2]["dest"], "cargo");
        assert!(json.starts_with("[\n    {\n        \"type\": \"archive\",\n"));
    }

    /// The string fields of each `name { ... }` literal in Rust source: `key: "value",` lines.
    fn literals<'a>(text: &'a str, name: &str) -> Vec<BTreeMap<&'a str, &'a str>> {
        text.split(&format!("{name} {{\n"))
            .skip(1)
            .map(|block| {
                block
                    .lines()
                    .take_while(|l| !l.trim_start().starts_with('}'))
                    .filter_map(|l| {
                        let (key, value) = l.trim().split_once(": \"")?;
                        Some((key, value.strip_suffix("\",")?))
                    })
                    .collect()
            })
            .filter(|fields: &BTreeMap<_, _>| !fields.is_empty())
            .collect()
    }

    /// The Flatpak builds clipra-ml offline from the archives `crates/clipra-ml/build.rs` pins:
    /// whisper.cpp and the SPIR-V headers (`Release`), Marian and its submodules (`Part`, in
    /// order, each inside the one before), unpacked where the `_SOURCE` variables point.
    #[test]
    fn flatpak_manifest_has_the_clipra_ml_sources() {
        let build = std::fs::read_to_string(util::root().join("crates/clipra-ml/build.rs"))
            .unwrap()
            .replace("\r\n", "\n");
        let manifest =
            std::fs::read_to_string(util::root().join("packaging/flatpak/tech.idct.Clipra.yml"))
                .unwrap()
                .replace("\r\n", "\n");
        let module = &manifest[manifest
            .find("  - name: clipra\n")
            .expect("the manifest has a clipra module")..];
        let archive = |url: &str, sha256: &str, dest: &str| {
            let entry = format!(
                "      - type: archive\n        url: {url}\n        sha256: {sha256}\n        dest: ml-deps/{dest}\n"
            );
            module
                .find(&entry)
                .unwrap_or_else(|| panic!("the clipra module unpacks:\n{entry}"))
        };

        let releases = literals(&build, "Release");
        for (var, dest) in [
            ("CLIPRA_WHISPER_SOURCE", "whisper.cpp"),
            ("CLIPRA_SPIRV_HEADERS_SOURCE", "spirv-headers"),
        ] {
            let release = releases
                .iter()
                .find(|r| r.get("source_var") == Some(&var))
                .unwrap_or_else(|| panic!("build.rs has the release of {var}"));
            archive(release["url"], release["sha256"], dest);
            assert!(
                module.contains(&format!(
                    "        {var}: /run/build/clipra/ml-deps/{dest}\n"
                )),
                "the clipra module sets {var}"
            );
            if var == "CLIPRA_WHISPER_SOURCE" {
                // The build checks that the binary has this whisper.cpp.
                let version = release["root"].strip_prefix("whisper.cpp-").unwrap();
                let check = format!("grep -q '^whisper\\.cpp {}", version.replace('.', "\\."));
                assert!(module.contains(&check), "the clipra module checks: {check}");
            }
        }

        let parts = literals(&build, "Part");
        assert_eq!(parts.len(), 6, "build.rs has Marian and five submodules");
        let mut last = 0;
        for part in &parts {
            let url = format!(
                "https://github.com/{}/archive/{}.tar.gz",
                part["repo"], part["commit"]
            );
            let dest = match part["path"] {
                "" => "marian".to_string(),
                path => format!("marian/{path}"),
            };
            let at = archive(&url, part["sha256"], &dest);
            assert!(
                at > last,
                "the clipra module unpacks {dest} after the tree it is in"
            );
            last = at;
        }
        assert!(
            module.contains("        CLIPRA_MARIAN_SOURCE: /run/build/clipra/ml-deps/marian\n")
        );
        assert!(module.contains("grep -q '^Marian (' check-ai.txt"));
        // Building without them would drop Auto captions and caption translation.
        for var in [
            "CLIPRA_NO_WHISPER",
            "CLIPRA_NO_MARIAN",
            "CLIPRA_WHISPER_VULKAN",
        ] {
            assert!(!manifest.contains(var), "the manifest must not set {var}");
        }
    }

    /// The Flatpak builds the release of the workspace version, as `cargo xtask package` does:
    /// without `CLIPRA_VERSION` it would be a development build (spec section 22).
    #[test]
    fn flatpak_manifest_builds_the_release() {
        let manifest =
            std::fs::read_to_string(util::root().join("packaging/flatpak/tech.idct.Clipra.yml"))
                .unwrap()
                .replace("\r\n", "\n");
        let module = &manifest[manifest
            .find("  - name: clipra\n")
            .expect("the manifest has a clipra module")..];
        let version = crate::package::workspace_version().unwrap();
        let env = format!("        CLIPRA_VERSION: '{version}'\n");
        assert!(
            module.contains(&env),
            "the clipra module builds the release of the workspace version:\n{env}"
        );
        assert_eq!(manifest.matches("CLIPRA_VERSION").count(), 1);
        assert!(module.contains("/app/bin/clipra --version | grep 'development build'"));
    }

    #[test]
    fn checked_in_sources_match_the_lock_file() {
        assert!(
            sources_up_to_date(&util::root()).unwrap(),
            "packaging/flatpak/cargo-sources.json is stale: run `cargo xtask flatpak-sources`"
        );
    }
}

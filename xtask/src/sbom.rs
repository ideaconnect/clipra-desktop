//! The SPDX 2.3 SBOM and the license texts of the release packages.
//!
//! The Rust crates are the runtime dependencies of `clipra` in `cargo metadata` (normal
//! dependencies for x86_64 Linux; build scripts, proc macros and their dependencies do not end
//! up in the binary). Each crate is used under the licenses `deny.toml` allows (ADR 0002): for
//! an expression with a choice, the first allowed alternative is the concluded license.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::util;
use crate::{flatpak, onnxruntime};

const HOMEPAGE: &str = "https://github.com/ideaconnect/clipra-desktop";
const SUPPLIER: &str = "Organization: IDCT Bartosz Pachołek";

#[derive(Debug, Clone)]
pub struct Crate {
    pub name: String,
    pub version: String,
    /// The declared SPDX expression, `/` already read as `OR`.
    pub license: Option<String>,
    /// The licenses it is used under.
    pub concluded: Option<String>,
    pub checksum: Option<String>,
    pub dir: PathBuf,
    pub license_file: Option<PathBuf>,
    pub repository: Option<String>,
    pub workspace: bool,
}

/// A C library shipped in `lib/`.
#[derive(Debug, Clone)]
pub struct CLib {
    pub name: String,
    /// Its folder under `share/doc/clipra/licenses`.
    pub folder: String,
    pub version: String,
    pub license: String,
    pub url: String,
    pub download: String,
    pub sha256: Option<String>,
    pub files: Vec<String>,
    pub license_files: Vec<PathBuf>,
    /// A folder of license texts, copied as it is (ONNX Runtime's `licenses/`).
    pub license_dir: Option<PathBuf>,
    pub comment: String,
    /// Shipped by every package (FFmpeg); otherwise only by the .tar.gz and the .deb.
    pub bundled_everywhere: bool,
}

/// The crates compiled into `clipra`.
pub fn crates(root: &Path) -> Result<Vec<Crate>> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let out = util::output(
        Command::new(&cargo)
            .args(["metadata", "--format-version", "1", "--locked"])
            .args(["--filter-platform", "x86_64-unknown-linux-gnu"])
            .current_dir(root),
    )?;
    let meta: Value = serde_json::from_str(&out)?;
    let lock = fs::read_to_string(root.join("Cargo.lock"))?;
    let checksums: BTreeMap<(String, String), String> = flatpak::parse_lock(&lock)
        .into_iter()
        .filter_map(|p| Some(((p.name, p.version), p.checksum?)))
        .collect();
    let workspace: BTreeSet<&str> = meta["workspace_members"]
        .as_array()
        .context("workspace_members")?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let packages: BTreeMap<&str, &Value> = meta["packages"]
        .as_array()
        .context("packages")?
        .iter()
        .filter_map(|p| Some((p["id"].as_str()?, p)))
        .collect();
    // What the release build compiles in: `cargo tree` resolves the features of `clipra`
    // alone (`cargo metadata` unifies those of every workspace member and test).
    let tree = util::output(
        Command::new(&cargo)
            .args([
                "tree",
                "-p",
                "clipra",
                "--locked",
                "--color",
                "never",
                "--no-dedupe",
                "--prefix",
                "none",
            ])
            .args([
                "--target",
                "x86_64-unknown-linux-gnu",
                "-e",
                "normal,no-proc-macro",
            ])
            .args(["-f", "{p}"])
            .current_dir(root),
    )?;
    let built: BTreeSet<(String, String)> = tree
        .lines()
        .filter_map(|l| {
            let mut words = l.split_whitespace();
            let name = words.next()?;
            let version = words.next()?.strip_prefix('v')?;
            Some((name.to_string(), version.to_string()))
        })
        .collect();

    let policy = Policy::load(root)?;
    let mut crates = Vec::new();
    for (id, pkg) in packages {
        let name = pkg["name"].as_str().unwrap_or_default().to_string();
        let version = pkg["version"].as_str().unwrap_or_default().to_string();
        if !built.contains(&(name.clone(), version.clone())) {
            continue;
        }
        let license = pkg["license"].as_str().map(|l| l.replace('/', " OR "));
        let concluded = match &license {
            Some(l) => Some(policy.conclude(&name, l).with_context(|| {
                format!("{name} {version} is under {l}, outside the ADR 0002 policy")
            })?),
            None => None,
        };
        let manifest = PathBuf::from(pkg["manifest_path"].as_str().unwrap_or_default());
        let dir = manifest.parent().map(Path::to_path_buf).unwrap_or_default();
        crates.push(Crate {
            checksum: checksums.get(&(name.clone(), version.clone())).cloned(),
            license_file: pkg["license_file"].as_str().map(|f| dir.join(f)),
            repository: pkg["repository"].as_str().map(String::from),
            workspace: workspace.contains(id),
            name,
            version,
            license,
            concluded,
            dir,
        });
    }
    if crates.len() != built.len() {
        bail!(
            "cargo tree lists {} crates, cargo metadata has {}",
            built.len(),
            crates.len()
        );
    }
    crates.sort_by(|a, b| (&a.name, &a.version).cmp(&(&b.name, &b.version)));
    Ok(crates)
}

/// The license policy of `deny.toml`.
pub struct Policy {
    allowed: Vec<String>,
    exceptions: Vec<(String, Vec<String>)>,
}

impl Policy {
    pub fn load(root: &Path) -> Result<Self> {
        Self::parse(&fs::read_to_string(root.join("deny.toml"))?)
    }

    fn parse(deny: &str) -> Result<Self> {
        let mut allowed = Vec::new();
        let mut exceptions = Vec::new();
        let mut section = String::new();
        let mut in_allow = false;
        for line in deny.lines() {
            let line = line.split('#').next().unwrap_or_default().trim();
            if line.starts_with('[') && !line.contains('=') {
                section = line.to_string();
                continue;
            }
            if section != "[licenses]" {
                continue;
            }
            if line.starts_with("allow = [") {
                in_allow = true;
            }
            if in_allow {
                allowed.extend(quoted(line.trim_start_matches("allow = ")));
                if line.ends_with(']') {
                    in_allow = false;
                }
                continue;
            }
            if let Some(rest) = line.strip_prefix("{ crate = ") {
                let mut words = quoted(rest).into_iter();
                if let Some(name) = words.next() {
                    exceptions.push((name, words.collect()));
                }
            }
        }
        if allowed.is_empty() {
            bail!("deny.toml has no [licenses] allow list");
        }
        Ok(Self {
            allowed,
            exceptions,
        })
    }

    fn allows(&self, crate_name: &str, license: &str) -> bool {
        self.allowed.iter().any(|a| a == license)
            || self
                .exceptions
                .iter()
                .any(|(c, ls)| c == crate_name && ls.iter().any(|l| l == license))
    }

    /// The licenses a crate is used under, joined with AND.
    pub fn conclude(&self, crate_name: &str, expression: &str) -> Option<String> {
        let expr = parse_expression(expression).ok()?;
        let mut chosen = Vec::new();
        self.choose(crate_name, &expr, &mut chosen)
            .then(|| dedup(chosen).join(" AND "))
    }

    fn choose(&self, crate_name: &str, expr: &Expr, out: &mut Vec<String>) -> bool {
        match expr {
            Expr::License(l) => {
                let ok = self.allows(crate_name, l);
                if ok {
                    out.push(l.clone());
                }
                ok
            }
            Expr::And(parts) => parts.iter().all(|p| self.choose(crate_name, p, out)),
            Expr::Or(parts) => parts.iter().any(|p| {
                let mut tmp = Vec::new();
                let ok = self.choose(crate_name, p, &mut tmp);
                if ok {
                    out.extend(tmp);
                }
                ok
            }),
        }
    }
}

fn quoted(s: &str) -> Vec<String> {
    s.split('"').skip(1).step_by(2).map(String::from).collect()
}

fn dedup(items: Vec<String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    items
        .into_iter()
        .filter(|i| seen.insert(i.clone()))
        .collect()
}

#[derive(Debug, PartialEq)]
enum Expr {
    /// A license, with its exception (`Apache-2.0 WITH LLVM-exception`).
    License(String),
    And(Vec<Expr>),
    Or(Vec<Expr>),
}

fn parse_expression(s: &str) -> Result<Expr> {
    let spaced = s.replace('(', " ( ").replace(')', " ) ");
    let tokens: Vec<&str> = spaced.split_whitespace().collect();
    let mut pos = 0;
    let expr = parse_or(&tokens, &mut pos)?;
    if pos != tokens.len() {
        bail!("unexpected {:?} in {s:?}", tokens[pos]);
    }
    Ok(expr)
}

fn parse_or(t: &[&str], pos: &mut usize) -> Result<Expr> {
    let mut parts = vec![parse_and(t, pos)?];
    while t.get(*pos) == Some(&"OR") {
        *pos += 1;
        parts.push(parse_and(t, pos)?);
    }
    Ok(if parts.len() == 1 {
        parts.pop().unwrap()
    } else {
        Expr::Or(parts)
    })
}

fn parse_and(t: &[&str], pos: &mut usize) -> Result<Expr> {
    let mut parts = vec![parse_primary(t, pos)?];
    while t.get(*pos) == Some(&"AND") {
        *pos += 1;
        parts.push(parse_primary(t, pos)?);
    }
    Ok(if parts.len() == 1 {
        parts.pop().unwrap()
    } else {
        Expr::And(parts)
    })
}

fn parse_primary(t: &[&str], pos: &mut usize) -> Result<Expr> {
    match t.get(*pos) {
        Some(&"(") => {
            *pos += 1;
            let e = parse_or(t, pos)?;
            if t.get(*pos) != Some(&")") {
                bail!("missing )");
            }
            *pos += 1;
            Ok(e)
        }
        Some(id) if !matches!(*id, ")" | "AND" | "OR" | "WITH") => {
            *pos += 1;
            if t.get(*pos) == Some(&"WITH") {
                let exception = t.get(*pos + 1).context("WITH needs an exception")?;
                *pos += 2;
                Ok(Expr::License(format!("{id} WITH {exception}")))
            } else {
                Ok(Expr::License(id.to_string()))
            }
        }
        other => bail!("unexpected {other:?}"),
    }
}

/// The license identifiers of an expression, for the LicenseRef declarations.
fn identifiers(expr: &str) -> Vec<String> {
    expr.replace(['(', ')'], " ")
        .split_whitespace()
        .filter(|w| !matches!(*w, "AND" | "OR" | "WITH"))
        .map(String::from)
        .collect()
}

/// What the `clipra` binary carries besides its crates (docs/third-party.md): the native code
/// `clipra-ml` builds and links statically (whisper.cpp, Marian with the code it builds in,
/// RNNoise) and the fonts and models it embeds. Header-only code used at build time is left out.
pub const BUILT_IN: &[(&str, &str)] = &[
    ("whisper.cpp and ggml", "MIT"),
    (
        "Marian NMT, intgemm, cnpy, faiss, mio, phf, spdlog, yaml-cpp and zstr",
        "MIT",
    ),
    ("SentencePiece and ruy (in Marian)", "Apache-2.0"),
    (
        "cpuinfo, clog, simd_utils and pathie-cpp (in Marian)",
        "BSD-2-Clause",
    ),
    ("CLI11 and half_float (in Marian)", "BSD-3-Clause"),
    ("zlib and sse_mathfun (in Marian)", "Zlib"),
    ("RNNoise", "BSD-3-Clause"),
    ("Bricolage Grotesque, Geist and Geist Mono", "OFL-1.1"),
    (
        "MediaPipe selfie segmenter and BlazeFace models",
        "Apache-2.0",
    ),
];

/// Slint's license, as the crates name it.
const SLINT_LICENSE: &str = "LicenseRef-Slint-Royalty-free-2.0";

/// Slint's license in AppStream metadata: not an open-source license, so it is named as
/// proprietary, with where its terms are.
const SLINT_APPSTREAM: &str =
    "LicenseRef-proprietary=https://slint.dev/terms-and-conditions#royalty-free";

/// The licenses of the crates and of what the binary carries besides them, sorted.
fn binary_licenses(crates: &[Crate]) -> BTreeSet<String> {
    let mut licenses = BTreeSet::new();
    for l in crates.iter().flat_map(|c| c.concluded.iter()) {
        licenses.extend(l.split(" AND ").map(|s| s.trim().to_string()));
    }
    for (_, l) in BUILT_IN {
        licenses.extend(l.split(" AND ").map(|s| s.trim().to_string()));
    }
    licenses
}

/// The License field of a package: every license that applies to what it ships.
pub fn package_license(crates: &[Crate], clibs: &[CLib], with_codecs: bool) -> Result<String> {
    let mut licenses = vec!["Apache-2.0".to_string()];
    for clib in clibs.iter().filter(|c| with_codecs || c.bundled_everywhere) {
        licenses.extend(clib.license.split(" AND ").map(|s| s.trim().to_string()));
    }
    licenses.extend(binary_licenses(crates));
    Ok(dedup(licenses).join(" AND "))
}

/// The metainfo's `project_license`: every license that applies to what the Flatpak ships (the
/// `clipra` binary, our FFmpeg and ONNX Runtime; the codecs and Mesa come from the runtime).
/// Slint is named as proprietary, so Flathub shows the app as such: accurate, as the owner
/// decided.
pub fn appstream_license(crates: &[Crate]) -> String {
    let mut licenses = vec!["Apache-2.0".to_string(), "LGPL-2.1-or-later".to_string()];
    let mut rest = binary_licenses(crates);
    rest.extend(onnxruntime::LICENSE.split(" AND ").map(String::from));
    let slint = rest.contains(SLINT_LICENSE);
    licenses.extend(rest.into_iter().filter(|l| l != SLINT_LICENSE));
    if slint {
        licenses.push(SLINT_APPSTREAM.to_string());
    }
    dedup(licenses).join(" AND ")
}

/// The license files of a crate: its `license-file`, then `LICENSE*`, `COPYING*`, `NOTICE*`
/// and `LICENSES/*` in its directory.
fn crate_license_files(c: &Crate) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = c.license_file.iter().cloned().collect();
    let mut candidates = Vec::new();
    for dir in [c.dir.clone(), c.dir.join("LICENSES")] {
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                let wanted = dir.ends_with("LICENSES")
                    || ["license", "licence", "copying", "notice", "copyright"]
                        .iter()
                        .any(|p| name.starts_with(p));
                if wanted && path.is_file() {
                    candidates.push(path);
                }
            }
        }
    }
    candidates.sort();
    for path in candidates {
        if !files.contains(&path) {
            files.push(path);
        }
    }
    files
}

/// THIRD-PARTY-LICENSES.txt: every shipped component with its license texts; crates with the
/// same texts share one copy.
pub fn third_party_licenses(crates: &[Crate], clibs: &[CLib], with_codecs: bool) -> Result<String> {
    let mut out = String::from(
        "Third-party licenses\n====================\n\nClipra is licensed under the Apache \
         License 2.0 (LICENSE). It contains or loads the components below, each under the \
         license given (\"used under\" names the choice where a component offers several).\n\n\
         C libraries in lib/\n-------------------\n\n",
    );
    for clib in clibs.iter().filter(|c| with_codecs || c.bundled_everywhere) {
        out.push_str(&format!(
            "{} {}: {}\n  {}\n  Files: {}\n",
            clib.name,
            clib.version,
            clib.license,
            clib.url,
            clib.files.join(", ")
        ));
        for file in &clib.license_files {
            out.push_str(&format!(
                "  License text: licenses/{}/{}\n",
                clib.folder,
                file.file_name().unwrap().to_string_lossy()
            ));
        }
        if clib.license_dir.is_some() {
            out.push_str(&format!(
                "  License texts, and where the source of each part is: licenses/{}/\n",
                clib.folder
            ));
        }
        out.push('\n');
    }
    out.push_str("Rust crates compiled into bin/clipra\n------------------------------------\n");
    let mut groups: BTreeMap<String, (String, Vec<String>)> = BTreeMap::new();
    for c in crates.iter().filter(|c| !c.workspace) {
        let mut text = String::new();
        for file in crate_license_files(c) {
            let body =
                fs::read_to_string(&file).with_context(|| format!("read {}", file.display()))?;
            text.push_str(&format!(
                "--- {} ---\n{}\n",
                file.file_name().unwrap().to_string_lossy(),
                body.trim_end()
            ));
        }
        if text.is_empty() {
            text = "(The crate has no license file; its license is the SPDX license named \
                    above.)\n"
                .into();
        }
        let line = format!(
            "{} {} ({}; used under {})",
            c.name,
            c.version,
            c.license.as_deref().unwrap_or("no license field"),
            c.concluded.as_deref().unwrap_or("NOASSERTION")
        );
        groups
            .entry(util::sha256_bytes(text.as_bytes()))
            .or_insert_with(|| (text, Vec::new()))
            .1
            .push(line);
    }
    let mut groups: Vec<_> = groups.into_values().collect();
    groups.sort_by(|a, b| a.1.cmp(&b.1));
    for (text, names) in groups {
        out.push_str(
            "\n========================================================================\n",
        );
        for name in names {
            out.push_str(&format!("{name}\n"));
        }
        out.push('\n');
        out.push_str(&text);
    }
    Ok(out)
}

fn spdx_id(kind: &str, name: &str, version: &str) -> String {
    let clean = |s: &str| {
        s.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '.' {
                    c
                } else {
                    '-'
                }
            })
            .collect::<String>()
    };
    format!("SPDXRef-{kind}-{}-{}", clean(name), clean(version))
}

/// The SPDX 2.3 JSON document of a release.
pub fn document(
    version: &str,
    crates: &[Crate],
    clibs: &[CLib],
    binary_sha: &str,
) -> Result<Value> {
    let app = "SPDXRef-Package-clipra";
    let mut packages = vec![json!({
        "SPDXID": app,
        "name": "clipra",
        "versionInfo": version,
        "supplier": SUPPLIER,
        "downloadLocation": format!("git+{HOMEPAGE}.git@v{version}"),
        "homepage": HOMEPAGE,
        "filesAnalyzed": false,
        "licenseConcluded": "Apache-2.0",
        "licenseDeclared": "Apache-2.0",
        "copyrightText": "NOASSERTION",
        "primaryPackagePurpose": "APPLICATION",
        "comment": format!("bin/clipra, SHA-256 {binary_sha}. Packaged as clipra-{version}-x86_64.tar.gz, .rpm and .deb."),
    })];
    let mut relationships = vec![json!({
        "spdxElementId": "SPDXRef-DOCUMENT",
        "relationshipType": "DESCRIBES",
        "relatedSpdxElement": app,
    })];
    let mut refs = BTreeSet::new();
    for c in crates
        .iter()
        .filter(|c| !(c.workspace && c.name == "clipra"))
    {
        let id = spdx_id("Crate", &c.name, &c.version);
        let declared = c.license.clone().unwrap_or_else(|| "NOASSERTION".into());
        let concluded = c.concluded.clone().unwrap_or_else(|| "NOASSERTION".into());
        refs.extend(identifiers(&declared));
        let mut pkg = json!({
            "SPDXID": id,
            "name": c.name,
            "versionInfo": c.version,
            "supplier": "NOASSERTION",
            "downloadLocation": if c.workspace {
                format!("git+{HOMEPAGE}.git@v{version}")
            } else if c.dir.components().any(|p| p.as_os_str() == "third_party") {
                // Clipra's copy of a crates.io crate, patched in (ADR 0007).
                format!("git+{HOMEPAGE}.git@v{version}#third_party/{}", c.name)
            } else {
                format!("https://crates.io/api/v1/crates/{}/{}/download", c.name, c.version)
            },
            "filesAnalyzed": false,
            "licenseConcluded": concluded,
            "licenseDeclared": declared,
            "copyrightText": "NOASSERTION",
            "primaryPackagePurpose": "LIBRARY",
            "externalRefs": [{
                "referenceCategory": "PACKAGE-MANAGER",
                "referenceType": "purl",
                "referenceLocator": format!("pkg:cargo/{}@{}", c.name, c.version),
            }],
        });
        if let Some(sum) = &c.checksum {
            pkg["checksums"] = json!([{ "algorithm": "SHA256", "checksumValue": sum }]);
        }
        if let Some(repo) = &c.repository {
            pkg["homepage"] = json!(repo);
        }
        packages.push(pkg);
        relationships.push(json!({
            "spdxElementId": app,
            "relationshipType": "STATIC_LINK",
            "relatedSpdxElement": id,
        }));
    }
    for clib in clibs {
        let id = spdx_id("CLib", &clib.name, &clib.version);
        refs.extend(identifiers(&clib.license));
        let mut pkg = json!({
            "SPDXID": id,
            "name": clib.name,
            "versionInfo": clib.version,
            "supplier": "NOASSERTION",
            "downloadLocation": clib.download,
            "homepage": clib.url,
            "filesAnalyzed": false,
            "licenseConcluded": clib.license,
            "licenseDeclared": clib.license,
            "copyrightText": "NOASSERTION",
            "primaryPackagePurpose": "LIBRARY",
            "comment": format!("{} Files: {}.", clib.comment, clib.files.join(", ")),
        });
        if let Some(sum) = &clib.sha256 {
            pkg["checksums"] = json!([{ "algorithm": "SHA256", "checksumValue": sum }]);
        }
        packages.push(pkg);
        relationships.push(json!({
            "spdxElementId": app,
            "relationshipType": "DYNAMIC_LINK",
            "relatedSpdxElement": id,
        }));
    }
    let extracted: Vec<Value> = refs
        .iter()
        .filter(|r| r.starts_with("LicenseRef-"))
        .map(|r| {
            json!({
                "licenseId": r,
                "name": r.trim_start_matches("LicenseRef-"),
                "extractedText": format!(
                    "{r}: see the license files of the components that declare it \
                     (share/doc/clipra/THIRD-PARTY-LICENSES.txt)."
                ),
            })
        })
        .collect();
    Ok(json!({
        "spdxVersion": "SPDX-2.3",
        "dataLicense": "CC0-1.0",
        "SPDXID": "SPDXRef-DOCUMENT",
        "name": format!("clipra-{version}"),
        "documentNamespace": format!(
            "{HOMEPAGE}/releases/tag/v{version}/spdx/clipra-{version}-{}",
            &binary_sha[..16]
        ),
        "creationInfo": {
            "created": util::timestamp(),
            "creators": ["Tool: clipra-xtask-package", SUPPLIER],
        },
        "packages": packages,
        "relationships": relationships,
        "hasExtractedLicensingInfos": extracted,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> Policy {
        Policy::load(&util::root()).unwrap()
    }

    /// The metainfo says every license of what the Flatpak ships. After a dependency change,
    /// the failure prints the line to put in the metainfo.
    #[test]
    fn the_metainfo_license_is_what_the_flatpak_ships() {
        let root = util::root();
        let expected = appstream_license(&crates(&root).unwrap());
        let metainfo =
            fs::read_to_string(root.join("packaging/linux/tech.idct.Clipra.metainfo.xml")).unwrap();
        let line = metainfo
            .lines()
            .find_map(|l| {
                l.trim()
                    .strip_prefix("<project_license>")?
                    .strip_suffix("</project_license>")
            })
            .unwrap();
        assert_eq!(
            line, expected,
            "set project_license in the metainfo to this"
        );
        assert!(
            line.ends_with(SLINT_APPSTREAM),
            "Slint is named as proprietary"
        );
    }

    #[test]
    fn reads_deny_toml() {
        let p = policy();
        assert!(p.allows("any", "MIT"));
        assert!(p.allows("any", "Apache-2.0 WITH LLVM-exception"));
        assert!(!p.allows("any", "GPL-3.0-only"));
        assert!(p.allows("slint", "LicenseRef-Slint-Royalty-free-2.0"));
        assert!(!p.allows("other", "LicenseRef-Slint-Royalty-free-2.0"));
    }

    #[test]
    fn concludes_the_allowed_choice() {
        let p = policy();
        assert_eq!(p.conclude("x", "MIT OR Apache-2.0").as_deref(), Some("MIT"));
        assert_eq!(
            p.conclude("x", "(MIT OR Apache-2.0) AND Unicode-3.0")
                .as_deref(),
            Some("MIT AND Unicode-3.0")
        );
        assert_eq!(
            p.conclude("x", "LGPL-2.1-or-later OR MIT").as_deref(),
            Some("MIT")
        );
        assert_eq!(
            p.conclude("x", "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT")
                .as_deref(),
            Some("Apache-2.0 WITH LLVM-exception")
        );
        assert_eq!(
            p.conclude(
                "i-slint-core",
                "GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0"
            )
            .as_deref(),
            Some("LicenseRef-Slint-Royalty-free-2.0")
        );
        assert_eq!(p.conclude("x", "GPL-3.0-only"), None);
        assert_eq!(p.conclude("x", "MIT AND GPL-2.0-only"), None);
    }

    #[test]
    fn parses_expressions() {
        assert_eq!(
            parse_expression("A OR B AND C").unwrap(),
            Expr::Or(vec![
                Expr::License("A".into()),
                Expr::And(vec![Expr::License("B".into()), Expr::License("C".into())])
            ])
        );
        assert!(parse_expression("(A OR B").is_err());
        assert!(parse_expression("A OR").is_err());
        assert_eq!(
            identifiers("(MIT OR LicenseRef-X) AND Apache-2.0 WITH LLVM-exception"),
            vec!["MIT", "LicenseRef-X", "Apache-2.0", "LLVM-exception"]
        );
    }

    #[test]
    fn the_runtime_crates_are_all_allowed() {
        let crates = crates(&util::root()).unwrap();
        assert!(
            crates
                .iter()
                .any(|c| c.name == "clipra-model" && c.workspace)
        );
        assert!(crates.iter().any(|c| c.name == "wgpu"));
        // Build-time only, or only enabled by other workspace members: not in the binary.
        for absent in ["bindgen", "slint-build", "i-slint-backend-linuxkms"] {
            assert!(!crates.iter().any(|c| c.name == absent), "{absent}");
        }
    }
}

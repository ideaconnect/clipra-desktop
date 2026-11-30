//! Every user-visible string goes through `@tr()` with English and Polish (CLAUDE.md): each
//! `@tr` string in `ui/`, and each `tr`, `trf`, `tr_n` and `trc` string of the view models in
//! `src/` and its folders, has a Polish translation in `lang/pl/LC_MESSAGES/clipra-ui.po`, and the
//! file has no stale or duplicate entries.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The string literal starting at `s[0] == '"'`, unescaped, and the rest after it.
fn string_literal(s: &str) -> Option<(String, &str)> {
    let mut out = String::new();
    let mut chars = s.strip_prefix('"')?.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '\\' => {
                let (_, e) = chars.next()?;
                out.push(match e {
                    'n' => '\n',
                    other => other,
                });
            }
            '"' => return Some((out, &s[i + 2..])),
            c => out.push(c),
        }
    }
    None
}

/// How a string with a context is keyed: `msgctxt` and `msgid` joined as gettext joins them.
fn with_context(context: &str, msgid: &str) -> String {
    format!("{context}\u{4}{msgid}")
}

/// The msgids of the `@tr` calls in `source` (singular and plural forms). A string with a
/// context, `@tr("Transition" => "Split")`, is keyed by both.
fn tr_strings(source: &str, out: &mut BTreeSet<String>) {
    let mut rest = source;
    while let Some(at) = rest.find("@tr(") {
        rest = &rest[at + 4..];
        let Some((first, mut after)) = string_literal(rest.trim_start()) else {
            continue;
        };
        let mut msgid = first.clone();
        if let Some(text) = after.trim_start().strip_prefix("=>")
            && let Some((text, tail)) = string_literal(text.trim_start())
        {
            msgid = with_context(&first, &text);
            after = tail;
        }
        out.insert(msgid);
        // A plural form: @tr("{n} project" | "{n} projects" % n)
        if let Some(plural) = after.trim_start().strip_prefix('|')
            && let Some((msgid_plural, _)) = string_literal(plural.trim_start())
        {
            out.insert(msgid_plural);
        }
        rest = after;
    }
}

/// The msgids of the view models' `tr("…")`, `trf("…", …)`, `tr_n("…", "…", n)` and
/// `trc("context", "…")` calls.
fn rust_tr_strings(source: &str, out: &mut BTreeSet<String>) {
    let mut rest = source;
    while let Some(at) = rest.find("trc(") {
        let ours = !rest[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_');
        rest = &rest[at + 4..];
        if !ours {
            continue;
        }
        if let Some((context, after)) = string_literal(rest.trim_start())
            && let Some(after) = after.trim_start().strip_prefix(',')
            && let Some((msgid, _)) = string_literal(after.trim_start())
        {
            out.insert(with_context(&context, &msgid));
        }
    }
    for call in ["tr(", "trf(", "tr_n("] {
        let mut rest = source;
        while let Some(at) = rest.find(call) {
            // A call of ours, not one ending the same way (`push_str(`).
            let ours = !rest[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_');
            rest = &rest[at + call.len()..];
            if !ours {
                continue;
            }
            let Some((msgid, after)) = string_literal(rest.trim_start()) else {
                continue;
            };
            out.insert(msgid);
            if call == "tr_n("
                && let Some(plural) = after.trim_start().strip_prefix(',')
                && let Some((msgid_plural, _)) = string_literal(plural.trim_start())
            {
                out.insert(msgid_plural);
            }
        }
    }
}

/// The files with extension `ext` in `dir` and its folders.
fn files(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files(&path, ext, out);
        } else if path.extension().is_some_and(|e| e == ext) {
            out.push(path);
        }
    }
}

/// The view models' sources, in `src/` and its folders (`src/captions/`).
/// msgid (and msgid_plural) → whether every msgstr of the entry is non-empty.
fn po_entries(po: &str) -> Vec<(String, bool)> {
    let mut entries = Vec::new();
    let mut ids: Vec<String> = Vec::new();
    let mut context: Option<String> = None;
    let mut translated = true;
    let flush =
        |ids: &mut Vec<String>, translated: &mut bool, entries: &mut Vec<(String, bool)>| {
            for id in ids.drain(..) {
                if !id.is_empty() {
                    entries.push((id, *translated));
                }
            }
            *translated = true;
        };
    for line in po.lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("msgctxt ") {
            flush(&mut ids, &mut translated, &mut entries);
            context = Some(string_literal(v).expect("msgctxt").0);
        } else if let Some(v) = line.strip_prefix("msgid ") {
            if context.is_none() {
                flush(&mut ids, &mut translated, &mut entries);
            }
            let msgid = string_literal(v).expect("msgid").0;
            ids.push(match context.take() {
                Some(c) => with_context(&c, &msgid),
                None => msgid,
            });
        } else if let Some(v) = line.strip_prefix("msgid_plural ") {
            ids.push(string_literal(v).expect("msgid_plural").0);
        } else if line.starts_with("msgstr") {
            let value = &line[line.find('"').expect("msgstr value")..];
            if string_literal(value).expect("msgstr").0.is_empty() {
                translated = false;
            }
        }
    }
    flush(&mut ids, &mut translated, &mut entries);
    entries
}

#[test]
fn every_string_has_a_polish_translation() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut slint = Vec::new();
    files(&root.join("ui"), "slint", &mut slint);
    let mut used = BTreeSet::new();
    for file in &slint {
        tr_strings(&std::fs::read_to_string(file).unwrap(), &mut used);
    }
    assert!(used.len() > 50, "found only {} @tr strings", used.len());
    let mut rust = Vec::new();
    files(&root.join("src"), "rs", &mut rust);
    for path in rust.iter().filter(|p| !p.ends_with("src/tr.rs")) {
        rust_tr_strings(&std::fs::read_to_string(path).unwrap(), &mut used);
    }

    let po = std::fs::read_to_string(root.join("lang/pl/LC_MESSAGES/clipra-ui.po")).unwrap();
    let entries = po_entries(&po);
    let untranslated: Vec<_> = entries
        .iter()
        .filter(|(_, t)| !t)
        .map(|(id, _)| id)
        .collect();
    assert!(
        untranslated.is_empty(),
        "empty Polish strings: {untranslated:?}"
    );
    let mut seen = BTreeSet::new();
    let duplicates: Vec<_> = entries
        .iter()
        .filter(|(id, _)| !seen.insert(id.clone()))
        .map(|(id, _)| id)
        .collect();
    assert!(
        duplicates.is_empty(),
        "entries twice in the Polish .po: {duplicates:?}"
    );
    let known: BTreeSet<String> = entries.into_iter().map(|(id, _)| id).collect();
    let missing: Vec<_> = used.difference(&known).collect();
    assert!(
        missing.is_empty(),
        "add these to the Polish .po: {missing:?}"
    );
    let stale: Vec<_> = known.difference(&used).collect();
    assert!(
        stale.is_empty(),
        "no longer used, remove from the Polish .po: {stale:?}"
    );
}

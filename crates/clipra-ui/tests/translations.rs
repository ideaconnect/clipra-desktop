//! Every user-visible string goes through `@tr()` with English and Polish (CLAUDE.md): each
//! `@tr` string in `ui/`, each `@tr` string of the Slint std-widgets it imports, and each `tr`,
//! `trf`, `tr_n` and `trc` string of the view models in `src/` and its folders, has a Polish
//! translation in `lang/pl/LC_MESSAGES/clipra-ui.po`, and the file has no stale or duplicate
//! entries. A Polish entry also may not be `#, fuzzy`, must have exactly as many plural forms as
//! the catalogue's header declares, and must carry the same placeholders (`{}`, `{n}`, `{name}`)
//! as its msgid; a plural's forms are compared with its `msgid_plural`, and its form 0 (Polish
//! uses it for 1 only) may drop a single `{n}`. No word reaches the screen from `ui/` without
//! `@tr`. Numbers that code reads back
//! (path commands, the values screen readers read) are unlocalized, because Slint writes
//! fractions with the interface language's separator.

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

/// The `@tr` strings of the Slint std-widgets `ui/` may import, from Slint's own
/// `internal/compiler/widgets` sources (Slint 1.19.1, as Cargo.lock pins it). The build bundles
/// `lang/` with no default context, so Slint looks these up in our `.po` too: `AboutSlint` writes
/// its version line with `@tr("Version {}", "1.19.1")`. Importing a widget that isn't listed fails
/// the test, so its strings get looked up first.
const STD_WIDGET_STRINGS: &[(&str, &[&str])] = &[
    ("AboutSlint", &["Version {}"]),
    ("ListView", &[]),
    ("ScrollView", &[]),
];

/// The names `source` imports from `std-widgets.slint`.
fn std_widget_imports(source: &str, out: &mut BTreeSet<String>) {
    for line in source.lines() {
        let line = line.trim();
        if let Some(names) = line.strip_prefix("import {")
            && let Some((names, from)) = names.split_once('}')
            && from.trim() == "from \"std-widgets.slint\";"
        {
            out.extend(names.split(',').map(|n| n.trim().to_string()));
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

/// One `.po` entry, read whole: `msgid` (and, for a string with a context, `id` is `msgid`
/// keyed by `msgctxt` as `with_context` does; `msgid` itself stays the raw text), `msgid_plural`
/// if the entry is a plural, every seen `msgstr`/`msgstr[i]` form kept by its index (continuation
/// lines joined into one string), and whether `#, fuzzy` was set on it.
struct Entry {
    id: String,
    msgid: String,
    plural: Option<String>,
    fuzzy: bool,
    forms: Vec<(usize, String)>,
}

/// Appends `value` to the form `i` of `forms` (creating it if this is its first line).
fn push_form(forms: &mut Vec<(usize, String)>, i: usize, value: &str) {
    match forms.iter_mut().find(|(index, _)| *index == i) {
        Some((_, s)) => s.push_str(value),
        None => forms.push((i, value.to_string())),
    }
}

/// Every entry of `po`, and the catalogue's `nplurals` (from the header's `Plural-Forms`,
/// defaulting to 3 without one). The header entry (`msgid ""`) is read for `nplurals` only and
/// is not among the returned entries; a *wrapped* msgid (`msgid ""` followed by continuation
/// lines that make it non-empty) is a normal entry. A `#` line (not `#~`), a `msgctxt` or a
/// `msgid` that comes right after a `msgstr` starts the next entry, as gettext does not require
/// a blank line between entries; `#~` (obsolete) lines are ignored outright.
fn po_entries(po: &str) -> (usize, Vec<Entry>) {
    #[derive(PartialEq, Clone, Copy)]
    enum Field {
        None,
        Context,
        Id,
        Plural,
        Str(usize),
    }

    /// The entry under construction: the state `flush` reads and clears.
    struct Pending {
        context: Option<String>,
        msgid: String,
        plural: Option<String>,
        fuzzy: bool,
        forms: Vec<(usize, String)>,
        started: bool,
    }

    fn flush(pending: &mut Pending, nplurals: &mut usize, entries: &mut Vec<Entry>) {
        // Nothing accumulated yet (including right after an earlier flush this same line, e.g.
        // a comment flushing before `msgid` also checks whether to flush): leave any pending
        // flag (`#, fuzzy` read ahead of the entry it belongs to) alone instead of clearing it.
        if !pending.started {
            return;
        }
        if pending.msgid.is_empty() {
            if let Some((_, header)) = pending.forms.iter().find(|(i, _)| *i == 0) {
                for line in header.lines() {
                    if let Some(rest) = line.strip_prefix("Plural-Forms: nplurals=")
                        && let Some(n) = rest
                            .split(|c: char| !c.is_ascii_digit())
                            .next()
                            .and_then(|n| n.parse().ok())
                    {
                        *nplurals = n;
                    }
                }
            }
        } else {
            let id = match pending.context.take() {
                Some(c) => with_context(&c, &pending.msgid),
                None => pending.msgid.clone(),
            };
            entries.push(Entry {
                id,
                msgid: pending.msgid.clone(),
                plural: pending.plural.clone(),
                fuzzy: pending.fuzzy,
                forms: pending.forms.clone(),
            });
        }
        pending.context = None;
        pending.msgid.clear();
        pending.plural = None;
        pending.fuzzy = false;
        pending.forms.clear();
        pending.started = false;
    }

    let mut entries = Vec::new();
    let mut nplurals = 3;
    let mut pending = Pending {
        context: None,
        msgid: String::new(),
        plural: None,
        fuzzy: false,
        forms: Vec::new(),
        started: false,
    };
    let mut field = Field::None;

    for raw in po.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with("#~") {
            continue;
        }
        if line.starts_with('#') {
            if matches!(field, Field::Str(_)) {
                flush(&mut pending, &mut nplurals, &mut entries);
                field = Field::None;
            }
            if let Some(flags) = line.strip_prefix("#,")
                && flags.split(',').any(|f| f.trim() == "fuzzy")
            {
                pending.fuzzy = true;
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("msgctxt ") {
            flush(&mut pending, &mut nplurals, &mut entries);
            pending.started = true;
            pending.context = Some(string_literal(rest).expect("msgctxt").0);
            field = Field::Context;
            continue;
        }
        if let Some(rest) = line.strip_prefix("msgid_plural ") {
            pending
                .plural
                .get_or_insert_with(String::new)
                .push_str(&string_literal(rest).expect("msgid_plural").0);
            field = Field::Plural;
            continue;
        }
        if let Some(rest) = line.strip_prefix("msgid ") {
            if field != Field::Context {
                flush(&mut pending, &mut nplurals, &mut entries);
            }
            pending.started = true;
            pending
                .msgid
                .push_str(&string_literal(rest).expect("msgid").0);
            field = Field::Id;
            continue;
        }
        if let Some(rest) = line.strip_prefix("msgstr[") {
            let (n, rest) = rest.split_once("] ").unwrap_or(("0", rest));
            let i: usize = n.parse().unwrap_or(0);
            push_form(
                &mut pending.forms,
                i,
                &string_literal(rest).expect("msgstr[i]").0,
            );
            field = Field::Str(i);
            continue;
        }
        if let Some(rest) = line.strip_prefix("msgstr ") {
            push_form(
                &mut pending.forms,
                0,
                &string_literal(rest).expect("msgstr").0,
            );
            field = Field::Str(0);
            continue;
        }
        if line.starts_with('"') {
            let value = string_literal(line).expect("continuation").0;
            match field {
                Field::Context => pending
                    .context
                    .get_or_insert_with(String::new)
                    .push_str(&value),
                Field::Id => pending.msgid.push_str(&value),
                Field::Plural => pending
                    .plural
                    .get_or_insert_with(String::new)
                    .push_str(&value),
                Field::Str(i) => push_form(&mut pending.forms, i, &value),
                Field::None => {}
            }
        }
    }
    flush(&mut pending, &mut nplurals, &mut entries);
    (nplurals, entries)
}

/// The placeholders of `s`, in order: each `{`, then letters, digits or `_` (or nothing), then
/// `}`, kept as its inner text (`""` for `{}`, `"n"` for `{n}`).
fn placeholders(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = s.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if c != '{' {
            continue;
        }
        let start = i + 1;
        let mut end = start;
        while let Some(&(j, ch)) = chars.peek() {
            if ch.is_alphanumeric() || ch == '_' {
                chars.next();
                end = j + ch.len_utf8();
            } else {
                break;
            }
        }
        if let Some(&(_, '}')) = chars.peek() {
            out.push(s[start..end].to_string());
            chars.next();
        }
    }
    out
}

/// `None` when `text`'s placeholders are the same sorted list as `expected`'s; otherwise, a
/// description of the mismatch. When `allow_missing_n` is set, `text` may also match `expected`
/// with exactly one `"n"` removed and nothing else different (a plural's form 0, which Polish
/// uses for 1 only).
fn placeholder_problem(expected: &str, text: &str, allow_missing_n: bool) -> Option<String> {
    let mut want = placeholders(expected);
    want.sort();
    let mut got = placeholders(text);
    got.sort();
    if got == want {
        return None;
    }
    if allow_missing_n && let Some(pos) = want.iter().position(|p| p == "n") {
        let mut without_n = want.clone();
        without_n.remove(pos);
        if got == without_n {
            return None;
        }
    }
    Some(format!("placeholders {got:?}, expected {want:?}"))
}

/// One line per problem in `entries`' Polish translations, against `nplurals` plural forms: a
/// `#, fuzzy` entry, a missing or empty msgstr, a plural entry whose forms are not exactly
/// `0..nplurals`, and placeholders that differ from the msgid (or, for a plural, from
/// `msgid_plural`; form 0 may lack a single `{n}`).
fn translation_problems(entries: &[Entry], nplurals: usize) -> Vec<String> {
    let mut problems = Vec::new();
    for entry in entries {
        if entry.fuzzy {
            problems.push(format!("fuzzy, not used: {:?}", entry.id));
            continue;
        }
        match &entry.plural {
            None => match entry.forms.iter().find(|(i, _)| *i == 0) {
                None => problems.push(format!("no Polish translation: {:?}", entry.id)),
                Some((_, text)) if text.is_empty() => {
                    problems.push(format!("empty Polish string: {:?}", entry.id));
                }
                Some((_, text)) => {
                    if let Some(p) = placeholder_problem(&entry.msgid, text, false) {
                        problems.push(format!("{:?}: {p}", entry.id));
                    }
                }
            },
            Some(plural_id) => {
                let mut forms: Vec<usize> = entry.forms.iter().map(|(i, _)| *i).collect();
                forms.sort_unstable();
                let expected: Vec<usize> = (0..nplurals).collect();
                if forms != expected {
                    problems.push(format!(
                        "{:?}: {} form(s) {forms:?}, expected {nplurals}",
                        entry.id,
                        forms.len()
                    ));
                    continue;
                }
                for (i, text) in &entry.forms {
                    if text.is_empty() {
                        problems.push(format!("empty Polish string: {:?} form {i}", entry.id));
                        continue;
                    }
                    if let Some(p) = placeholder_problem(plural_id, text, *i == 0) {
                        problems.push(format!("{:?} form {i}: {p}", entry.id));
                    }
                }
            }
        }
    }
    problems
}

#[test]
fn every_string_has_a_polish_translation() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut slint = Vec::new();
    files(&root.join("ui"), "slint", &mut slint);
    let mut used = BTreeSet::new();
    let mut widgets = BTreeSet::new();
    for file in &slint {
        let source = std::fs::read_to_string(file).unwrap();
        tr_strings(&source, &mut used);
        std_widget_imports(&source, &mut widgets);
    }
    assert!(used.len() > 50, "found only {} @tr strings", used.len());
    assert!(widgets.contains("AboutSlint"), "found {widgets:?}");
    for widget in &widgets {
        let Some((_, strings)) = STD_WIDGET_STRINGS.iter().find(|(w, _)| w == widget) else {
            panic!("list the @tr strings of the std-widget {widget} in STD_WIDGET_STRINGS");
        };
        used.extend(strings.iter().map(|s| s.to_string()));
    }
    let mut rust = Vec::new();
    files(&root.join("src"), "rs", &mut rust);
    for path in rust.iter().filter(|p| !p.ends_with("src/tr.rs")) {
        rust_tr_strings(&std::fs::read_to_string(path).unwrap(), &mut used);
    }

    let po = std::fs::read_to_string(root.join("lang/pl/LC_MESSAGES/clipra-ui.po")).unwrap();
    let (nplurals, entries) = po_entries(&po);
    let problems = translation_problems(&entries, nplurals);
    assert!(problems.is_empty(), "{problems:#?}");

    let mut ids = Vec::new();
    for entry in &entries {
        ids.push(entry.id.clone());
        if let Some(plural_id) = &entry.plural {
            ids.push(plural_id.clone());
        }
    }
    let mut seen = BTreeSet::new();
    let duplicates: Vec<_> = ids
        .iter()
        .filter(|id| !seen.insert((*id).clone()))
        .collect();
    assert!(
        duplicates.is_empty(),
        "entries twice in the Polish .po: {duplicates:?}"
    );
    let known: BTreeSet<String> = ids.into_iter().collect();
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

/// A `.po` snippet: the header declaring `nplurals` forms, then `body`.
fn snippet(nplurals: usize, body: &str) -> String {
    format!(
        "msgid \"\"\nmsgstr \"\"\n\"Plural-Forms: nplurals={nplurals}; plural=(n != 1);\\n\"\n\n{body}"
    )
}

/// T1: placeholders must be the same sorted list as the msgid's, not merely the same set.
#[test]
fn placeholders_must_match_the_msgid() {
    let (n, entries) = po_entries(&snippet(
        3,
        "msgid \"Frame {} of {}\"\nmsgstr \"Klatka {} z {}\"\n",
    ));
    assert_eq!(translation_problems(&entries, n), Vec::<String>::new());

    let (n, entries) = po_entries(&snippet(
        3,
        "msgid \"Frame {} of {}\"\nmsgstr \"Klatka {}\"\n",
    ));
    assert_eq!(translation_problems(&entries, n).len(), 1);

    let (n, entries) = po_entries(&snippet(3, "msgid \"{seconds} s\"\nmsgstr \"{} s\"\n"));
    assert_eq!(translation_problems(&entries, n).len(), 1);
}

/// T2: a plural entry needs exactly `nplurals` forms.
#[test]
fn a_plural_entry_needs_every_form() {
    let (n, entries) = po_entries(&snippet(
        3,
        "msgid \"Imported {n} caption\"\nmsgid_plural \"Imported {n} captions\"\n\
         msgstr[0] \"Zaimportowano {n} napis\"\nmsgstr[1] \"Zaimportowano {n} napisy\"\n\
         msgstr[2] \"Zaimportowano {n} napisów\"\n",
    ));
    assert_eq!(translation_problems(&entries, n), Vec::<String>::new());

    let (n, entries) = po_entries(&snippet(
        3,
        "msgid \"Imported {n} caption\"\nmsgid_plural \"Imported {n} captions\"\n\
         msgstr[0] \"Zaimportowano {n} napis\"\nmsgstr[1] \"Zaimportowano {n} napisy\"\n",
    ));
    assert_eq!(translation_problems(&entries, n).len(), 1);
}

/// T3: a plural's form 0 may lack `{n}` (Polish uses it for 1 only), but no other form may, and
/// the exception does not widen to the singular msgid.
#[test]
fn form_zero_may_drop_the_count() {
    let (n, entries) = po_entries(&snippet(
        3,
        "msgid \"Replaces the caption, edits included.\"\n\
         msgid_plural \"Replaces the {n} captions, edits included.\"\n\
         msgstr[0] \"Zastąpi napis, razem z poprawkami.\"\n\
         msgstr[1] \"Zastąpi {n} napisy, razem z poprawkami.\"\n\
         msgstr[2] \"Zastąpi {n} napisów, razem z poprawkami.\"\n",
    ));
    assert_eq!(translation_problems(&entries, n), Vec::<String>::new());

    let (n, entries) = po_entries(&snippet(
        3,
        "msgid \"Replaces the caption, edits included.\"\n\
         msgid_plural \"Replaces the {n} captions, edits included.\"\n\
         msgstr[0] \"Zastąpi napis, razem z poprawkami.\"\n\
         msgstr[1] \"Zastąpi {n} napisy, razem z poprawkami.\"\n\
         msgstr[2] \"Zastąpi napisów, razem z poprawkami.\"\n",
    ));
    assert_eq!(translation_problems(&entries, n).len(), 1);

    let (n, entries) = po_entries(&snippet(
        3,
        "msgid \"Imported {n} caption\"\nmsgid_plural \"Imported {n} captions\"\n\
         msgstr[0] \"Zaimportowano napis\"\nmsgstr[1] \"Zaimportowano {n} napisy\"\n\
         msgstr[2] \"Zaimportowano {n} napisów\"\n",
    ));
    assert_eq!(translation_problems(&entries, n), Vec::<String>::new());

    // Only `{n}` may go: a form 0 that drops `{}` and keeps `{n}` lacks a placeholder as well.
    let (n, entries) = po_entries(&snippet(
        3,
        "msgid \"{n} cut · {} s shorter\"\nmsgid_plural \"{n} cuts · {} s shorter\"\n\
         msgstr[0] \"{n} cięcie · krócej\"\nmsgstr[1] \"{n} cięcia · krócej o {} s\"\n\
         msgstr[2] \"{n} cięć · krócej o {} s\"\n",
    ));
    assert_eq!(translation_problems(&entries, n).len(), 1);

    let (n, entries) = po_entries(&snippet(
        3,
        "msgid \"{n} cut · {} s shorter\"\nmsgid_plural \"{n} cuts · {} s shorter\"\n\
         msgstr[0] \"Jedno cięcie · krócej o {} s\"\nmsgstr[1] \"{n} cięcia · krócej o {} s\"\n\
         msgstr[2] \"{n} cięć · krócej o {} s\"\n",
    ));
    assert_eq!(translation_problems(&entries, n), Vec::<String>::new());
}

/// T7: an empty or missing msgstr is reported as such, for a singular entry and for each form
/// of a plural one.
#[test]
fn an_empty_or_missing_msgstr_is_not_a_translation() {
    let (n, entries) = po_entries(&snippet(3, "msgid \"Redo\"\nmsgstr \"\"\n"));
    let problems = translation_problems(&entries, n);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].contains("empty Polish string"), "{problems:?}");

    let (n, entries) = po_entries(&snippet(
        3,
        "msgid \"Undo\"\nmsgid \"Redo\"\nmsgstr \"Ponów\"\n",
    ));
    let problems = translation_problems(&entries, n);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(
        problems[0].contains("no Polish translation"),
        "{problems:?}"
    );

    // The text, not only the count: read as a translation, the empty form would be one
    // placeholder problem (it lacks `{n}`).
    let (n, entries) = po_entries(&snippet(
        3,
        "msgid \"Imported {n} caption\"\nmsgid_plural \"Imported {n} captions\"\n\
         msgstr[0] \"Zaimportowano {n} napis\"\nmsgstr[1] \"\"\n\
         msgstr[2] \"Zaimportowano {n} napisów\"\n",
    ));
    let problems = translation_problems(&entries, n);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(
        problems[0].contains("empty Polish string") && problems[0].contains("form 1"),
        "{problems:?}"
    );
}

/// T4: `nplurals` comes from the header, not a constant 3.
#[test]
fn nplurals_comes_from_the_header() {
    let (n, entries) = po_entries(&snippet(
        2,
        "msgid \"{n} day\"\nmsgid_plural \"{n} days\"\n\
         msgstr[0] \"{n} dzień\"\nmsgstr[1] \"{n} dni\"\n",
    ));
    assert_eq!(n, 2);
    assert_eq!(translation_problems(&entries, n), Vec::<String>::new());

    let (n, entries) = po_entries(&snippet(
        2,
        "msgid \"{n} day\"\nmsgid_plural \"{n} days\"\n\
         msgstr[0] \"{n} dzień\"\nmsgstr[1] \"{n} dni\"\nmsgstr[2] \"{n} dni\"\n",
    ));
    assert_eq!(translation_problems(&entries, n).len(), 1);
}

/// T5: a `#, fuzzy` entry is not a translation.
#[test]
fn a_fuzzy_entry_is_not_used() {
    let (n, entries) = po_entries(&snippet(3, "#, fuzzy\nmsgid \"Undo\"\nmsgstr \"Cofnij\"\n"));
    assert_eq!(translation_problems(&entries, n).len(), 1);

    let (n, entries) = po_entries(&snippet(3, "msgid \"Undo\"\nmsgstr \"Cofnij\"\n"));
    assert_eq!(translation_problems(&entries, n), Vec::<String>::new());
}

/// T6: a wrapped msgid (and msgstr) is read whole, like `tr.rs`'s own `parse_po`.
#[test]
fn a_wrapped_msgid_is_read_whole() {
    let (n, entries) = po_entries(&snippet(
        3,
        "msgid \"\"\n\"Re\"\n\"do\"\nmsgstr \"\"\n\"Pon\"\n\"ów\"\n",
    ));
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].id, "Redo");
    assert_eq!(entries[0].forms, vec![(0, "Ponów".to_string())]);
    assert_eq!(translation_problems(&entries, n), Vec::<String>::new());
}

/// The operands of the top-level `+` in `expr`, outside strings and parentheses.
fn concatenated(expr: &str) -> Vec<&str> {
    let (mut parts, mut depth, mut quoted, mut start) = (Vec::new(), 0, false, 0);
    let mut chars = expr.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '\\' if quoted => {
                chars.next();
            }
            '"' => quoted = !quoted,
            '(' if !quoted => depth += 1,
            ')' if !quoted => depth -= 1,
            '+' if !quoted && depth == 0 => {
                parts.push(expr[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(expr[start..].trim());
    parts
}

/// A path built from numbers in Polish reads "L 8,5 28", which the parser rejects (the
/// adjustment layer's stripes vanished), and a slider's value "0,45" isn't a number to a screen
/// reader: numbers in built path commands and in accessible values are unlocalized.
#[test]
fn numbers_read_back_are_unlocalized() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut slint = Vec::new();
    files(&root.join("ui"), "slint", &mut slint);
    let mut localized = Vec::new();
    let unlocalized = |part: &str| {
        part.starts_with('"')
            || part.ends_with(".to-string-unlocalized()")
            || part.parse::<f64>().is_ok()
    };
    for file in &slint {
        let source = std::fs::read_to_string(file).unwrap();
        // (The value's minimum, maximum and step are floats, which Slint converts itself.)
        for property in ["commands:", "accessible-value:"] {
            for (at, _) in source.match_indices(property) {
                let expr = &source[at + property.len()..];
                let expr = expr[..expr.find(';').unwrap_or(expr.len())].trim();
                let parts = concatenated(expr);
                // A lone property or a string: the value as it is.
                let numeric = expr.contains(['*', '/', '(']) || parts.len() > 1;
                if !numeric {
                    continue;
                }
                for part in parts.into_iter().filter(|p| !unlocalized(p)) {
                    // round() of a whole percentage has no separator to write.
                    if property != "commands:" && part.starts_with("round(") && !part.contains('/')
                    {
                        continue;
                    }
                    localized.push(format!("{} {property} {part}", file.display()));
                }
            }
        }
    }
    assert!(
        localized.is_empty(),
        "write these numbers with .to-string-unlocalized(): {localized:?}"
    );
}

/// The Slint string literal at the start of `s` (`s[0] == '"'`): its text outside the `\{…}`
/// interpolations, the literals inside those (into `nested`, as `expression` collects them), and
/// the rest of `s` after it.
fn slint_string<'a>(s: &'a str, nested: &mut Vec<String>) -> Option<(String, &'a str)> {
    let mut text = String::new();
    let mut rest = s.strip_prefix('"')?;
    loop {
        let c = rest.chars().next()?;
        if let Some(inner) = rest.strip_prefix("\\{") {
            rest = expression(inner, false, nested)?.strip_prefix('}')?;
        } else if let Some(escaped) = rest.strip_prefix('\\') {
            let e = escaped.chars().next()?;
            text.push(if e == 'n' { '\n' } else { e });
            rest = &escaped[e.len_utf8()..];
        } else if c == '"' {
            return Some((text, &rest[1..]));
        } else {
            text.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
}

/// Reads the Slint expression at the start of `s` and returns the rest after it: from its
/// closing bracket that has no opening one, or, for a property's value (`binding`), from the `;`
/// or `,` that ends it (a `{ … }` block value ends with its own `}`). The string literals it
/// shows go into `out`; those in `@tr(…)` are translated and `@image-url(…)` names a file.
fn expression<'a>(s: &'a str, binding: bool, out: &mut Vec<String>) -> Option<&'a str> {
    let block = binding && s.trim_start().starts_with('{');
    let mut depth = 0;
    let mut rest = s;
    loop {
        let Some(c) = rest.chars().next() else {
            return binding.then_some(rest);
        };
        if c == '"' {
            let (text, after) = slint_string(rest, out)?;
            out.push(text);
            rest = after;
            continue;
        }
        if let Some(args) = ["@tr(", "@image-url("]
            .iter()
            .find_map(|call| rest.strip_prefix(call))
        {
            rest = expression(args, false, &mut Vec::new())?.strip_prefix(')')?;
            continue;
        }
        if rest.starts_with("//") {
            rest = &rest[rest.find('\n').unwrap_or(rest.len())..];
            continue;
        }
        if let Some(comment) = rest.strip_prefix("/*") {
            rest = &comment[comment.find("*/")? + 2..];
            continue;
        }
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' if depth == 0 => return Some(rest),
            ')' | ']' | '}' => {
                depth -= 1;
                if block && depth == 0 {
                    return Some(&rest[1..]);
                }
            }
            ';' | ',' if binding && depth == 0 => return Some(rest),
            _ => {}
        }
        rest = &rest[c.len_utf8()..];
    }
}

/// `source` with its comments and strings blanked to spaces, byte for byte, so a property name
/// found in it is code and its offset is the same in `source`.
fn code_only(source: &str) -> String {
    let mut code = source.as_bytes().to_vec();
    let mut i = 0;
    while i < source.len() {
        let rest = &source[i..];
        let end = if rest.starts_with('"') {
            let (_, after) = slint_string(rest, &mut Vec::new()).expect("a closed string");
            source.len() - after.len()
        } else if rest.starts_with("//") {
            i + rest.find('\n').unwrap_or(rest.len())
        } else if rest.starts_with("/*") {
            i + rest.find("*/").expect("a closed comment") + 2
        } else {
            i += rest.chars().next().unwrap().len_utf8();
            continue;
        };
        code[i..end].fill(b' ');
        i = end;
    }
    String::from_utf8(code).unwrap()
}

/// The properties whose strings are shown or read to a screen reader.
const SHOWN: &[&str] = &[
    "text",
    "title",
    "label",
    "detail",
    "unit",
    "body",
    "note",
    "subtitle",
    "message",
    "placeholder",
    "confirm-text",
    "dismiss-text",
    "accessible-label",
    "accessible-description",
    "accessible-placeholder-text",
];

/// Strings that read the same in every language: the brand and the developer spike's window
/// (`clipra --timeline-spike`), the company, the support email and the releases page, the
/// languages' own names, the noise reduction models' names, the text style sample and a unit
/// symbol.
const SAME_IN_EVERY_LANGUAGE: &[&str] = &[
    "Clipra",
    "- Clipra",
    "Clipra timeline",
    "IDCT Bartosz Pachołek",
    "clipra@idct.tech",
    "github.com/ideaconnect/clipra-desktop/releases",
    "English",
    "Polski",
    "DeepFilterNet 3",
    "RNNoise",
    "Aa",
    "px",
];

/// Words that reach the screen from `ui/` go through `@tr`: a string with two letters or more,
/// set on a shown property without `@tr`, stays English in Polish (the Custom bitrate's "Mbps"
/// did).
#[test]
fn shown_words_go_through_tr() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut slint = Vec::new();
    files(&root.join("ui"), "slint", &mut slint);
    let mut untranslated = Vec::new();
    let mut allowed = BTreeSet::new();
    let mut checked = 0;
    for file in &slint {
        let source = std::fs::read_to_string(file).unwrap();
        let code = code_only(&source);
        for property in SHOWN {
            for (at, _) in code.match_indices(property) {
                // The property itself, not one ending or starting the same way
                // (`accessible-label`, `labels`), nor an element named so (`label := Text`).
                let before = code[..at].chars().next_back();
                if before.is_some_and(|c| c.is_alphanumeric() || "-_.".contains(c)) {
                    continue;
                }
                let after = code[at + property.len()..].trim_start();
                let Some(value) = after.strip_prefix(':') else {
                    continue;
                };
                if value.starts_with('=') {
                    continue;
                }
                let value = &source[source.len() - value.len()..];
                let mut literals = Vec::new();
                expression(value, true, &mut literals).expect("a whole expression");
                checked += 1;
                for literal in literals {
                    let text = literal.trim();
                    if text.chars().filter(|c| c.is_alphabetic()).count() < 2 {
                        continue;
                    }
                    if SAME_IN_EVERY_LANGUAGE.contains(&text) {
                        allowed.insert(text.to_string());
                    } else {
                        let file = file.strip_prefix(&root).unwrap_or(file);
                        untranslated.push(format!("{} {property}: {literal:?}", file.display()));
                    }
                }
            }
        }
    }
    assert!(checked > 500, "read only {checked} shown properties");
    assert!(
        untranslated.is_empty(),
        "put these through @tr and translate them, or add a name that reads the same in Polish to \
         SAME_IN_EVERY_LANGUAGE: {untranslated:?}"
    );
    let unused: Vec<_> = SAME_IN_EVERY_LANGUAGE
        .iter()
        .filter(|s| !allowed.contains(**s))
        .collect();
    assert!(
        unused.is_empty(),
        "no longer shown, remove from SAME_IN_EVERY_LANGUAGE: {unused:?}"
    );
}

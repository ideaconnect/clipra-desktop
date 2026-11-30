//! Words the view models put on screen (labels, messages). They are translated from the same
//! `.po` files as the Slint strings (`@tr`), so one English string has one translation
//! everywhere, and the language is chosen once for both (spec section 23).
//!
//! Placeholders work as in Slint: `{}` takes the arguments in order and `{n}` is the count of a
//! plural.

use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

use clipra_engine::settings::Language;

/// The bundled catalogs: locale and `.po` text.
const CATALOGS: [(&str, &str); 1] = [("pl", include_str!("../lang/pl/LC_MESSAGES/clipra-ui.po"))];

/// 0: English (the source); 1 + i: `CATALOGS[i]`.
static CURRENT: AtomicU8 = AtomicU8::new(0);

/// Chooses the language of the interface. Call after the first window is created, so the Slint
/// strings follow.
pub fn select(language: Language) {
    let locale = match language {
        Language::English => "en".to_string(),
        Language::Polish => "pl".to_string(),
        Language::System => sys_locale::get_locale().unwrap_or_default(),
    };
    let base = locale
        .split(['-', '_', '.', '@'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let index = CATALOGS
        .iter()
        .position(|(l, _)| *l == base)
        .map_or(0, |i| i + 1);
    CURRENT.store(index as u8, Ordering::Relaxed);
    let slint_locale = if index == 0 {
        ""
    } else {
        CATALOGS[index - 1].0
    };
    if let Err(e) = slint::select_bundled_translation(slint_locale) {
        log::warn!("can't select the {slint_locale:?} translation: {e}");
    }
}

/// The locale in use ("en", "pl").
pub fn locale() -> &'static str {
    match CURRENT.load(Ordering::Relaxed) {
        0 => "en",
        i => CATALOGS[i as usize - 1].0,
    }
}

/// `msgid` in the interface language.
pub fn tr(msgid: &str) -> String {
    catalog()
        .and_then(|c| c.get(msgid))
        .and_then(|forms| forms.first())
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| msgid.to_string())
}

/// `msgid` translated, with `{}` replaced by `args` in order.
pub fn trf(msgid: &str, args: &[&dyn std::fmt::Display]) -> String {
    fill(&tr(msgid), args)
}

/// The plural form for `n`, with `{n}` replaced by `n`.
pub fn tr_n(singular: &str, plural: &str, n: i64) -> String {
    let text = match catalog().and_then(|c| c.get(singular)) {
        Some(forms) => {
            let form = plural_form(locale(), n);
            forms.get(form).filter(|s| !s.is_empty()).cloned()
        }
        None => None,
    };
    let text = text.unwrap_or_else(|| (if n == 1 { singular } else { plural }).to_string());
    text.replace("{n}", &n.to_string())
}

/// Replaces `{}` in `template` with `args`, in order.
pub fn fill(template: &str, args: &[&dyn std::fmt::Display]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut args = args.iter();
    let mut rest = template;
    while let Some(at) = rest.find("{}") {
        out.push_str(&rest[..at]);
        if let Some(arg) = args.next() {
            out.push_str(&arg.to_string());
        }
        rest = &rest[at + 2..];
    }
    out.push_str(rest);
    out
}

/// Replaces `{name}` in `template` with the named values, so translations can reorder them.
pub fn fill_named(template: &str, values: &[(&str, String)]) -> String {
    values
        .iter()
        .fold(template.to_string(), |text, (name, value)| {
            text.replace(&format!("{{{name}}}"), value)
        })
}

/// The `.po` plural form of `n` (the catalogs' `Plural-Forms`).
fn plural_form(locale: &str, n: i64) -> usize {
    match locale {
        "pl" => {
            if n == 1 {
                0
            } else if (2..=4).contains(&(n % 10)) && !(12..=14).contains(&(n % 100)) {
                1
            } else {
                2
            }
        }
        _ => usize::from(n != 1),
    }
}

type Catalog = HashMap<String, Vec<String>>;

fn catalog() -> Option<&'static Catalog> {
    static PARSED: OnceLock<Vec<Catalog>> = OnceLock::new();
    let index = CURRENT.load(Ordering::Relaxed) as usize;
    if index == 0 {
        return None;
    }
    PARSED
        .get_or_init(|| CATALOGS.iter().map(|(_, po)| parse_po(po)).collect())
        .get(index - 1)
}

/// The translations of a `.po` file: msgid to its forms (one, or one per plural form).
fn parse_po(text: &str) -> Catalog {
    #[derive(PartialEq)]
    enum Field {
        None,
        Id,
        Plural,
        Str(usize),
    }
    let mut catalog = Catalog::new();
    let (mut id, mut forms) = (String::new(), Vec::<String>::new());
    let mut field = Field::None;
    let mut flush = |id: &mut String, forms: &mut Vec<String>| {
        if !id.is_empty() {
            catalog.insert(std::mem::take(id), std::mem::take(forms));
        }
        id.clear();
        forms.clear();
    };
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (target, quoted) = if let Some(rest) = line.strip_prefix("msgid_plural ") {
            (Field::Plural, rest)
        } else if let Some(rest) = line.strip_prefix("msgid ") {
            flush(&mut id, &mut forms);
            (Field::Id, rest)
        } else if let Some(rest) = line.strip_prefix("msgstr[") {
            let (n, rest) = rest.split_once("] ").unwrap_or(("0", rest));
            (Field::Str(n.parse().unwrap_or(0)), rest)
        } else if let Some(rest) = line.strip_prefix("msgstr ") {
            (Field::Str(0), rest)
        } else if line.starts_with('"') {
            (Field::None, line)
        } else {
            continue;
        };
        if target != Field::None {
            field = target;
        }
        let value = unquote(quoted);
        match field {
            Field::Id => id.push_str(&value),
            Field::Str(n) => {
                if forms.len() <= n {
                    forms.resize(n + 1, String::new());
                }
                forms[n].push_str(&value);
            }
            Field::Plural | Field::None => {}
        }
    }
    flush(&mut id, &mut forms);
    catalog
}

fn unquote(s: &str) -> String {
    let s = s.trim();
    let s = s.strip_prefix('"').unwrap_or(s);
    let s = s.strip_suffix('"').unwrap_or(s);
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(other) => out.push(other),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polish_plurals() {
        assert_eq!(plural_form("pl", 1), 0);
        assert_eq!(plural_form("pl", 3), 1);
        assert_eq!(plural_form("pl", 5), 2);
        assert_eq!(plural_form("pl", 12), 2);
        assert_eq!(plural_form("pl", 22), 1);
        assert_eq!(plural_form("en", 1), 0);
        assert_eq!(plural_form("en", 2), 1);
    }

    #[test]
    fn po_files_parse() {
        let po = "msgid \"\"\nmsgstr \"header\"\n\nmsgid \"Edited {n} day ago\"\n\
                  msgid_plural \"Edited {n} days ago\"\nmsgstr[0] \"a\"\nmsgstr[1] \"b\"\n\
                  msgstr[2] \"c\"\n\nmsgid \"Say \\\"hi\\\"\"\nmsgstr \"\"\n\"Po\"\n\"wiedz\"\n";
        let c = parse_po(po);
        assert_eq!(c["Edited {n} day ago"], ["a", "b", "c"]);
        assert_eq!(c["Say \"hi\""], ["Powiedz"]);
        assert!(!c.contains_key(""));
    }

    #[test]
    fn placeholders() {
        assert_eq!(fill("{} · {}", &[&"16:9", &"4K"]), "16:9 · 4K");
        assert_eq!(fill("no args {}", &[]), "no args ");
    }
}

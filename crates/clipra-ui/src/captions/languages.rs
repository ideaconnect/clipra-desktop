//! Language names for the captions screens (mobile `languageName`, `CaptionLanguages.name`).
//! Mobile asks the platform's locale data, which the desktop does not have: the languages
//! Auto captions offers by name are translated here, and other codes show as they are.

use crate::tr::tr;

/// Ask Whisper to detect the language.
pub(crate) const AUTO: &str = clipra_ml::whisper::AUTO;

/// Whisper's languages offered by name, Auto-detect first; others are found by Auto-detect
/// (mobile `LANGUAGES`).
pub(crate) const LANGUAGES: [&str; 26] = [
    AUTO, "en", "pl", "de", "es", "fr", "it", "pt", "nl", "uk", "cs", "sk", "sv", "da", "no", "fi",
    "hu", "ro", "el", "tr", "ru", "ar", "hi", "ja", "ko", "zh",
];

/// "English", "Polish": the name of `code` (ISO 639-1) in the interface language, capitalized
/// as mobile shows it; "Auto-detect" for [`AUTO`].
pub(crate) fn name(code: &str) -> String {
    match code {
        AUTO => tr("Auto-detect"),
        "en" => tr("English"),
        "pl" => tr("Polish"),
        "de" => tr("German"),
        "es" => tr("Spanish"),
        "fr" => tr("French"),
        "it" => tr("Italian"),
        "pt" => tr("Portuguese"),
        "nl" => tr("Dutch"),
        "uk" => tr("Ukrainian"),
        "cs" => tr("Czech"),
        "sk" => tr("Slovak"),
        "sv" => tr("Swedish"),
        "da" => tr("Danish"),
        "no" => tr("Norwegian"),
        "fi" => tr("Finnish"),
        "hu" => tr("Hungarian"),
        "ro" => tr("Romanian"),
        "el" => tr("Greek"),
        "tr" => tr("Turkish"),
        "ru" => tr("Russian"),
        "ar" => tr("Arabic"),
        "hi" => tr("Hindi"),
        "ja" => tr("Japanese"),
        "ko" => tr("Korean"),
        "zh" => tr("Chinese"),
        other => code_label(other),
    }
}

/// "EN": a language code as the chips show it.
pub(crate) fn code_label(code: &str) -> String {
    code.to_uppercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_offered_language_has_a_name() {
        for code in LANGUAGES {
            assert_ne!(code_label(code), name(code), "{code}");
        }
        assert_eq!("Auto-detect", name(AUTO));
        assert_eq!("LA", name("la"));
    }
}

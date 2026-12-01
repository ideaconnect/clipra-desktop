//! The app's settings (spec section 21), kept in `settings.json` in the data folder. Unknown
//! keys are ignored and missing ones take their defaults, so older and newer builds read each
//! other's files.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::proxy::ProxyMode;

/// The interface language: the system's, or one chosen in Settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Language {
    #[default]
    System,
    English,
    Polish,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "ProxyMode")]
enum ProxyModeDef {
    #[default]
    Auto,
    Always,
    Off,
}

fn yes() -> bool {
    true
}

/// The editor's panes as they were dragged (spec section 20), in logical pixels. The UI keeps
/// them within the window, so any value read here is safe to show.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PaneSizes {
    /// The timeline's height; 0 for the default share of the window.
    #[serde(rename = "timelineHeight")]
    pub timeline_height: f32,
    #[serde(rename = "libraryWidth")]
    pub library_width: f32,
    #[serde(rename = "inspectorWidth")]
    pub inspector_width: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub language: Language,
    #[serde(with = "ProxyModeDef")]
    pub proxies: ProxyMode,
    /// Ask before downloading models on a metered connection (replaces mobile's "Wi-Fi only").
    #[serde(rename = "askOnMetered")]
    pub ask_on_metered: bool,
    /// Run AI models on the GPU where that is faster (ADR 0005).
    #[serde(rename = "useGpu")]
    pub use_gpu: bool,
    /// The first-run screen was seen.
    #[serde(rename = "onboarded")]
    pub onboarded: bool,
    /// Desktop: "Free software runs on coffee" was answered (spec section 19). Settings from
    /// before the question read as not answered, so it asks on the next start.
    #[serde(rename = "supportAnswered")]
    pub support_answered: bool,
    /// The Whisper model Auto captions last used, by catalog id (mobile `captionModel`).
    #[serde(rename = "captionModel", skip_serializing_if = "Option::is_none")]
    pub caption_model: Option<String>,
    /// Desktop: "Use OpenH264", Cisco's software H.264 encoder (ADR 0002). On by default, so a
    /// system library is used where there is one; downloading turns it on. Off, it is never
    /// loaded, and a downloaded one stays on disk.
    #[serde(rename = "useOpenH264")]
    pub use_openh264: bool,
    /// Desktop: the editor's panes as they were last dragged; `None` for the defaults.
    #[serde(rename = "editorPanes", skip_serializing_if = "Option::is_none")]
    pub editor_panes: Option<PaneSizes>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: Language::System,
            proxies: ProxyMode::Auto,
            ask_on_metered: yes(),
            use_gpu: yes(),
            onboarded: false,
            support_answered: false,
            caption_model: None,
            use_openh264: yes(),
            editor_panes: None,
        }
    }
}

impl Settings {
    /// Reads the settings, or the defaults when there is no file or it cannot be read.
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| {
                serde_json::from_str(&text)
                    .map_err(|e| log::warn!("settings: {e}"))
                    .ok()
            })
            .unwrap_or_default()
    }

    /// Writes the settings through a temporary file.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(
            &tmp,
            serde_json::to_string_pretty(self).expect("settings serialize"),
        )?;
        std::fs::rename(tmp, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_round_trip_and_unknown_keys() {
        let dir =
            std::env::temp_dir().join(format!("clipra-settings-{}", crate::library::new_id()));
        let path = dir.join("settings.json");
        assert_eq!(Settings::load(&path), Settings::default());
        let changed = Settings {
            language: Language::Polish,
            proxies: ProxyMode::Off,
            ..Settings::default()
        };
        changed.save(&path).unwrap();
        assert_eq!(Settings::load(&path), changed);
        std::fs::write(&path, r#"{"language":"English","future":1}"#).unwrap();
        let read = Settings::load(&path);
        assert_eq!(read.language, Language::English);
        assert!(read.use_gpu && read.ask_on_metered && read.use_openh264);
        std::fs::remove_dir_all(dir).ok();
    }

    /// The OpenH264 switch is kept, and a file of an older build (or mobile's) without it reads
    /// as on.
    #[test]
    fn the_openh264_switch_round_trips() {
        let dir =
            std::env::temp_dir().join(format!("clipra-settings-{}", crate::library::new_id()));
        let path = dir.join("settings.json");
        let off = Settings {
            use_openh264: false,
            ..Settings::default()
        };
        off.save(&path).unwrap();
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("\"useOpenH264\": false")
        );
        assert_eq!(Settings::load(&path), off);
        std::fs::write(&path, r#"{"askOnMetered":false}"#).unwrap();
        assert!(Settings::load(&path).use_openh264);
        std::fs::remove_dir_all(dir).ok();
    }

    /// The dragged panes are kept, and settings without them read as the defaults.
    #[test]
    fn the_editor_panes_round_trip() {
        let dir =
            std::env::temp_dir().join(format!("clipra-settings-{}", crate::library::new_id()));
        let path = dir.join("settings.json");
        Settings::default().save(&path).unwrap();
        assert!(
            !std::fs::read_to_string(&path)
                .unwrap()
                .contains("editorPanes")
        );
        let dragged = Settings {
            editor_panes: Some(PaneSizes {
                timeline_height: 540.0,
                library_width: 420.0,
                inspector_width: 380.0,
            }),
            ..Settings::default()
        };
        dragged.save(&path).unwrap();
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("\"timelineHeight\": 540.0")
        );
        assert_eq!(Settings::load(&path), dragged);
        std::fs::remove_dir_all(dir).ok();
    }

    /// The support question is kept as answered, and settings from before it read as not
    /// answered.
    #[test]
    fn the_support_answer_round_trips() {
        let dir =
            std::env::temp_dir().join(format!("clipra-settings-{}", crate::library::new_id()));
        let path = dir.join("settings.json");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, r#"{"onboarded":true}"#).unwrap();
        let before = Settings::load(&path);
        assert!(before.onboarded && !before.support_answered);
        let answered = Settings {
            support_answered: true,
            ..before
        };
        answered.save(&path).unwrap();
        assert_eq!(Settings::load(&path), answered);
        std::fs::remove_dir_all(dir).ok();
    }
}

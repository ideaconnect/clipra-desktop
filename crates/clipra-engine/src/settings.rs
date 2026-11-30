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
    /// The Whisper model Auto captions last used, by catalog id (mobile `captionModel`).
    #[serde(rename = "captionModel", skip_serializing_if = "Option::is_none")]
    pub caption_model: Option<String>,
    /// Desktop: "Use OpenH264", Cisco's software H.264 encoder (ADR 0002). On by default, so a
    /// system library is used where there is one; downloading turns it on. Off, it is never
    /// loaded, and a downloaded one stays on disk.
    #[serde(rename = "useOpenH264")]
    pub use_openh264: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: Language::System,
            proxies: ProxyMode::Auto,
            ask_on_metered: yes(),
            use_gpu: yes(),
            onboarded: false,
            caption_model: None,
            use_openh264: yes(),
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
}

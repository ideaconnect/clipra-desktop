//! Where Clipra keeps things (ADR 0003, ADR 0006): the project library, the models and the
//! downloaded codecs under the data directory, rebuildable caches under the cache directory,
//! exports in the videos folder.

use std::path::{Path, PathBuf};

/// The app's folders. Created on first use.
#[derive(Clone, Debug)]
pub struct AppDirs {
    pub data: PathBuf,
    pub cache: PathBuf,
    pub videos: PathBuf,
}

impl AppDirs {
    /// The standard folders of this system (`$XDG_DATA_HOME/clipra`, `$XDG_CACHE_HOME/clipra`,
    /// `~/Videos/Clipra` on Linux; the equivalents elsewhere).
    pub fn system() -> Self {
        let (data, cache, videos) = system_dirs();
        Self {
            data: data.join("clipra"),
            cache: cache.join("clipra"),
            videos: videos.join("Clipra"),
        }
    }

    /// Folders under `root`, for tests.
    pub fn under(root: &Path) -> Self {
        Self {
            data: root.join("data"),
            cache: root.join("cache"),
            videos: root.join("videos"),
        }
    }

    /// The project library: one folder per project with its `project.json`.
    pub fn projects(&self) -> PathBuf {
        self.data.join("projects")
    }

    pub fn project_file(&self, id: &str) -> PathBuf {
        self.projects().join(id).join("project.json")
    }

    pub fn models(&self) -> PathBuf {
        self.data.join("models")
    }

    /// Codecs downloaded at the user's request (Cisco's OpenH264 binary, ADR 0002).
    pub fn codecs(&self) -> PathBuf {
        self.data.join("codecs")
    }

    pub fn luts(&self) -> PathBuf {
        self.data.join("luts")
    }

    pub fn recordings(&self) -> PathBuf {
        self.data.join("recordings")
    }

    pub fn settings_file(&self) -> PathBuf {
        self.data.join("settings.json")
    }

    pub fn templates_file(&self) -> PathBuf {
        self.data.join("templates.json")
    }

    /// The cache folder of one kind ("proxies", "thumbnails", "filmstrips", "waveforms",
    /// "analysis", "cutout", "voice", "reversed").
    pub fn cache_of(&self, kind: &str) -> PathBuf {
        self.cache.join(kind)
    }

    /// The default export folder.
    pub fn exports(&self) -> PathBuf {
        self.videos.clone()
    }

    /// Creates the folders that must exist.
    pub fn create(&self) -> std::io::Result<()> {
        for dir in [
            self.projects(),
            self.models(),
            self.luts(),
            self.recordings(),
            self.cache.clone(),
        ] {
            std::fs::create_dir_all(dir)?;
        }
        Ok(())
    }
}

/// The data, cache and videos folders of the system (before Clipra's own subfolders).
#[cfg(not(windows))]
fn system_dirs() -> (PathBuf, PathBuf, PathBuf) {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let xdg = |var: &str, fallback: &str| {
        std::env::var_os(var)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(fallback))
    };
    let data = xdg("XDG_DATA_HOME", ".local/share");
    let cache = xdg("XDG_CACHE_HOME", ".cache");
    let config = xdg("XDG_CONFIG_HOME", ".config");
    let videos = std::fs::read_to_string(config.join("user-dirs.dirs"))
        .ok()
        .and_then(|text| user_dir(&text, "XDG_VIDEOS_DIR", &home))
        .unwrap_or_else(|| home.join("Videos"));
    (data, cache, videos)
}

/// The Windows folders: roaming app data, local app data and the Videos folder.
#[cfg(windows)]
fn system_dirs() -> (PathBuf, PathBuf, PathBuf) {
    let var = |v: &str| std::env::var_os(v).map(PathBuf::from);
    let profile = var("USERPROFILE").unwrap_or_else(|| PathBuf::from("."));
    let data = var("APPDATA").unwrap_or_else(|| profile.join("AppData/Roaming"));
    let cache = var("LOCALAPPDATA").unwrap_or_else(|| profile.join("AppData/Local"));
    (data, cache.join("cache"), profile.join("Videos"))
}

/// One entry of `user-dirs.dirs` (`XDG_VIDEOS_DIR="$HOME/Wideo"`), with `$HOME` expanded.
#[cfg_attr(windows, allow(dead_code))]
fn user_dir(text: &str, key: &str, home: &Path) -> Option<PathBuf> {
    let line = text.lines().map(str::trim).find(|l| l.starts_with(key))?;
    let value = line.split_once('=')?.1.trim().trim_matches('"');
    let path = match value.strip_prefix("$HOME") {
        Some(rest) => home.join(rest.trim_start_matches('/')),
        None => PathBuf::from(value),
    };
    path.is_absolute().then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_follow_the_layout() {
        let dirs = AppDirs::under(Path::new("/tmp/x"));
        assert_eq!(
            dirs.project_file("abc"),
            Path::new("/tmp/x/data/projects/abc/project.json")
        );
        assert_eq!(dirs.cache_of("proxies"), Path::new("/tmp/x/cache/proxies"));
        assert_eq!(dirs.codecs(), Path::new("/tmp/x/data/codecs"));
        let system = AppDirs::system();
        assert!(system.data.ends_with("clipra"));
        assert!(system.videos.ends_with("Clipra"));
    }

    /// `user-dirs.dirs` is read on Linux only (and `/home/b` is no absolute path on Windows).
    #[cfg(not(windows))]
    #[test]
    fn user_dirs_are_read() {
        let text = "# comment\nXDG_DESKTOP_DIR=\"$HOME/Pulpit\"\nXDG_VIDEOS_DIR=\"$HOME/Wideo\"\n";
        let home = Path::new("/home/b");
        assert_eq!(
            user_dir(text, "XDG_VIDEOS_DIR", home),
            Some(PathBuf::from("/home/b/Wideo"))
        );
        assert_eq!(user_dir(text, "XDG_MUSIC_DIR", home), None);
    }
}

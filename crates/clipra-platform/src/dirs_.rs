//! Where Clipra keeps things (ADR 0003, ADR 0006): the project library and the models under the
//! data directory, rebuildable caches under the cache directory, exports in the videos folder.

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
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
        let data = dirs::data_dir()
            .unwrap_or_else(|| home.join(".local/share"))
            .join("clipra");
        let cache = dirs::cache_dir()
            .unwrap_or_else(|| home.join(".cache"))
            .join("clipra");
        let videos = dirs::video_dir()
            .unwrap_or_else(|| home.join("Videos"))
            .join("Clipra");
        Self {
            data,
            cache,
            videos,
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
        let system = AppDirs::system();
        assert!(system.data.ends_with("clipra"));
        assert!(system.videos.ends_with("Clipra"));
    }
}

//! The project library (ADR 0003): one folder per project with its `project.json`, in the
//! app's data folder. Home lists it; the editor saves into it (autosave); "Import project" copies
//! a `project.json` from elsewhere (a phone) into it with a new id.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use clipra_model::{Project, ProjectJson, ProjectJsonError};
use clipra_platform::AppDirs;

#[derive(Debug, thiserror::Error)]
pub enum LibraryError {
    #[error("project file: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Format(#[from] ProjectJsonError),
}

/// A project as Home shows it.
#[derive(Clone, Debug)]
pub struct ProjectEntry {
    pub project: Project,
    pub path: PathBuf,
    /// When the file was last written.
    pub edited: SystemTime,
}

/// The library folder.
#[derive(Clone, Debug)]
pub struct Library {
    dirs: AppDirs,
}

impl Library {
    pub fn new(dirs: AppDirs) -> Self {
        Self { dirs }
    }

    pub fn dirs(&self) -> &AppDirs {
        &self.dirs
    }

    /// Every project, most recently edited first. Unreadable files are skipped with a warning.
    pub fn list(&self) -> Vec<ProjectEntry> {
        let Ok(entries) = std::fs::read_dir(self.dirs.projects()) else {
            return Vec::new();
        };
        let mut projects: Vec<ProjectEntry> = entries
            .filter_map(Result::ok)
            .map(|e| e.path().join("project.json"))
            .filter(|p| p.is_file())
            .filter_map(|path| match read(&path) {
                Ok(project) => {
                    let edited = std::fs::metadata(&path)
                        .and_then(|m| m.modified())
                        .unwrap_or(SystemTime::UNIX_EPOCH);
                    Some(ProjectEntry {
                        project,
                        path,
                        edited,
                    })
                }
                Err(e) => {
                    log::warn!("skipping {}: {e}", path.display());
                    None
                }
            })
            .collect();
        projects.sort_by_key(|a| std::cmp::Reverse(a.edited));
        projects
    }

    pub fn load(&self, id: &str) -> Result<Project, LibraryError> {
        read(&self.dirs.project_file(id))
    }

    /// Writes the project into the library: to a temporary file first, then renamed over the
    /// old one, so a crash never leaves half a file.
    pub fn save(&self, project: &Project) -> Result<PathBuf, LibraryError> {
        let path = self.dirs.project_file(&project.id);
        let folder = path.parent().expect("a project folder");
        std::fs::create_dir_all(folder)?;
        let tmp = folder.join("project.json.tmp");
        std::fs::write(&tmp, ProjectJson::new().encode_pretty(project))?;
        std::fs::rename(&tmp, &path)?;
        Ok(path)
    }

    /// Deletes the project, and the voiceovers recorded for it (#41) that no other project (a
    /// duplicate) uses (mobile `ProjectRepository.delete`). Only recordings in the app's own
    /// recordings folder are ever removed. When another project can't be read, its recordings
    /// may be in it: they stay.
    pub fn delete(&self, id: &str) -> Result<(), LibraryError> {
        let recorded: Vec<PathBuf> = self
            .load(id)
            .map(|p| {
                p.media
                    .iter()
                    .filter(|a| a.recorded)
                    .filter_map(|a| crate::import::uri_path(&a.uri))
                    .filter(|path| path.starts_with(self.dirs.recordings()))
                    .collect()
            })
            .unwrap_or_default();
        let folder = self.dirs.projects().join(id);
        if folder.starts_with(self.dirs.projects()) && folder != self.dirs.projects() {
            std::fs::remove_dir_all(folder)?;
        }
        if recorded.is_empty() {
            return Ok(());
        }
        let Some(used) = self.media_uris() else {
            return Ok(());
        };
        for path in recorded {
            if !used.contains(&crate::import::file_uri(&path)) {
                let _ = std::fs::remove_file(path);
            }
        }
        Ok(())
    }

    /// The media URIs of every project; `None` when one can't be read.
    fn media_uris(&self) -> Option<std::collections::HashSet<String>> {
        let entries = std::fs::read_dir(self.dirs.projects()).ok()?;
        let mut uris = std::collections::HashSet::new();
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path().join("project.json");
            if !path.is_file() {
                continue;
            }
            let project = read(&path).ok()?;
            uris.extend(project.media.into_iter().map(|a| a.uri));
        }
        Some(uris)
    }

    /// Renames the project (mobile `ProjectRepository.rename`).
    pub fn rename(&self, id: &str, name: &str) -> Result<Project, LibraryError> {
        let mut project = self.load(id)?;
        project.name = name.trim().to_string();
        self.save(&project)?;
        Ok(project)
    }

    /// A copy with a new id and `name`, made now; the original is unchanged (mobile
    /// `ProjectRepository.duplicate`).
    pub fn duplicate(
        &self,
        id: &str,
        name: &str,
        now_millis: i64,
    ) -> Result<Project, LibraryError> {
        let mut copy = self.load(id)?;
        copy.id = new_id();
        copy.name = name.to_string();
        copy.created_at_millis = now_millis;
        self.save(&copy)?;
        Ok(copy)
    }

    /// Copies a `project.json` from outside the library in, with a new id (so importing the same
    /// file twice gives two projects), and returns it. Its media then shows as missing until it
    /// is relinked (ADR 0003).
    pub fn import(&self, file: &Path, new_id: &str) -> Result<Project, LibraryError> {
        let mut project = read(file)?;
        project.id = new_id.to_string();
        self.save(&project)?;
        Ok(project)
    }
}

fn read(path: &Path) -> Result<Project, LibraryError> {
    Ok(ProjectJson::new().decode(&std::fs::read_to_string(path)?)?)
}

/// A new project id: random, URL-safe, like the mobile ones (UUIDs).
pub fn new_id() -> String {
    let mut bytes = [0u8; 16];
    // The time and the process id are enough to keep ids apart on one machine; ids only need
    // to be unique within the library.
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    bytes[..16].copy_from_slice(&nanos.to_le_bytes());
    let pid = std::process::id().to_le_bytes();
    for (i, b) in pid.iter().enumerate() {
        bytes[12 + i] ^= b;
    }
    static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = COUNTER
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        .to_le_bytes();
    for (i, b) in n.iter().enumerate() {
        bytes[8 + i] ^= b;
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let h: Vec<String> = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        h[..4].concat(),
        h[4..6].concat(),
        h[6..8].concat(),
        h[8..10].concat(),
        h[10..].concat()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp() -> PathBuf {
        let p =
            std::env::temp_dir().join(format!("clipra-lib-{}-{}", std::process::id(), new_id()));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn renames_duplicates_and_deletes_unshared_recordings() {
        let root = temp();
        let dirs = AppDirs::under(&root);
        let library = Library::new(dirs.clone());
        std::fs::create_dir_all(dirs.recordings()).unwrap();
        let voice = |name: &str| {
            let path = dirs.recordings().join(name);
            std::fs::write(&path, b"wav").unwrap();
            let mut asset = clipra_model::MediaAsset::new(
                name,
                crate::import::file_uri(&path),
                clipra_model::MediaKind::Audio,
            );
            asset.recorded = true;
            (path, asset)
        };
        let (shared, shared_asset) = voice("shared.wav");
        let (own, own_asset) = voice("own.wav");
        let mut a = Project::new(new_id(), "Lisbon");
        a.media = vec![shared_asset, own_asset];
        library.save(&a).unwrap();

        let renamed = library.rename(&a.id, "  Lisbon weekend ").unwrap();
        assert_eq!(renamed.name, "Lisbon weekend");
        let copy = library.duplicate(&a.id, "Lisbon weekend copy", 42).unwrap();
        assert_ne!(copy.id, a.id);
        assert_eq!(copy.created_at_millis, 42);
        assert_eq!(library.load(&a.id).unwrap().name, "Lisbon weekend");

        // The copy keeps using the shared recording only.
        let mut copy = copy;
        copy.media.retain(|m| m.id == "shared.wav");
        library.save(&copy).unwrap();
        library.delete(&a.id).unwrap();
        assert!(library.load(&a.id).is_err());
        assert!(shared.exists(), "a recording another project uses stays");
        assert!(
            !own.exists(),
            "a recording only the deleted project used goes"
        );
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn saves_lists_loads_imports_and_deletes() {
        let root = temp();
        let library = Library::new(AppDirs::under(&root));
        let a = Project::new(new_id(), "Lisbon");
        library.save(&a).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        let b = Project::new(new_id(), "Sintra");
        let b_path = library.save(&b).unwrap();
        let names: Vec<String> = library
            .list()
            .iter()
            .map(|e| e.project.name.clone())
            .collect();
        assert_eq!(names, ["Sintra", "Lisbon"]);
        assert_eq!(library.load(&a.id).unwrap(), a);

        let imported = library.import(&b_path, &new_id()).unwrap();
        assert_eq!(imported.name, "Sintra");
        assert_ne!(imported.id, b.id);
        assert_eq!(library.list().len(), 3);

        library.delete(&a.id).unwrap();
        assert_eq!(library.list().len(), 2);
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn ids_are_unique_uuids() {
        let ids: std::collections::HashSet<String> = (0..1000).map(|_| new_id()).collect();
        assert_eq!(ids.len(), 1000);
        let id = ids.iter().next().unwrap();
        assert_eq!(id.len(), 36);
        assert_eq!(&id[14..15], "4");
    }
}

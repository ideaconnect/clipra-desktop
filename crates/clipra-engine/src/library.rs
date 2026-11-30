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

    pub fn delete(&self, id: &str) -> Result<(), LibraryError> {
        let folder = self.dirs.projects().join(id);
        if folder.starts_with(self.dirs.projects()) && folder != self.dirs.projects() {
            std::fs::remove_dir_all(folder)?;
        }
        Ok(())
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

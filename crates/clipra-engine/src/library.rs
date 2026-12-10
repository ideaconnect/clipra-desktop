//! The project library (ADR 0003): one folder per project with its `project.json`, in the
//! app's data folder. Home lists it; the editor saves into it (autosave); "Import project" copies
//! a `project.json` from elsewhere (a phone) into it with a new id.
//!
//! One project has one writer at a time (#162): a second Clipra window, or an agent's
//! `clipra --mcp --headless`, could otherwise save over the other's edits. The editor holds the
//! project's [`ProjectLock`] while it is open, and Home's rename and delete take it for their
//! moment.

use std::fs::{File, TryLockError};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use clipra_model::{Project, ProjectJson, ProjectJsonError};
use clipra_platform::AppDirs;

/// The file in a project's folder that its writer holds locked.
const LOCK_FILE: &str = "project.lock";
/// A save is written to `project.json.<process>-<save>.tmp` first.
const TEMP_PREFIX: &str = "project.json.";
const TEMP_SUFFIX: &str = ".tmp";

#[derive(Debug, thiserror::Error)]
pub enum LibraryError {
    #[error("project file: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Format(#[from] ProjectJsonError),
    #[error("{0}")]
    OpenElsewhere(#[from] OpenElsewhere),
}

/// Another Clipra has the project open: a second window, or an agent's `clipra --mcp
/// --headless`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the project is open in another Clipra")]
pub struct OpenElsewhere;

/// The right to write one project, held while it is open for editing. Dropping it lets
/// another Clipra open the project. The system releases it when the process ends, however it
/// ends, so a crash never leaves a project locked.
#[derive(Debug)]
pub struct ProjectLock {
    /// `None` where the file system has no locks: the project opens unguarded, as before.
    _file: Option<File>,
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

    /// Writes the project into the library: to a file of this save's own first, synced to the
    /// disk, then renamed over the old one (mobile `ProjectFiles.write`). A crash or a power
    /// loss leaves the old file or the new one, never half of one, and two saves at once each
    /// replace `project.json` whole (#162).
    pub fn save(&self, project: &Project) -> Result<PathBuf, LibraryError> {
        static SAVES: AtomicU64 = AtomicU64::new(0);
        let path = self.dirs.project_file(&project.id);
        let folder = path.parent().expect("a project folder");
        std::fs::create_dir_all(folder)?;
        let tmp = folder.join(format!(
            "{TEMP_PREFIX}{}-{}{TEMP_SUFFIX}",
            std::process::id(),
            SAVES.fetch_add(1, Ordering::Relaxed)
        ));
        let json = ProjectJson::new().encode_pretty(project);
        let saved = write_synced(&tmp, json.as_bytes()).and_then(|()| std::fs::rename(&tmp, &path));
        if let Err(e) = saved {
            std::fs::remove_file(&tmp).ok();
            return Err(e.into());
        }
        if let Err(e) = clipra_platform::sync_folder(folder) {
            log::debug!("can't sync {}: {e}", folder.display());
        }
        Ok(path)
    }

    /// Takes the right to write project `id` (its folder is made if it isn't there yet); refused
    /// while another Clipra has the project open. Where the file system can't lock files, the
    /// lock is given anyway, unguarded, with a warning: the project still opens.
    pub fn lock(&self, id: &str) -> Result<ProjectLock, OpenElsewhere> {
        let Some(folder) = self.folder(id) else {
            log::warn!("project id {id:?} names no folder of the library, opening it unguarded");
            return Ok(ProjectLock { _file: None });
        };
        let file = std::fs::create_dir_all(&folder).and_then(|()| {
            File::options()
                .create(true)
                .truncate(false)
                .write(true)
                .open(folder.join(LOCK_FILE))
        });
        let file = match file {
            Ok(file) => file,
            Err(e) => {
                log::warn!("can't make the lock of project {id}, opening it unguarded: {e}");
                return Ok(ProjectLock { _file: None });
            }
        };
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(OpenElsewhere),
            Err(TryLockError::Error(e)) => {
                log::warn!("can't lock project {id}, opening it unguarded: {e}");
                return Ok(ProjectLock { _file: None });
            }
        }
        remove_unfinished_saves(&folder);
        Ok(ProjectLock { _file: Some(file) })
    }

    /// Deletes the project, and the voiceovers recorded for it (#41) that no other project (a
    /// duplicate) uses (mobile `ProjectRepository.delete`). Only recordings in the app's own
    /// recordings folder are ever removed. When another project can't be read, its recordings
    /// may be in it: they stay. Refused while the project is open elsewhere.
    pub fn delete(&self, id: &str) -> Result<(), LibraryError> {
        let Some(folder) = self.folder(id).filter(|f| f.is_dir()) else {
            return Err(std::io::Error::from(std::io::ErrorKind::NotFound).into());
        };
        // Not while it is open elsewhere. The lock goes before the folder does: Windows doesn't
        // remove a folder with an open file in it.
        drop(self.lock(id)?);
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
        std::fs::remove_dir_all(folder)?;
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

    /// Project `id`'s folder; `None` when the id is not one plain folder name (`..`, a path).
    fn folder(&self, id: &str) -> Option<PathBuf> {
        let mut parts = Path::new(id).components();
        match (parts.next(), parts.next()) {
            (Some(std::path::Component::Normal(_)), None) => Some(self.dirs.projects().join(id)),
            _ => None,
        }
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

    /// Renames the project (mobile `ProjectRepository.rename`); refused while it is open
    /// elsewhere, whose next save would undo the rename.
    pub fn rename(&self, id: &str, name: &str) -> Result<Project, LibraryError> {
        self.load(id)?;
        let _lock = self.lock(id)?;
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

/// Writes `bytes` to a file at `path` and waits until they are on the disk. A file there is the
/// leftover of a save whose process ended (its name has a process id the system reused).
fn write_synced(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Removes the files of saves that never finished (their process ended before the rename).
/// Called with the project's lock held, when no other save of it can be running.
fn remove_unfinished_saves(folder: &Path) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(TEMP_PREFIX) && name.ends_with(TEMP_SUFFIX) {
            std::fs::remove_file(entry.path()).ok();
        }
    }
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

    /// Two Clipras saving one project at once (#162): each save replaces `project.json`
    /// whole, so it is always one of the two, and neither save fails.
    #[test]
    fn saves_at_once_never_tear_the_file() {
        let root = temp();
        let library = Library::new(AppDirs::under(&root));
        let id = new_id();
        // About as long, so the two saves take as long and overlap; not the same length, so
        // a file that is one with the other's end is told apart.
        let project = |name: &str, letter: &str, length: usize| {
            let mut p = Project::new(id.clone(), name);
            p.media = (0..1000)
                .map(|i| {
                    clipra_model::MediaAsset::new(
                        format!("{i}-{}", letter.repeat(length)),
                        format!("file:///{name}/{i}.mp4"),
                        clipra_model::MediaKind::Video,
                    )
                })
                .collect();
            p
        };
        let long = project("long", "l", 200);
        let short = project("short", "s", 190);
        let encoded = |p: &Project| ProjectJson::new().encode_pretty(p);
        let (long_json, short_json) = (encoded(&long), encoded(&short));
        let path = library.dirs().project_file(&id);
        for round in 0..200 {
            let start = std::sync::Barrier::new(2);
            std::thread::scope(|s| {
                let saves = [&long, &short].map(|p| {
                    let (library, start) = (&library, &start);
                    s.spawn(move || {
                        start.wait();
                        library.save(p)
                    })
                });
                for save in saves {
                    save.join().unwrap().unwrap();
                }
            });
            let file = std::fs::read_to_string(&path).unwrap();
            assert!(
                file == long_json || file == short_json,
                "round {round}: project.json is neither save ({} bytes)",
                file.len()
            );
        }
        let left: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name())
            .filter(|n| n != "project.json")
            .collect();
        assert!(left.is_empty(), "saves leave nothing behind: {left:?}");
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn a_locked_project_is_neither_renamed_nor_deleted() {
        let root = temp();
        let library = Library::new(AppDirs::under(&root));
        let project = Project::new(new_id(), "Lisbon");
        let path = library.save(&project).unwrap();
        // A save its process never finished.
        let unfinished = path.with_file_name("project.json.1-7.tmp");
        std::fs::write(&unfinished, "{").unwrap();

        let lock = library.lock(&project.id).unwrap();
        assert!(!unfinished.exists(), "the lock clears unfinished saves");
        assert_eq!(library.lock(&project.id).unwrap_err(), OpenElsewhere);
        assert!(matches!(
            library.rename(&project.id, "Porto"),
            Err(LibraryError::OpenElsewhere(_))
        ));
        assert!(matches!(
            library.delete(&project.id),
            Err(LibraryError::OpenElsewhere(_))
        ));
        assert_eq!(library.load(&project.id).unwrap().name, "Lisbon");

        drop(lock);
        assert_eq!(library.rename(&project.id, "Porto").unwrap().name, "Porto");
        library.delete(&project.id).unwrap();
        assert!(library.list().is_empty());
        // Ids that are not one folder name lock nothing and delete nothing.
        assert!(library.delete("..").is_err() && library.delete("").is_err());
        assert!(root.join("data").is_dir());
        std::fs::remove_dir_all(root).ok();
    }

    /// A project file whose schema version is 0 or below is never written by Clipra
    /// (#157): `list`, `load` and `import` refuse it instead of panicking, and the rest of
    /// the library keeps working.
    #[test]
    fn a_project_file_of_version_0_is_skipped_and_refused() {
        let root = temp();
        let dirs = AppDirs::under(&root);
        let library = Library::new(dirs.clone());
        std::fs::create_dir_all(dirs.recordings()).unwrap();
        let voice_path = dirs.recordings().join("voice.wav");
        std::fs::write(&voice_path, b"wav").unwrap();
        let mut asset = clipra_model::MediaAsset::new(
            "voice.wav",
            crate::import::file_uri(&voice_path),
            clipra_model::MediaKind::Audio,
        );
        asset.recorded = true;
        let mut good = Project::new(new_id(), "Lisbon");
        good.media = vec![asset];
        library.save(&good).unwrap();

        let bad_folder = dirs.projects().join("broken");
        std::fs::create_dir_all(&bad_folder).unwrap();
        let bad_file = bad_folder.join("project.json");
        std::fs::write(&bad_file, r#"{"version":0,"id":"x","name":"Broken"}"#).unwrap();

        let names: Vec<String> = library
            .list()
            .iter()
            .map(|e| e.project.id.clone())
            .collect();
        assert_eq!(names, [good.id.clone()]);
        assert!(matches!(
            library.load("broken"),
            Err(LibraryError::Format(ProjectJsonError::UnknownVersion(0)))
        ));
        assert!(matches!(
            library.import(&bad_file, &new_id()),
            Err(LibraryError::Format(ProjectJsonError::UnknownVersion(0)))
        ));
        assert_eq!(library.list().len(), 1);

        library.delete(&good.id).unwrap();
        assert!(
            voice_path.exists(),
            "a project that can't be read keeps its recordings"
        );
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

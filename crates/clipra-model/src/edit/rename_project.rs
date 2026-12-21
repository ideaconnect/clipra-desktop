//! The project's name as an edit (#260), desktop's own command: the editor's header renames the
//! open project with it, and so does an agent's `rename_project`, so Undo takes a rename back and
//! autosave writes it. A project that is not open is renamed in the library instead.

use crate::edit::edit_command::{EditCommand, EditRejected};
use crate::project::Project;

/// Names the project `name`, as given (the caller trims it and refuses an empty one). Locked
/// layers don't matter: no clip changes.
#[derive(Clone, Debug, PartialEq)]
pub struct RenameProject {
    pub name: String,
}

impl RenameProject {
    pub fn new(name: impl Into<String>) -> Self {
        Self { name: name.into() }
    }
}

impl EditCommand for RenameProject {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        Ok(Project {
            name: self.name.clone(),
            ..project.clone()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::EditHistory;
    use crate::json::ProjectJson;

    /// The mobile fixture with every field filled in.
    fn everything() -> Project {
        ProjectJson::new()
            .decode(include_str!("../../tests/fixtures/mobile-everything.json"))
            .unwrap()
    }

    #[test]
    fn only_the_name_changes() {
        let project = everything();
        assert!(project.layers.iter().any(|l| !l.clips.is_empty()));
        assert!(!project.media.is_empty());
        assert_ne!(project.name, "Lisbon weekend");

        let renamed = RenameProject::new("Lisbon weekend")
            .apply(&project)
            .unwrap();
        assert_eq!(renamed.name, "Lisbon weekend");
        assert_eq!(
            Project {
                name: project.name.clone(),
                ..renamed
            },
            project
        );
    }

    #[test]
    fn locked_layers_do_not_matter() {
        let mut project = everything();
        for layer in &mut project.layers {
            layer.locked = true;
        }
        let renamed = RenameProject::new("Lisbon weekend")
            .apply(&project)
            .unwrap();
        assert_eq!(renamed.name, "Lisbon weekend");
    }

    #[test]
    fn undo_brings_the_old_name_back_and_redo_the_new_one() {
        let mut history = EditHistory::new(Project::new("p", "Untitled project"));
        history.apply(RenameProject::new("Lisbon weekend")).unwrap();
        assert_eq!(history.project().name, "Lisbon weekend");
        assert_eq!(history.undo().name, "Untitled project");
        assert_eq!(history.redo().name, "Lisbon weekend");
    }

    #[test]
    fn the_same_name_adds_no_undo_step() {
        let mut history = EditHistory::new(Project::new("p", "Lisbon weekend"));
        history.apply(RenameProject::new("Lisbon weekend")).unwrap();
        assert!(!history.can_undo());
    }
}

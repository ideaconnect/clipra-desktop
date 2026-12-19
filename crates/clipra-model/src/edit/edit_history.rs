//! Undo and redo. Ported from the mobile `edit/EditHistory.kt`.

use std::sync::Arc;

use crate::edit::edit_command::{EditCommand, EditRejected};
use crate::project::Project;

/// Undo and redo with unlimited steps per session. Projects are immutable, so each step keeps the
/// project before and after a command: undoing restores the one before (the command's inverse)
/// and redoing the one after. The projects are shared ([`Arc`]), so handing the current one to
/// the player or the export copies nothing. Inside them, every clip, transcript and link group is
/// shared too, and a command puts a new one only in place of what it changes, so a step keeps
/// what its command changed and a copy of the project's lists (8 bytes an item), not a copy of
/// the whole project (#256).
#[derive(Clone, Debug)]
pub struct EditHistory {
    project: Arc<Project>,
    undo_stack: Vec<Arc<Project>>,
    redo_stack: Vec<Arc<Project>>,
}

impl EditHistory {
    pub fn new(initial: Project) -> Self {
        Self {
            project: Arc::new(initial),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    /// The project as edited so far.
    pub fn project(&self) -> &Arc<Project> {
        &self.project
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    /// Applies `command`; [`EditRejected`] leaves everything as it was when refused. The
    /// transitions then stay on their cuts: they follow their clips or go (#218).
    pub fn apply(&mut self, command: impl EditCommand) -> Result<Arc<Project>, EditRejected> {
        let next = command
            .apply(&self.project)?
            .keep_transitions_on_their_cuts(&self.project);
        if next != *self.project {
            let before = std::mem::replace(&mut self.project, Arc::new(next));
            self.undo_stack.push(before);
            self.redo_stack.clear();
        }
        Ok(Arc::clone(&self.project))
    }

    pub fn undo(&mut self) -> Arc<Project> {
        if let Some(before) = self.undo_stack.pop() {
            let after = std::mem::replace(&mut self.project, before);
            self.redo_stack.push(after);
        }
        Arc::clone(&self.project)
    }

    pub fn redo(&mut self) -> Arc<Project> {
        if let Some(after) = self.redo_stack.pop() {
            let before = std::mem::replace(&mut self.project, after);
            self.undo_stack.push(before);
        }
        Arc::clone(&self.project)
    }
}

//! Rename project from the editor's header (#260): the name and its pencil open the dialog Home
//! uses, and Save renames the open project as an edit ([`RenameProject`], the edit an agent's
//! `rename_project` makes on the open project), so Undo takes it back and autosave writes it.
//! Not `Library::rename`: this window's own session holds the project's lock, and its next save
//! would write the old name back.

use std::rc::Rc;

use clipra_model::RenameProject;
use slint::ComponentHandle;

use super::with_editor;
use crate::EditorState;
use crate::app::{Ui, with_ui};

/// What Save does with the name typed for a project named `current`: the typed name trimmed,
/// or `None` (nothing changes, no undo step) when that is empty or the current name.
pub(crate) fn renamed(current: &str, typed: &str) -> Option<String> {
    let name = typed.trim();
    (!name.is_empty() && name != current).then(|| name.to_string())
}

/// The answer to Rename project. Either way the keyboard goes back to the shortcuts, so Space
/// plays again.
fn answered(ui: &Rc<Ui>, confirmed: bool) {
    let state = ui.window.global::<EditorState>();
    state.set_rename_shown(false);
    let typed = state.get_rename_name();
    if confirmed {
        with_editor(|e, ui| {
            if let Some(name) = renamed(&e.project().name, &typed) {
                e.edit(ui, RenameProject::new(name));
            }
        });
    }
    ui.window.invoke_focus_shortcuts();
}

pub(super) fn bind(state: &EditorState<'_>) {
    state.on_rename_clicked(|| {
        with_editor(|e, ui| {
            let state = ui.window.global::<EditorState>();
            state.set_rename_name(e.project().name.clone().into());
            state.set_rename_shown(true);
        })
    });
    state.on_rename_confirmed(|| with_ui(|ui| answered(ui, true)));
    state.on_rename_cancelled(|| with_ui(|ui| answered(ui, false)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_takes_the_typed_name_trimmed() {
        assert_eq!(
            renamed("Untitled project", "  Lisbon  "),
            Some("Lisbon".to_string())
        );
    }

    #[test]
    fn an_empty_name_changes_nothing() {
        assert_eq!(renamed("Untitled project", ""), None);
        assert_eq!(renamed("Untitled project", "   "), None);
    }

    #[test]
    fn the_current_name_changes_nothing() {
        assert_eq!(renamed("Lisbon weekend", " Lisbon weekend "), None);
        assert_eq!(renamed("Lisbon weekend", "Lisbon weekend"), None);
    }
}

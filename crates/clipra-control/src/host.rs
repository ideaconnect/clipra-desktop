//! The seam between the tools and the editor they drive: the open window (`clipra-ui`'s
//! `LiveHost`, on its UI thread) or no window ([`crate::headless::HeadlessHost`]).
//!
//! Tools run on threads of their own and call these from there, never on the UI thread: the
//! window's host hands each call to the UI thread and waits for it.

use std::sync::Arc;

use clipra_engine::library::LibraryError;
use clipra_engine::settings::Settings;
use clipra_model::{EditCommand, EditRejected, Project};

use crate::engine::Engine;

/// Where the tools act.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// In the open Clipra window, which shows every edit.
    Window,
    /// Without a window, on the project library.
    Headless,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Mode::Window => "window",
            Mode::Headless => "headless",
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum HostError {
    /// The editor refused the edit and left the project as it was.
    #[error("{}", refusal(.0))]
    Rejected(EditRejected),
    #[error("No project is open: open one (open_project) or make one (create_project) first.")]
    NoProject,
    #[error("The Clipra window closed.")]
    WindowClosed,
    /// Another Clipra has the project open; one project has one writer (#162).
    #[error(
        "That project is open in another Clipra: a window, or an agent's clipra --mcp \
         --headless. Close it there first, or work on a copy (duplicate_project)."
    )]
    OpenElsewhere,
    /// The open project couldn't be saved, so it stays open with its edits instead of closing
    /// (#230): closing it then would lose them.
    #[error(
        "The open project couldn't be saved ({0}), so it stays open with its edits. Free up \
         disk space, then call again."
    )]
    NotSaved(LibraryError),
    #[error("{0}")]
    Other(String),
}

impl From<clipra_engine::library::OpenElsewhere> for HostError {
    fn from(_: clipra_engine::library::OpenElsewhere) -> Self {
        HostError::OpenElsewhere
    }
}

impl From<EditRejected> for HostError {
    fn from(refused: EditRejected) -> Self {
        HostError::Rejected(refused)
    }
}

/// Why an edit was refused, in words an agent can act on.
fn refusal(refused: &EditRejected) -> String {
    use clipra_model::Reason;
    let why = match refused.reason {
        Reason::LayerLocked => "the clip's layer, or the layer it would go to, is locked",
        Reason::LayerNotFound => "there is no layer with that id",
        Reason::ClipNotFound => "there is no clip with that id",
        Reason::Overlap => "it would overlap another clip on that layer",
        Reason::OutOfRange => "a time, index or value is outside what the clip or project allows",
        Reason::WrongKind => "the media is of another kind than the edit needs",
    };
    let detail = &refused.message;
    if detail.is_empty() || *detail == format!("{:?}", refused.reason) {
        format!("The editor refused the edit: {why}. The project is unchanged.")
    } else {
        format!("The editor refused the edit: {why} ({detail}). The project is unchanged.")
    }
}

/// What the editor shows besides the project.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct View {
    pub playhead_us: i64,
    pub playing: bool,
    /// The selected clips; the inspector shows the first.
    pub selection: Vec<String>,
    pub can_undo: bool,
    pub can_redo: bool,
}

/// The editor the tools drive.
pub trait Host: Send + Sync {
    fn mode(&self) -> Mode;

    fn engine(&self) -> &Engine;

    /// The user's settings as they are now.
    fn settings(&self) -> Settings;

    /// The screen shown ("home", "editor", "export", ...); "none" without a window.
    fn screen(&self) -> Result<String, HostError>;

    /// The open project.
    fn project(&self) -> Result<Option<Arc<Project>>, HostError>;

    /// Opens `project` (saved in the library) for editing, closing the one open before.
    /// Refused while another Clipra has it open ([`HostError::OpenElsewhere`]), or when the one
    /// open before can't be saved ([`HostError::NotSaved`], #230); the one open before then
    /// stays open.
    fn open(&self, project: Project) -> Result<(), HostError>;

    /// Saves and closes the open project (the window goes back to Home). When the save fails
    /// it stays open with its edits ([`HostError::NotSaved`], #230).
    fn close(&self) -> Result<(), HostError>;

    /// Applies an edit to the open project as one undo step; the edited project, or why the
    /// edit was refused.
    fn apply(&self, command: Box<dyn EditCommand>) -> Result<Arc<Project>, HostError>;

    /// Undoes the last edit; `None` when there is nothing to undo.
    fn undo(&self) -> Result<Option<Arc<Project>>, HostError>;

    /// Redoes the last undone edit; `None` when there is nothing to redo.
    fn redo(&self) -> Result<Option<Arc<Project>>, HostError>;

    fn view(&self) -> Result<View, HostError>;

    /// Moves the playhead (kept within the project).
    fn seek(&self, time_us: i64) -> Result<(), HostError>;

    /// Plays from the playhead, or pauses. Without a window there is nothing to play.
    fn play(&self, on: bool) -> Result<(), HostError>;

    /// Selects clips (the inspector shows the first); unknown ids are left out.
    fn select(&self, clip_ids: Vec<String>) -> Result<(), HostError>;

    /// The library changed under Home (a project renamed, copied or deleted).
    fn library_changed(&self) {}

    /// A model was downloaded or removed (the window's AI models screen and Auto captions look
    /// again).
    fn models_changed(&self) {}
}

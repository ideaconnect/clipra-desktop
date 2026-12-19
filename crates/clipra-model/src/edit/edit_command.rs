//! A change to a project, why one is refused, and what the commands share.
//!
//! Ported from the mobile `edit/EditCommand.kt`.

use std::fmt;
use std::sync::Arc;

use crate::clip::Clip;
use crate::edit::clip_commands::random_id;
use crate::project::{Layer, Project};

/// A change to a project. Projects are immutable, so a command returns the edited project and the
/// undo history keeps the one before it.
pub trait EditCommand: Send + Sync {
    /// The edited project; [`EditRejected`] when the edit isn't allowed.
    fn apply(&self, project: &Project) -> Result<Project, EditRejected>;
}

impl<C: EditCommand + ?Sized> EditCommand for Box<C> {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        (**self).apply(project)
    }
}

impl<C: EditCommand + ?Sized> EditCommand for &C {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        (**self).apply(project)
    }
}

impl<C: EditCommand + ?Sized> EditCommand for Arc<C> {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        (**self).apply(project)
    }
}

/// Several commands as one undo step, applied in order.
pub struct AllOf {
    commands: Vec<Box<dyn EditCommand>>,
}

impl AllOf {
    pub fn new(commands: Vec<Box<dyn EditCommand>>) -> Self {
        Self { commands }
    }
}

impl EditCommand for AllOf {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let mut edited = project.clone();
        for command in &self.commands {
            edited = command.apply(&edited)?;
        }
        Ok(edited)
    }
}

/// [`AllOf`] the commands given, as Kotlin's `AllOf(a, b)`.
#[macro_export]
macro_rules! all_of {
    ($($command:expr),* $(,)?) => {
        $crate::edit::AllOf::new(vec![
            $(Box::new($command) as Box<dyn $crate::edit::EditCommand>),*
        ])
    };
}

/// Why an edit was refused; the editor tells the user instead of changing anything.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct EditRejected {
    pub reason: Reason,
    pub message: String,
}

impl EditRejected {
    /// Refused for `reason`, with its name as the message.
    pub fn new(reason: Reason) -> Self {
        Self {
            reason,
            message: format!("{reason:?}"),
        }
    }

    pub fn with_message(reason: Reason, message: impl Into<String>) -> Self {
        Self {
            reason,
            message: message.into(),
        }
    }
}

impl From<Reason> for EditRejected {
    fn from(reason: Reason) -> Self {
        Self::new(reason)
    }
}

/// Kotlin's `EditRejected.Reason`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Reason {
    /// The clip or one of the layers involved is locked.
    LayerLocked,
    LayerNotFound,
    ClipNotFound,
    /// The clip would overlap another clip on its layer.
    Overlap,
    /// A time or index outside what the clip or project allows.
    OutOfRange,
    /// Media of another kind than the edit needs, such as a photo for a missing video.
    WrongKind,
}

/// A refusal for `reason`, as `throw EditRejected(reason)`.
pub(crate) fn rejected<T>(reason: Reason) -> Result<T, EditRejected> {
    Err(EditRejected::new(reason))
}

/// Where a clip goes: an existing layer, or a new layer above the top one.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum LayerTarget {
    Existing(String),
    NewOnTop(String),
}

impl LayerTarget {
    pub fn existing(layer_id: impl Into<String>) -> Self {
        Self::Existing(layer_id.into())
    }

    pub fn new_on_top(layer_id: impl Into<String>) -> Self {
        Self::NewOnTop(layer_id.into())
    }
}

/// Where a command's new ids (of clips, layers, link groups and transitions) come from: random
/// ids in the editor ([`random_id`]), predictable ones in tests. Clones share the source, as a
/// Kotlin lambda passed to several commands would.
#[derive(Clone)]
pub struct NewId(Arc<dyn Fn() -> String + Send + Sync>);

impl NewId {
    /// Random ids ([`random_id`]), the editor's.
    pub fn random() -> Self {
        Self(Arc::new(random_id))
    }

    /// Ids from `source`, one call per id.
    pub fn from_fn(source: impl Fn() -> String + Send + Sync + 'static) -> Self {
        Self(Arc::new(source))
    }

    /// The next id.
    pub fn next(&self) -> String {
        (self.0)()
    }
}

impl Default for NewId {
    fn default() -> Self {
        Self::random()
    }
}

impl fmt::Debug for NewId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NewId")
    }
}

impl Project {
    /// The layer with `layer_id`, or [`Reason::LayerNotFound`].
    pub fn layer(&self, layer_id: &str) -> Result<&Layer, EditRejected> {
        self.layers
            .iter()
            .find(|l| l.id == layer_id)
            .ok_or_else(|| EditRejected::new(Reason::LayerNotFound))
    }

    /// The layer and clip with `clip_id`, or [`Reason::ClipNotFound`].
    pub fn clip_with_layer(&self, clip_id: &str) -> Result<(&Layer, &Clip), EditRejected> {
        self.find_clip(clip_id)
            .ok_or_else(|| EditRejected::new(Reason::ClipNotFound))
    }

    /// The project with every layer with `layer_id` changed by `change`.
    pub fn update_layer(mut self, layer_id: &str, mut change: impl FnMut(Layer) -> Layer) -> Self {
        let layers = std::mem::take(&mut self.layers);
        self.layers = layers
            .into_iter()
            .map(|l| if l.id == layer_id { change(l) } else { l })
            .collect();
        self
    }

    /// [`Project::update_layer`] with a change that may be refused.
    pub fn try_update_layer(
        mut self,
        layer_id: &str,
        mut change: impl FnMut(Layer) -> Result<Layer, EditRejected>,
    ) -> Result<Self, EditRejected> {
        let layers = std::mem::take(&mut self.layers);
        self.layers = layers
            .into_iter()
            .map(|l| if l.id == layer_id { change(l) } else { Ok(l) })
            .collect::<Result<_, _>>()?;
        Ok(self)
    }

    /// Adds an empty layer above the top one when `target` asks for it; returns its id.
    pub(crate) fn resolve_target(
        mut self,
        target: &LayerTarget,
    ) -> Result<(Project, String), EditRejected> {
        match target {
            LayerTarget::Existing(layer_id) => {
                self.layer(layer_id)?.require_unlocked()?;
                Ok((self, layer_id.clone()))
            }
            LayerTarget::NewOnTop(layer_id) => {
                self.layers.push(Layer::new(layer_id.clone()));
                Ok((self, layer_id.clone()))
            }
        }
    }
}

impl Layer {
    /// The layer, or [`Reason::LayerLocked`] when it is locked.
    pub fn require_unlocked(&self) -> Result<&Layer, EditRejected> {
        if self.locked {
            return rejected(Reason::LayerLocked);
        }
        Ok(self)
    }

    /// The layer with `clip` in place of the clip with its id, or added. Clips on a layer are in
    /// time order and never overlap.
    pub fn with_clip(mut self, clip: Clip) -> Result<Layer, EditRejected> {
        if self
            .clips
            .iter()
            .any(|c| c.id != clip.id && c.overlaps(&clip))
        {
            return rejected(Reason::Overlap);
        }
        self.clips.retain(|c| c.id != clip.id);
        self.clips.push(Arc::new(clip));
        self.clips.sort_by_key(|c| c.start_us);
        Ok(self)
    }
}

impl Clip {
    /// Whether the two clips share any time on the timeline.
    pub fn overlaps(&self, other: &Clip) -> bool {
        self.start_us < other.end_us() && other.start_us < self.end_us()
    }
}

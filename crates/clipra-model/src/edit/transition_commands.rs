//! Transition commands (#26). A transition belongs to a cut: the layer and the time where one
//! clip ends and the next begins. After every edit the undo history keeps it there: it follows
//! the two clips when their cut moves and goes when they no longer meet (#218).
//!
//! Ported from the mobile `edit/TransitionCommands.kt`.

use std::collections::HashSet;

use crate::edit::edit_command::{EditCommand, EditRejected, NewId, Reason, rejected};
use crate::project::{Easing, Project, Transition};
use crate::transitions::Transitions;

/// Puts transition `type` on the cut at `cut_time_us` of `layer_id`, replacing the one there, or
/// removes it when `type` is `None` ("None"). The duration is kept between 0.1 and 2 s and within
/// the clips: half of it in each, sharing a clip with the transition on its other cut
/// ([`Project::max_transition_us`]), so setting one can shorten the one beside it.
///
/// Applying it with a `type` that is not a transition panics, as the mobile `require` throws.
#[derive(Clone, Debug)]
pub struct SetTransition {
    pub layer_id: String,
    pub cut_time_us: i64,
    pub r#type: Option<String>,
    pub duration_us: i64,
    pub easing: Easing,
    pub new_id: NewId,
}

impl SetTransition {
    pub fn new(layer_id: impl Into<String>, cut_time_us: i64, r#type: Option<&str>) -> Self {
        Self {
            layer_id: layer_id.into(),
            cut_time_us,
            r#type: r#type.map(str::to_string),
            duration_us: Transitions::DEFAULT_DURATION_US,
            easing: Easing::EaseInOut,
            new_id: NewId::random(),
        }
    }

    /// The command with its new ids from `new_id`.
    pub fn ids(self, new_id: impl Fn() -> String + Send + Sync + 'static) -> Self {
        Self {
            new_id: NewId::from_fn(new_id),
            ..self
        }
    }
}

impl EditCommand for SetTransition {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        project.layer(&self.layer_id)?.require_unlocked()?;
        let Some(cut) = project
            .cuts()
            .into_iter()
            .find(|c| c.layer_id == self.layer_id && c.time_us() == self.cut_time_us)
        else {
            return rejected(Reason::OutOfRange);
        };
        Ok(with_transition(
            project.clone(),
            &CutAt::of(&cut),
            self.r#type.as_deref(),
            self.duration_us,
            self.easing,
            &self.new_id,
        )
        .with_transitions_fitted())
    }
}

/// Puts transition `type` on every cut of the unlocked layers, or removes them all (`None`).
#[derive(Clone, Debug)]
pub struct ApplyTransitionToAll {
    pub r#type: Option<String>,
    pub duration_us: i64,
    pub easing: Easing,
    pub new_id: NewId,
}

impl ApplyTransitionToAll {
    pub fn new(r#type: Option<&str>) -> Self {
        Self {
            r#type: r#type.map(str::to_string),
            duration_us: Transitions::DEFAULT_DURATION_US,
            easing: Easing::EaseInOut,
            new_id: NewId::random(),
        }
    }

    /// The command with its new ids from `new_id`.
    pub fn ids(self, new_id: impl Fn() -> String + Send + Sync + 'static) -> Self {
        Self {
            new_id: NewId::from_fn(new_id),
            ..self
        }
    }
}

impl EditCommand for ApplyTransitionToAll {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        let unlocked: HashSet<&str> = project
            .layers
            .iter()
            .filter(|l| !l.locked)
            .map(|l| l.id.as_str())
            .collect();
        let cuts: Vec<CutAt> = project
            .cuts()
            .iter()
            .filter(|c| unlocked.contains(c.layer_id))
            .map(CutAt::of)
            .collect();
        let mut edited = project.clone();
        for cut in &cuts {
            edited = with_transition(
                edited,
                cut,
                self.r#type.as_deref(),
                self.duration_us,
                self.easing,
                &self.new_id,
            );
        }
        // Fitted once all are placed: each has to see the one beside it.
        Ok(edited.with_transitions_fitted())
    }
}

/// What a transition needs of its cut, held apart from the project it is in.
struct CutAt {
    layer_id: String,
    time_us: i64,
}

impl CutAt {
    fn of(cut: &crate::transitions::Cut<'_>) -> Self {
        Self {
            layer_id: cut.layer_id.to_string(),
            time_us: cut.time_us(),
        }
    }
}

fn with_transition(
    mut project: Project,
    cut: &CutAt,
    r#type: Option<&str>,
    duration_us: i64,
    easing: Easing,
    new_id: &NewId,
) -> Project {
    let on_cut = |t: &Transition| t.layer_id == cut.layer_id && t.cut_time_us == cut.time_us;
    let existing = project.transitions.iter().find(|t| on_cut(t)).cloned();
    project.transitions.retain(|t| !on_cut(t));
    let Some(r#type) = r#type else {
        return project;
    };
    assert!(
        Transitions::is_transition(r#type),
        "Unknown transition {type}"
    );
    let duration = duration_us.clamp(Transitions::MIN_DURATION_US, Transitions::MAX_DURATION_US);
    project.transitions.push(Transition {
        id: existing.map_or_else(|| new_id.next(), |t| t.id),
        layer_id: cut.layer_id.clone(),
        cut_time_us: cut.time_us,
        r#type: r#type.to_string(),
        duration_us: duration,
        easing,
    });
    project
}

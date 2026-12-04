//! The tools: one per feature of the editor, written once against [`Host`] and run in the
//! window or headless. Each takes JSON arguments checked against its schema and answers with
//! JSON text (and a picture for `render_frame`).
//!
//! Every edit goes through [`Call::apply`]: one `EditCommand` (several as one `AllOf`) per call,
//! so one call is one undo step in the editor. Commands that panic on what they are given (an
//! unknown filter, as the mobile `require` throws) are checked before they are made, and caught
//! if one slips through, so a bad argument never takes the window down.

mod captions;
mod catalog;
mod look;
mod output;
mod reframe;
mod session;
mod timeline;

use std::collections::HashSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use clipra_model::{EditCommand, EditRejected, Project, Reason};
use serde_json::{Map, Value, json};

use crate::host::{Host, HostError};
use crate::jobs::{Job, JobState, Jobs};

/// What a tool answers: MCP content blocks, and whether it failed.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolResult {
    pub content: Vec<Value>,
    pub is_error: bool,
}

impl ToolResult {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            content: vec![json!({"type": "text", "text": text.into()})],
            is_error: false,
        }
    }

    /// `value` as indented JSON text.
    pub fn json(value: &Value) -> Self {
        Self::text(serde_json::to_string_pretty(value).unwrap_or_default())
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self {
            is_error: true,
            ..Self::text(message)
        }
    }

    /// Adds a PNG picture after the text.
    pub fn with_png(mut self, png: &[u8]) -> Self {
        self.content.push(json!({
            "type": "image",
            "data": crate::base64::encode(png),
            "mimeType": "image/png",
        }));
        self
    }

    /// Puts `note` first, as text of its own.
    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.content
            .insert(0, json!({"type": "text", "text": note.into()}));
        self
    }

    /// The result of an MCP `tools/call`.
    pub fn to_mcp(&self) -> Value {
        json!({"content": self.content, "isError": self.is_error})
    }

    /// A result sent as [`ToolResult::to_mcp`] (from the window).
    pub fn from_mcp(value: &Value) -> Self {
        Self {
            content: value
                .get("content")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            is_error: value
                .get("isError")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }
    }

    /// The text of the first block (tests, notes).
    pub fn first_text(&self) -> &str {
        self.content
            .first()
            .and_then(|c| c.get("text"))
            .and_then(Value::as_str)
            .unwrap_or_default()
    }
}

/// Why a tool could not do what it was asked, in words the agent can act on.
#[derive(Debug)]
pub struct ToolError(pub String);

impl From<HostError> for ToolError {
    fn from(e: HostError) -> Self {
        Self(e.to_string())
    }
}

impl From<String> for ToolError {
    fn from(message: String) -> Self {
        Self(message)
    }
}

impl From<&str> for ToolError {
    fn from(message: &str) -> Self {
        Self(message.to_string())
    }
}

pub type Outcome = Result<ToolResult, ToolError>;

/// What a tool's arguments do to the editor, for the client's annotations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Reads only.
    Reads,
    /// Edits the project (undoable) or the editor's state.
    Edits,
    /// Removes something that undo does not bring back (a project, a model).
    Destroys,
}

/// A tool of the catalog.
pub struct Tool {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub effect: Effect,
    /// Reaches the network (a model download).
    pub network: bool,
    pub schema: Value,
    pub run: fn(&Call<'_>, &Args<'_>) -> Outcome,
}

/// The catalog, in the order `tools/list` gives it.
pub fn catalog() -> &'static [Tool] {
    static CATALOG: LazyLock<Vec<Tool>> = LazyLock::new(|| {
        let mut tools = session::tools();
        tools.extend(catalog::tools());
        tools.extend(timeline::tools());
        tools.extend(look::tools());
        tools.extend(reframe::tools());
        tools.extend(captions::tools());
        tools.extend(output::tools());
        tools
    });
    &CATALOG
}

pub fn find(name: &str) -> Option<&'static Tool> {
    catalog().iter().find(|t| t.name == name)
}

/// The result of MCP `tools/list`.
pub fn list() -> Value {
    let tools: Vec<Value> = catalog()
        .iter()
        .map(|t| {
            json!({
                "name": t.name,
                "title": t.title,
                "description": t.description,
                "inputSchema": t.schema,
                "annotations": {
                    "title": t.title,
                    "readOnlyHint": t.effect == Effect::Reads,
                    "destructiveHint": t.effect == Effect::Destroys,
                    "openWorldHint": t.network,
                },
            })
        })
        .collect();
    json!({ "tools": tools })
}

/// Runs tool `name` with `arguments` on `host`. Progress goes to `progress` (0 to 1 when known,
/// and a few words); `stop` is set when the agent cancels the call. Never panics.
pub fn call(
    host: &Arc<dyn Host>,
    jobs: &Arc<Jobs>,
    name: &str,
    arguments: Option<&Value>,
    progress: &dyn Fn(Option<f64>, &str),
    stop: &AtomicBool,
) -> ToolResult {
    let Some(tool) = find(name) else {
        return ToolResult::error(format!(
            "There is no tool called {name:?}. The tools are: {}.",
            catalog()
                .iter()
                .map(|t| t.name)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    };
    let empty = Map::new();
    let map = match arguments {
        None | Some(Value::Null) => &empty,
        Some(Value::Object(map)) => map,
        Some(_) => return ToolResult::error("The arguments must be a JSON object."),
    };
    if let Err(e) = check_arguments(&tool.schema, map) {
        return ToolResult::error(format!("{} {}", e.0, usage(tool)));
    }
    let call = Call {
        host,
        jobs,
        progress,
        stop,
    };
    let args = Args { map };
    match catch_unwind(AssertUnwindSafe(|| (tool.run)(&call, &args))) {
        Ok(Ok(result)) => result,
        Ok(Err(e)) => ToolResult::error(e.0),
        Err(panic) => {
            let why = panic
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| panic.downcast_ref::<String>().cloned())
                .unwrap_or_default();
            log::error!("tool {name} stopped on an internal error: {why}");
            ToolResult::error(format!(
                "{name} stopped on an internal error ({why}). The project is unchanged."
            ))
        }
    }
}

/// The argument names a tool takes, for its error messages.
fn usage(tool: &Tool) -> String {
    let names: Vec<&str> = tool.schema["properties"]
        .as_object()
        .map(|p| p.keys().map(String::as_str).collect())
        .unwrap_or_default();
    if names.is_empty() {
        format!("{} takes no arguments.", tool.name)
    } else {
        format!("{} takes: {}.", tool.name, names.join(", "))
    }
}

/// Checks `args` against `schema`: no unknown names, the required ones there, and each of the
/// type its schema gives.
fn check_arguments(schema: &Value, args: &Map<String, Value>) -> Result<(), ToolError> {
    let properties = schema["properties"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    for (name, value) in args {
        let Some(property) = properties.get(name) else {
            return Err(format!("Unknown argument {name:?}.").into());
        };
        if value.is_null() {
            continue;
        }
        let ok = match property.get("type").and_then(Value::as_str) {
            Some("string") => value.is_string(),
            Some("integer") => as_integer(value).is_some(),
            Some("number") => value.is_number(),
            Some("boolean") => value.is_boolean(),
            Some("array") => value.is_array(),
            Some("object") => value.is_object(),
            _ => true,
        };
        if !ok {
            let wanted = property["type"].as_str().unwrap_or("value");
            return Err(format!("{name} must be a{} {wanted}.", article(wanted)).into());
        }
        if let (Some(choices), Some(text)) = (property.get("enum"), value.as_str())
            && let Some(choices) = choices.as_array()
            && !choices.iter().any(|c| c.as_str() == Some(text))
        {
            let names: Vec<&str> = choices.iter().filter_map(Value::as_str).collect();
            return Err(format!("{name} is one of: {}.", names.join(", ")).into());
        }
    }
    for required in schema["required"].as_array().into_iter().flatten() {
        if let Some(name) = required.as_str()
            && args.get(name).is_none_or(Value::is_null)
        {
            return Err(format!("{name} is required.").into());
        }
    }
    Ok(())
}

fn article(word: &str) -> &'static str {
    if word.starts_with(['a', 'e', 'i', 'o', 'u']) {
        "n"
    } else {
        ""
    }
}

/// An integer, also when written as a float with nothing after the point (1.5e6).
fn as_integer(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| {
        value
            .as_f64()
            .filter(|f| f.fract() == 0.0 && f.abs() < 9.0e15)
            .map(|f| f as i64)
    })
}

/// A call's arguments, already checked against the schema.
pub struct Args<'a> {
    map: &'a Map<String, Value>,
}

impl<'a> Args<'a> {
    pub fn value(&self, name: &str) -> Option<&'a Value> {
        self.map.get(name).filter(|v| !v.is_null())
    }

    pub fn has(&self, name: &str) -> bool {
        self.value(name).is_some()
    }

    pub fn opt_str(&self, name: &str) -> Option<&'a str> {
        self.value(name).and_then(Value::as_str)
    }

    pub fn str(&self, name: &str) -> Result<&'a str, ToolError> {
        self.opt_str(name)
            .ok_or_else(|| format!("{name} is required.").into())
    }

    pub fn opt_i64(&self, name: &str) -> Option<i64> {
        self.value(name).and_then(as_integer)
    }

    pub fn i64(&self, name: &str) -> Result<i64, ToolError> {
        self.opt_i64(name)
            .ok_or_else(|| format!("{name} is required.").into())
    }

    pub fn opt_f64(&self, name: &str) -> Option<f64> {
        self.value(name).and_then(Value::as_f64)
    }

    pub fn opt_bool(&self, name: &str) -> Option<bool> {
        self.value(name).and_then(Value::as_bool)
    }

    pub fn bool_or(&self, name: &str, default: bool) -> bool {
        self.opt_bool(name).unwrap_or(default)
    }

    /// A list of strings; `None` when not given.
    pub fn opt_strs(&self, name: &str) -> Result<Option<Vec<String>>, ToolError> {
        let Some(value) = self.value(name) else {
            return Ok(None);
        };
        value
            .as_array()
            .and_then(|items| {
                items
                    .iter()
                    .map(|v| v.as_str().map(str::to_string))
                    .collect::<Option<Vec<_>>>()
            })
            .map(Some)
            .ok_or_else(|| format!("{name} must be a list of strings.").into())
    }

    pub fn strs(&self, name: &str) -> Result<Vec<String>, ToolError> {
        self.opt_strs(name)?
            .ok_or_else(|| format!("{name} is required.").into())
    }

    pub fn object(&self, name: &str) -> Option<&'a Map<String, Value>> {
        self.value(name).and_then(Value::as_object)
    }
}

/// What a tool works with.
pub struct Call<'a> {
    /// Shared, so a job can keep it after the call (to apply what it made).
    pub host: &'a Arc<dyn Host>,
    pub jobs: &'a Arc<Jobs>,
    progress: &'a dyn Fn(Option<f64>, &str),
    pub stop: &'a AtomicBool,
}

/// An edit that went through: the project before and after.
pub struct Edited {
    pub before: Arc<Project>,
    pub after: Arc<Project>,
}

impl Edited {
    /// The clips the edit made.
    pub fn added_clips(&self) -> Vec<String> {
        let before = clip_ids(&self.before);
        clip_order(&self.after)
            .into_iter()
            .filter(|id| !before.contains(id))
            .collect()
    }

    pub fn removed_clips(&self) -> Vec<String> {
        let after = clip_ids(&self.after);
        clip_order(&self.before)
            .into_iter()
            .filter(|id| !after.contains(id))
            .collect()
    }

    /// What changed, as tools answer after an edit.
    pub fn summary(&self) -> Value {
        let mut value = json!({
            "done": true,
            "project_duration_us": self.after.duration_us(),
        });
        let map = value.as_object_mut().expect("an object");
        let added = self.added_clips();
        if !added.is_empty() {
            map.insert("added_clips".into(), json!(added));
        }
        let removed = self.removed_clips();
        if !removed.is_empty() {
            map.insert("removed_clips".into(), json!(removed));
        }
        let layers_before: HashSet<&str> =
            self.before.layers.iter().map(|l| l.id.as_str()).collect();
        let new_layers: Vec<&str> = self
            .after
            .layers
            .iter()
            .map(|l| l.id.as_str())
            .filter(|id| !layers_before.contains(id))
            .collect();
        if !new_layers.is_empty() {
            map.insert("added_layers".into(), json!(new_layers));
        }
        value
    }
}

fn clip_order(project: &Project) -> Vec<String> {
    project
        .layers
        .iter()
        .flat_map(|l| &l.clips)
        .map(|c| c.id.clone())
        .collect()
}

fn clip_ids(project: &Project) -> HashSet<String> {
    clip_order(project).into_iter().collect()
}

/// A command whose panic becomes a refusal: a bad argument never takes the window down.
struct Guarded(Box<dyn EditCommand>);

impl EditCommand for Guarded {
    fn apply(&self, project: &Project) -> Result<Project, EditRejected> {
        catch_unwind(AssertUnwindSafe(|| self.0.apply(project))).unwrap_or_else(|_| {
            Err(EditRejected::with_message(
                Reason::OutOfRange,
                "the edit does not take these values",
            ))
        })
    }
}

/// Applies `command` on `host` with panics turned into refusals: for jobs, which outlive their
/// call.
pub(super) fn apply_on(
    host: &dyn Host,
    command: Box<dyn EditCommand>,
) -> Result<Arc<Project>, HostError> {
    host.apply(Box::new(Guarded(command)))
}

impl Call<'_> {
    /// The open project, or why there is none.
    pub fn project(&self) -> Result<Arc<Project>, ToolError> {
        self.host
            .project()?
            .ok_or_else(|| HostError::NoProject.into())
    }

    /// Applies `command` to the open project as one undo step.
    pub fn apply(&self, command: impl EditCommand + 'static) -> Result<Edited, ToolError> {
        self.apply_boxed(Box::new(command))
    }

    pub fn apply_boxed(&self, command: Box<dyn EditCommand>) -> Result<Edited, ToolError> {
        let before = self.project()?;
        let after = apply_on(self.host.as_ref(), command)?;
        Ok(Edited { before, after })
    }

    /// Applies `command` and answers with what changed.
    pub fn edit(&self, command: impl EditCommand + 'static) -> Outcome {
        let edited = self.apply(command)?;
        Ok(ToolResult::json(&edited.summary()))
    }

    pub fn progress(&self, fraction: Option<f64>, note: &str) {
        (self.progress)(fraction, note);
    }

    /// Waits up to `seconds` for `job`, and answers with its result or where it stands.
    pub fn wait_for(&self, job: &Arc<Job>, seconds: u64) -> ToolResult {
        let state = job.wait(Duration::from_secs(seconds), self.stop, &|p, note| {
            self.progress(p, note)
        });
        let described = job.describe();
        match state {
            JobState::Running { .. } => ToolResult::json(&described).with_note(format!(
                "{} is still running as job {}: job_wait waits for it, job_cancel stops it.",
                job.title, job.id
            )),
            JobState::Failed(why) => ToolResult::error(format!("{} failed: {why}", job.title)),
            JobState::Cancelled => ToolResult::json(&described),
            JobState::Done(_) => ToolResult::json(&described),
        }
    }
}

/// The wait a job tool takes by default, in seconds: under the one-minute tool timeout some
/// clients have.
pub const DEFAULT_WAIT: u64 = 50;
/// The longest a call waits.
pub const MAX_WAIT: u64 = 3600;

/// The `wait_seconds` a job tool was given.
pub fn wait_seconds(args: &Args<'_>) -> u64 {
    args.opt_i64("wait_seconds")
        .map_or(DEFAULT_WAIT, |s| s.clamp(0, MAX_WAIT as i64) as u64)
}

// Schemas.

/// A tool's input schema: `properties`, of which `required` must be given.
pub fn schema(properties: Vec<(&str, Value)>, required: &[&str]) -> Value {
    let properties: Map<String, Value> = properties
        .into_iter()
        .map(|(name, p)| (name.to_string(), p))
        .collect();
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    })
}

pub fn string(description: &str) -> Value {
    json!({"type": "string", "description": description})
}

pub fn integer(description: &str) -> Value {
    json!({"type": "integer", "description": description})
}

/// A time in microseconds.
pub fn time(description: &str) -> Value {
    json!({"type": "integer", "minimum": 0, "description": format!("{description} (microseconds)")})
}

pub fn number(description: &str) -> Value {
    json!({"type": "number", "description": description})
}

pub fn boolean(description: &str) -> Value {
    json!({"type": "boolean", "description": description})
}

pub fn strings(description: &str) -> Value {
    json!({"type": "array", "items": {"type": "string"}, "description": description})
}

pub fn object(description: &str) -> Value {
    json!({"type": "object", "description": description})
}

pub fn one_of(choices: &[&str], description: &str) -> Value {
    json!({"type": "string", "enum": choices, "description": description})
}

pub fn wait_argument() -> Value {
    integer(&format!(
        "How long to wait for the work to finish before answering with where it stands, in \
         seconds (default {DEFAULT_WAIT}, 0 answers at once; the work goes on either way)"
    ))
}

#[cfg(test)]
mod tests;

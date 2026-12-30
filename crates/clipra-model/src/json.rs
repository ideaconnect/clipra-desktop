//! Reads and writes project documents. Every document carries a schema `version`; reading an
//! older document runs the migrations from its version up to [`SCHEMA_VERSION`] on the JSON
//! tree before decoding it. Unknown keys are ignored and new fields need defaults, so adding a
//! field doesn't need a migration; renaming, moving or changing the meaning of one does.
//!
//! The output matches the mobile `ProjectJson` (kotlinx.serialization with `encodeDefaults` and
//! `explicitNulls = false`): every field is written, `null`s are left out.
//!
//! Speeds beyond the app's limits are brought within them while reading (#389), so that nothing
//! past this point meets one.

use std::sync::Arc;

use serde_json::{Map, Value};

use crate::project::Project;

/// The schema version new documents are written with.
pub const SCHEMA_VERSION: i32 = 1;

/// Moves a document from version n to n + 1.
pub type Migration = fn(Map<String, Value>) -> Map<String, Value>;

#[derive(Debug, thiserror::Error)]
pub enum ProjectJsonError {
    /// A document from a newer Clipra than this one.
    #[error("Project schema {0} is newer than {SCHEMA_VERSION}")]
    NewerVersion(i64),
    #[error("not a project document: {0}")]
    Invalid(#[from] serde_json::Error),
    #[error("not a project document: the top level is not an object")]
    NotAnObject,
    /// A `version` below 1: no Clipra ever wrote one.
    #[error("not a project document: schema version {0} does not exist")]
    UnknownVersion(i64),
}

pub struct ProjectJson {
    migrations: Vec<Migration>,
}

impl Default for ProjectJson {
    fn default() -> Self {
        Self::new()
    }
}

impl ProjectJson {
    /// `MIGRATIONS[n - 1]` moves a document from version n to n + 1.
    pub const MIGRATIONS: &'static [Migration] = &[];

    pub fn new() -> Self {
        debug_assert_eq!(1 + Self::MIGRATIONS.len() as i32, SCHEMA_VERSION);
        Self {
            migrations: Self::MIGRATIONS.to_vec(),
        }
    }

    pub fn with_migrations(migrations: Vec<Migration>) -> Self {
        Self { migrations }
    }

    pub fn encode(&self, project: &Project) -> String {
        serde_json::to_string(project).expect("a project always serializes")
    }

    pub fn encode_pretty(&self, project: &Project) -> String {
        serde_json::to_string_pretty(project).expect("a project always serializes")
    }

    pub fn decode(&self, text: &str) -> Result<Project, ProjectJsonError> {
        let Value::Object(mut document) = serde_json::from_str::<Value>(text)? else {
            return Err(ProjectJsonError::NotAnObject);
        };
        let mut version = document.get("version").and_then(Value::as_i64).unwrap_or(1);
        let current = 1 + self.migrations.len() as i64;
        if version > current {
            return Err(ProjectJsonError::NewerVersion(version));
        }
        if version < 1 {
            return Err(ProjectJsonError::UnknownVersion(version));
        }
        while version < current {
            document = (self.migrations[(version - 1) as usize])(document);
            version += 1;
            document.insert("version".into(), Value::from(version));
        }
        let mut project: Project = serde_json::from_value(Value::Object(document))?;
        for clip in project.layers.iter_mut().flat_map(|layer| &mut layer.clips) {
            Arc::make_mut(clip).speed.hold_to_limits();
        }
        Ok(project)
    }
}

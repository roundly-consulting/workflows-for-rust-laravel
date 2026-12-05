use serde_json::{Value, json};

use crate::templates::TemplatePayload;

/// The owner-export schema id.
pub const OWNER_EXPORT_SCHEMA: &str = "roundly.workflows.owner-export/v1";

/// One exported version.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportedVersion {
    /// Its number.
    pub number: i64,
    /// Its status.
    pub status: String,
    /// When it was published.
    pub published_at: Option<String>,
    /// When it was created.
    pub created_at: Option<String>,
    /// When it was deleted.
    pub deleted_at: Option<String>,
    /// Its template.
    pub template: TemplatePayload,
}

impl ExportedVersion {
    /// The PHP twin's `toArray()` shape.
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({
            "number": self.number,
            "status": self.status,
            "published_at": self.published_at,
            "created_at": self.created_at,
            "deleted_at": self.deleted_at,
            "template": self.template.to_value(),
        })
    }
}

/// One exported definition with every version.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportedDefinition {
    /// The key.
    pub key: String,
    /// The name.
    pub name: String,
    /// The subject type key.
    pub subject_type: Option<String>,
    /// The description.
    pub description: Option<String>,
    /// The status.
    pub status: String,
    /// When it was created.
    pub created_at: Option<String>,
    /// When it was deleted.
    pub deleted_at: Option<String>,
    /// Its versions, by number.
    pub versions: Vec<ExportedVersion>,
}

impl ExportedDefinition {
    /// The PHP twin's `toArray()` shape.
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({
            "key": self.key,
            "name": self.name,
            "subject_type": self.subject_type,
            "description": self.description,
            "status": self.status,
            "created_at": self.created_at,
            "deleted_at": self.deleted_at,
            "versions": self.versions.iter().map(ExportedVersion::to_value).collect::<Vec<_>>(),
        })
    }
}

/// One exported run.
#[derive(Debug, Clone, PartialEq)]
pub struct RunSummary {
    /// The instance ulid.
    pub id: String,
    /// The definition key.
    pub definition: Option<String>,
    /// The version number.
    pub version: Option<i64>,
    /// The status.
    pub status: String,
    /// `{type, key}`.
    pub trigger: Value,
    /// `{type, id}` (the subject type key).
    pub subject: Option<Value>,
    /// `{type, id}` (the starter's basename).
    pub started_by: Option<Value>,
    /// The parent instance ulid.
    pub parent: Option<String>,
    /// `{code, node}`.
    pub failure: Option<Value>,
    /// When it was created.
    pub created_at: Option<String>,
    /// When it started.
    pub started_at: Option<String>,
    /// When it ended.
    pub ended_at: Option<String>,
    /// When it was deleted.
    pub deleted_at: Option<String>,
    /// Its step runs.
    pub steps: Vec<Value>,
}

impl RunSummary {
    /// The PHP twin's `toArray()` shape.
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({
            "id": self.id,
            "definition": self.definition,
            "version": self.version,
            "status": self.status,
            "trigger": self.trigger,
            "subject": self.subject,
            "started_by": self.started_by,
            "parent": self.parent,
            "failure": self.failure,
            "created_at": self.created_at,
            "started_at": self.started_at,
            "ended_at": self.ended_at,
            "deleted_at": self.deleted_at,
            "steps": self.steps,
        })
    }
}

/// Everything workflows store for one owner (a data-portability export).
#[derive(Debug, Clone, PartialEq)]
pub struct OwnerExport {
    /// `{type, id}` (the owner's subject type key, else its basename).
    pub owner: Value,
    /// When it was exported.
    pub exported_at: String,
    /// The definitions.
    pub definitions: Vec<ExportedDefinition>,
    /// The runs.
    pub runs: Vec<RunSummary>,
}

impl OwnerExport {
    /// Every version's template.
    #[must_use]
    pub fn templates(&self) -> Vec<&TemplatePayload> {
        self.definitions
            .iter()
            .flat_map(|definition| definition.versions.iter().map(|version| &version.template))
            .collect()
    }

    /// The PHP twin's `toArray()` shape.
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({
            "schema": OWNER_EXPORT_SCHEMA,
            "owner": self.owner,
            "exported_at": self.exported_at,
            "definitions": self.definitions.iter().map(ExportedDefinition::to_value).collect::<Vec<_>>(),
            "runs": self.runs.iter().map(RunSummary::to_value).collect::<Vec<_>>(),
        })
    }
}

/// What a prune deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PruneReport {
    /// Ended instances.
    pub instances: i64,
    /// Expired idempotency keys.
    pub idempotency_keys: i64,
    /// Old dry runs.
    pub dry_runs: i64,
}

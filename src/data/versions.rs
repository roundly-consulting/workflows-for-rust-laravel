use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::{EdgeReference, ReviewFlag, ValidationReport};
use crate::enums::SyncStatus;
use crate::models::{WorkflowDefinition, WorkflowVersion};

/// A node whose definition changed between two versions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeChange {
    /// The node id.
    pub node: String,
    /// Whether its type changed.
    pub type_changed: bool,
    /// The JSON pointers of its changed config.
    pub config_changes: Vec<String>,
    /// Whether its retry block changed.
    pub retry_changed: bool,
    /// Whether its escalations changed.
    pub escalations_changed: bool,
}

impl NodeChange {
    /// `{node, type_changed, config_changes, retry_changed, escalations_changed}`.
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({
            "node": self.node,
            "type_changed": self.type_changed,
            "config_changes": self.config_changes,
            "retry_changed": self.retry_changed,
            "escalations_changed": self.escalations_changed,
        })
    }
}

/// An edge whose outcome label changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EdgeChange {
    /// From.
    pub from: String,
    /// To.
    pub to: String,
    /// The old label.
    pub before: Option<String>,
    /// The new label.
    pub after: Option<String>,
}

impl EdgeChange {
    /// `{from, to, before, after}`.
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({"from": self.from, "to": self.to, "before": self.before, "after": self.after})
    }
}

/// What changed between two versions.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VersionDiff {
    /// The older number.
    pub from: i64,
    /// The newer number.
    pub to: i64,
    /// Whether the graphs are identical.
    pub identical: bool,
    /// Added node ids.
    pub nodes_added: Vec<String>,
    /// Removed node ids.
    pub nodes_removed: Vec<String>,
    /// Changed nodes.
    pub nodes_changed: Vec<NodeChange>,
    /// Nodes whose `ui` moved.
    pub nodes_moved: Vec<String>,
    /// Added edges.
    pub edges_added: Vec<EdgeReference>,
    /// Removed edges.
    pub edges_removed: Vec<EdgeReference>,
    /// Relabelled edges.
    pub edges_relabelled: Vec<EdgeChange>,
    /// Changed trigger pointers.
    pub trigger_changes: Vec<String>,
    /// Changed settings pointers.
    pub settings_changes: Vec<String>,
}

impl VersionDiff {
    /// The PHP twin's `toArray()` shape.
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({
            "from": self.from,
            "to": self.to,
            "identical": self.identical,
            "nodes": {
                "added": self.nodes_added,
                "removed": self.nodes_removed,
                "changed": self.nodes_changed.iter().map(NodeChange::to_value).collect::<Vec<_>>(),
                "moved": self.nodes_moved,
            },
            "edges": {
                "added": self.edges_added.iter().map(EdgeReference::to_value).collect::<Vec<_>>(),
                "removed": self.edges_removed.iter().map(EdgeReference::to_value).collect::<Vec<_>>(),
                "relabelled": self.edges_relabelled.iter().map(EdgeChange::to_value).collect::<Vec<_>>(),
            },
            "trigger": self.trigger_changes,
            "settings": self.settings_changes,
        })
    }
}

/// How many instances sit at one node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeOverlay {
    /// The node id.
    pub node: String,
    /// Running there.
    pub running: i64,
    /// Waiting there.
    pub waiting: i64,
    /// Failed there.
    pub failed: i64,
}

impl NodeOverlay {
    /// `{node, running, waiting, failed}`.
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({"node": self.node, "running": self.running, "waiting": self.waiting, "failed": self.failed})
    }
}

/// Where a version's live instances are (for an editor overlay).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlayReport {
    /// The version number.
    pub version: i64,
    /// Per node, by id.
    pub nodes: Vec<NodeOverlay>,
    /// The total.
    pub total: i64,
}

impl OverlayReport {
    /// The counts at `id`.
    #[must_use]
    pub fn node(&self, id: &str) -> Option<&NodeOverlay> {
        self.nodes.iter().find(|node| node.node == id)
    }

    /// `{version, total, nodes}`.
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({"version": self.version, "total": self.total, "nodes": self.nodes.iter().map(NodeOverlay::to_value).collect::<Vec<_>>()})
    }
}

/// What an import created.
#[derive(Debug, Clone)]
pub struct ImportResult {
    /// The new definition.
    pub definition: WorkflowDefinition,
    /// Its draft.
    pub version: WorkflowVersion,
    /// The references to review before publishing.
    pub flags: Vec<ReviewFlag>,
    /// Template node id → new id.
    pub id_map: BTreeMap<String, String>,
}

/// One synced file.
#[derive(Debug, Clone, PartialEq)]
pub struct SyncedDefinition {
    /// The file name.
    pub file: String,
    /// The definition key.
    pub key: Option<String>,
    /// What happened.
    pub status: SyncStatus,
    /// Whether an unpublished draft was overwritten.
    pub draft_overwritten: bool,
    /// The published version number.
    pub version: Option<i64>,
    /// Why it failed.
    pub message: Option<String>,
    /// The validation report of an invalid graph.
    pub report: Option<ValidationReport>,
}

impl SyncedDefinition {
    pub(crate) fn new(file: &str, key: Option<&str>, status: SyncStatus) -> Self {
        Self {
            file: file.to_owned(),
            key: key.map(str::to_owned),
            status,
            draft_overwritten: false,
            version: None,
            message: None,
            report: None,
        }
    }
}

/// What a sync did.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SyncReport {
    /// Per file.
    pub definitions: Vec<SyncedDefinition>,
    /// The owner's definitions no file names.
    pub untracked: Vec<String>,
    /// Whether it only planned.
    pub dry_run: bool,
}

impl SyncReport {
    /// The files with `status`.
    #[must_use]
    pub fn with(&self, status: SyncStatus) -> Vec<&SyncedDefinition> {
        self.definitions
            .iter()
            .filter(|definition| definition.status == status)
            .collect()
    }

    /// Whether a file was invalid or failed.
    #[must_use]
    pub fn failed(&self) -> bool {
        !self.with(SyncStatus::Invalid).is_empty() || !self.with(SyncStatus::Failed).is_empty()
    }
}

/// Creates a definition (the PHP `CreateDefinitionData`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateDefinition {
    /// The key (`^[a-z0-9][a-z0-9._-]{0,99}$`).
    pub key: String,
    /// The name.
    pub name: String,
    /// The subject type key.
    pub subject_type: Option<String>,
    /// The owner (`None`: app-wide).
    pub owner: Option<package_toolkit_for_rust_laravel::reference::ModelRef>,
    /// The description.
    pub description: Option<String>,
}

impl CreateDefinition {
    /// The definition `key` named `name`.
    #[must_use]
    pub fn new(key: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            name: name.into(),
            subject_type: None,
            owner: None,
            description: None,
        }
    }

    /// On the subject type `key`.
    #[must_use]
    pub fn subject_type(mut self, key: impl Into<String>) -> Self {
        self.subject_type = Some(key.into());
        self
    }

    /// Owned by `owner`.
    #[must_use]
    pub fn owner(mut self, owner: Option<package_toolkit_for_rust_laravel::reference::ModelRef>) -> Self {
        self.owner = owner;
        self
    }

    /// With a description.
    #[must_use]
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }
}

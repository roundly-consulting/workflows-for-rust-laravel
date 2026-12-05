use serde_json::{Map, Value, json};

use crate::models::{StepRun, WorkflowDefinition, WorkflowEscalation, WorkflowInstance, WorkflowVersion, WorkflowWait};
use crate::steps::Outcome;

/// One step type as a builder palette lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct CatalogueEntry {
    /// The key.
    pub key: String,
    /// The label.
    pub label: String,
    /// The description.
    pub description: Option<String>,
    /// The palette category.
    pub category: String,
    /// The config schema.
    pub config_schema: Value,
    /// The output schema.
    pub output_schema: Option<Value>,
    /// Its outcomes (for an empty config).
    pub outcomes: Vec<Outcome>,
    /// Whether it has side effects.
    pub side_effects: bool,
    /// Whether it supports escalations.
    pub escalations: bool,
    /// Whether it can run (its bridge is installed and bound).
    pub available: bool,
    /// The crate that provides it, for bridged types.
    pub package: Option<String>,
}

impl CatalogueEntry {
    /// The PHP twin's `toArray()` shape.
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({
            "key": self.key,
            "label": self.label,
            "description": self.description,
            "category": self.category,
            "config_schema": self.config_schema,
            "output_schema": self.output_schema,
            "outcomes": self.outcomes.iter().map(|outcome| json!({"key": outcome.key, "label": outcome.label, "required": outcome.required})).collect::<Vec<_>>(),
            "side_effects": self.side_effects,
            "escalations": self.escalations,
            "available": self.available,
            "package": self.package,
        })
    }
}

/// The catalogue as a builder loads it: every type plus the shared schema definitions.
#[derive(Debug, Clone, PartialEq)]
pub struct CatalogueExport {
    /// The types, by key.
    pub types: Vec<CatalogueEntry>,
    /// The shared `$defs`.
    pub definitions: Map<String, Value>,
}

impl CatalogueExport {
    /// `{types, definitions}`.
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({
            "types": self.types.iter().map(CatalogueEntry::to_value).collect::<Vec<_>>(),
            "definitions": self.definitions,
        })
    }
}

/// An instance with everything a detail view shows (the PHP `instances()->detail()`).
#[derive(Debug, Clone)]
pub struct InstanceDetail {
    /// The instance.
    pub instance: WorkflowInstance,
    /// Its definition.
    pub definition: Option<WorkflowDefinition>,
    /// Its version.
    pub version: Option<WorkflowVersion>,
    /// Its step runs, oldest first.
    pub step_runs: Vec<StepRun>,
    /// Its pending waits, by due time.
    pub waits: Vec<WorkflowWait>,
    /// Its pending escalations, by due time.
    pub escalations: Vec<WorkflowEscalation>,
}

impl InstanceDetail {
    /// The nodes the instance went through, each visit once, in order.
    #[must_use]
    pub fn path(&self) -> Vec<String> {
        let mut seen = std::collections::HashSet::new();
        self.step_runs
            .iter()
            .filter(|run| seen.insert(format!("{}#{}", run.node_id, run.visit)))
            .map(|run| run.node_id.clone())
            .collect()
    }
}

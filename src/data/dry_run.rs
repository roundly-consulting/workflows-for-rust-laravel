use crate::keys::WorkflowId;
use std::collections::BTreeMap;

use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value, json};

use super::ValidationReport;
use crate::models::WorkflowDefinition;
use crate::subjects::{HostModel, WorkflowSubject};
use crate::time::Timestamp;

/// What a dry run walks (the PHP `DryRunData`).
#[derive(Clone)]
pub struct DryRunData {
    /// The definition.
    pub definition: WorkflowDefinition,
    /// The graph to walk (a draft or a version's).
    pub graph: Value,
    /// The version the graph belongs to.
    pub version_id: Option<WorkflowId>,
    /// A real subject.
    pub subject: Option<HostModel>,
    /// Sample field values for an unsaved subject.
    pub sample: Option<Map<String, Value>>,
    /// The manual input.
    pub input: Map<String, Value>,
    /// The event key of an event trigger.
    pub event: Option<String>,
    /// The trigger payload.
    pub payload: Map<String, Value>,
    /// Node id → the outcome to assume.
    pub assume: BTreeMap<String, String>,
    /// The clock.
    pub at: Option<Timestamp>,
    /// Whether to log it (`None`: `workflows.dry_run.log`).
    pub log: Option<bool>,
    /// Who asked.
    pub requester: Option<ModelRef>,
}

impl std::fmt::Debug for DryRunData {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DryRunData")
            .field("definition", &self.definition.key)
            .field("version_id", &self.version_id)
            .field("subject", &self.subject.as_ref().map(|subject| subject.reference()))
            .field("at", &self.at)
            .finish_non_exhaustive()
    }
}

impl DryRunData {
    /// Walks `graph` of `definition`.
    #[must_use]
    pub fn new(definition: WorkflowDefinition, graph: Value) -> Self {
        Self {
            definition,
            graph,
            version_id: None,
            subject: None,
            sample: None,
            input: Map::new(),
            event: None,
            payload: Map::new(),
            assume: BTreeMap::new(),
            at: None,
            log: None,
            requester: None,
        }
    }

    /// As the version `id`.
    #[must_use]
    pub const fn version(mut self, id: WorkflowId) -> Self {
        self.version_id = Some(id);
        self
    }

    /// On `subject`.
    #[must_use]
    pub fn subject<M: WorkflowSubject + Clone>(mut self, subject: &M) -> Self {
        self.subject = Some(crate::subjects::host(subject.clone()));
        self
    }

    /// On a loaded subject.
    #[must_use]
    pub fn subject_model(mut self, subject: Option<HostModel>) -> Self {
        self.subject = subject;
        self
    }

    /// On an unsaved subject with these field values.
    #[must_use]
    pub fn sample(mut self, sample: Map<String, Value>) -> Self {
        self.sample = Some(sample);
        self
    }

    /// With manual input.
    #[must_use]
    pub fn input(mut self, input: Map<String, Value>) -> Self {
        self.input = input;
        self
    }

    /// As the event `key` with `payload`.
    #[must_use]
    pub fn event(mut self, key: impl Into<String>, payload: Map<String, Value>) -> Self {
        self.event = Some(key.into());
        self.payload = payload;
        self
    }

    /// With a trigger payload.
    #[must_use]
    pub fn payload(mut self, payload: Map<String, Value>) -> Self {
        self.payload = payload;
        self
    }

    /// Assumes `outcome` at `node`.
    #[must_use]
    pub fn assume(mut self, node: impl Into<String>, outcome: impl Into<String>) -> Self {
        self.assume.insert(node.into(), outcome.into());
        self
    }

    /// At `at`.
    #[must_use]
    pub const fn at(mut self, at: Timestamp) -> Self {
        self.at = Some(at);
        self
    }

    /// Logged (or not).
    #[must_use]
    pub const fn log(mut self, log: bool) -> Self {
        self.log = Some(log);
        self
    }

    /// Asked by `user`.
    #[must_use]
    pub fn requester(mut self, user: Option<ModelRef>) -> Self {
        self.requester = user;
        self
    }
}

/// One node a dry run passed.
#[derive(Debug, Clone, PartialEq)]
pub struct DryRunStep {
    /// The node id.
    pub node: String,
    /// Its type.
    pub kind: String,
    /// The outcome it left with.
    pub outcome: Option<String>,
    /// Whether the outcome was assumed.
    pub assumed: bool,
    /// The simulated clock.
    pub at: String,
    /// The resolved config.
    pub input: Map<String, Value>,
}

impl DryRunStep {
    /// `{node, type, outcome, assumed, at, input}`.
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({
            "node": self.node,
            "type": self.kind,
            "outcome": self.outcome,
            "assumed": self.assumed,
            "at": self.at,
            "input": crate::models::stored(self.input.clone()),
        })
    }
}

/// A side effect a dry run would have.
#[derive(Debug, Clone, PartialEq)]
pub struct WouldBeAction {
    /// The node id.
    pub node: String,
    /// Its type (`escalation` for escalations).
    pub kind: String,
    /// `simulated` or `would_run`.
    pub status: String,
    /// What it would do.
    pub description: Option<String>,
    /// Details.
    pub details: Map<String, Value>,
}

impl WouldBeAction {
    /// `{node, type, status, description, details}`.
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({
            "node": self.node,
            "type": self.kind,
            "status": self.status,
            "description": self.description,
            "details": crate::models::stored(self.details.clone()),
        })
    }
}

/// What a dry run found.
#[derive(Debug, Clone, PartialEq)]
pub struct DryRunResult {
    /// Whether the graph is valid.
    pub valid: bool,
    /// Whether it would start.
    pub started: bool,
    /// The nodes passed.
    pub path: Vec<DryRunStep>,
    /// The side effects.
    pub actions: Vec<WouldBeAction>,
    /// The end node it reached.
    pub ended_at: Option<String>,
    /// `end`, `limit`, `invalid` or `not_started`.
    pub ended_by: String,
    /// The validation report.
    pub report: ValidationReport,
    /// Why it stopped early.
    pub reason: Option<String>,
}

impl DryRunResult {
    /// The node ids passed.
    #[must_use]
    pub fn nodes(&self) -> Vec<&str> {
        self.path.iter().map(|step| step.node.as_str()).collect()
    }

    /// The PHP twin's `toArray()` shape.
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({
            "valid": self.valid,
            "started": self.started,
            "reason": self.reason,
            "path": self.path.iter().map(DryRunStep::to_value).collect::<Vec<_>>(),
            "actions": self.actions.iter().map(WouldBeAction::to_value).collect::<Vec<_>>(),
            "ended_at": self.ended_at,
            "ended_by": self.ended_by,
            "report": self.report.to_value(),
        })
    }
}

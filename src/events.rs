//! The package's events, with the PHP twin's names and payloads. Each waits for the commit, as
//! the PHP twin's `ShouldDispatchAfterCommit` events do. `actor` is the instance itself as a
//! `{type, id}` reference (the PHP twin passes the instance model); `run_as` is whose authority
//! it acts with.

use laravel::event::Event;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value};

use crate::data::Actor;
use crate::enums::SignalKind;
use crate::models::{StepRun, WorkflowDefinition, WorkflowInstance, WorkflowVersion, WorkflowWait};

/// The `{type, id}` reference of an instance (an event's `actor`).
#[must_use]
pub fn instance_ref(instance: &WorkflowInstance) -> ModelRef {
    ModelRef::new(<WorkflowInstance as laravel::model::Model>::META.morph, instance.id)
}

/// A definition was retired.
#[derive(Debug, Clone, Event)]
pub struct DefinitionRetired {
    /// The definition.
    pub definition: WorkflowDefinition,
}

/// A draft was saved.
#[derive(Debug, Clone, Event)]
pub struct DraftSaved {
    /// The definition.
    pub definition: WorkflowDefinition,
    /// The draft.
    pub version: WorkflowVersion,
}

/// A version was published.
#[derive(Debug, Clone, Event)]
pub struct VersionPublished {
    /// The definition.
    pub definition: WorkflowDefinition,
    /// The version.
    pub version: WorkflowVersion,
    /// Who published it.
    pub publisher: Option<ModelRef>,
}

/// An escalation's actions failed.
#[derive(Debug, Clone, Event)]
pub struct EscalationFailed {
    /// The instance.
    pub instance: WorkflowInstance,
    /// The escalated attempt.
    pub step_run: StepRun,
    /// The level.
    pub level: i64,
    /// Why.
    pub code: String,
    /// The instance.
    pub actor: ModelRef,
    /// Whose authority.
    pub run_as: Actor,
}

/// An escalation fired.
#[derive(Debug, Clone, Event)]
pub struct EscalationTriggered {
    /// The instance.
    pub instance: WorkflowInstance,
    /// The escalated attempt.
    pub step_run: StepRun,
    /// The level.
    pub level: i64,
    /// Its actions.
    pub actions: Vec<Map<String, Value>>,
    /// The instance.
    pub actor: ModelRef,
    /// Whose authority.
    pub run_as: Actor,
}

/// An instance was cancelled.
#[derive(Debug, Clone, Event)]
pub struct InstanceCancelled {
    /// The instance.
    pub instance: WorkflowInstance,
    /// Why.
    pub reason: Option<String>,
    /// The instance.
    pub actor: ModelRef,
    /// Whose authority.
    pub run_as: Actor,
}

/// An instance completed.
#[derive(Debug, Clone, Event)]
pub struct InstanceCompleted {
    /// The instance.
    pub instance: WorkflowInstance,
    /// The instance.
    pub actor: ModelRef,
    /// Whose authority.
    pub run_as: Actor,
}

/// An instance failed.
#[derive(Debug, Clone, Event)]
pub struct InstanceFailed {
    /// The instance.
    pub instance: WorkflowInstance,
    /// The failure code.
    pub code: String,
    /// The message.
    pub message: String,
    /// The node it failed at.
    pub node: Option<String>,
    /// The instance.
    pub actor: ModelRef,
    /// Whose authority.
    pub run_as: Actor,
    /// Structured details.
    pub details: Option<Map<String, Value>>,
}

/// A waiting step resumed.
#[derive(Debug, Clone, Event)]
pub struct InstanceResumed {
    /// The instance.
    pub instance: WorkflowInstance,
    /// The attempt.
    pub step_run: StepRun,
    /// What woke it.
    pub signal: SignalKind,
    /// The instance.
    pub actor: ModelRef,
    /// Whose authority.
    pub run_as: Actor,
}

/// A failed instance was retried.
#[derive(Debug, Clone, Event)]
pub struct InstanceRetried {
    /// The instance.
    pub instance: WorkflowInstance,
    /// The new attempt.
    pub step_run: StepRun,
    /// The instance.
    pub actor: ModelRef,
    /// Whose authority.
    pub run_as: Actor,
}

/// An instance started.
#[derive(Debug, Clone, Event)]
pub struct InstanceStarted {
    /// The instance.
    pub instance: WorkflowInstance,
    /// The instance.
    pub actor: ModelRef,
    /// Whose authority.
    pub run_as: Actor,
}

/// An instance waits.
#[derive(Debug, Clone, Event)]
pub struct InstanceWaiting {
    /// The instance.
    pub instance: WorkflowInstance,
    /// The waiting attempt.
    pub step_run: StepRun,
    /// What it waits for.
    pub waits: Vec<WorkflowWait>,
    /// The instance.
    pub actor: ModelRef,
    /// Whose authority.
    pub run_as: Actor,
}

/// A step completed.
#[derive(Debug, Clone, Event)]
pub struct StepCompleted {
    /// The instance.
    pub instance: WorkflowInstance,
    /// The attempt.
    pub step_run: StepRun,
    /// The outcome.
    pub outcome: String,
    /// The instance.
    pub actor: ModelRef,
    /// Whose authority.
    pub run_as: Actor,
}

/// A step attempt failed.
#[derive(Debug, Clone, Event)]
pub struct StepFailed {
    /// The instance.
    pub instance: WorkflowInstance,
    /// The attempt.
    pub step_run: StepRun,
    /// The failure code.
    pub code: String,
    /// Whether it is retried.
    pub will_retry: bool,
    /// The instance.
    pub actor: ModelRef,
    /// Whose authority.
    pub run_as: Actor,
    /// Structured details.
    pub details: Option<Map<String, Value>>,
}

/// A step attempt started.
#[derive(Debug, Clone, Event)]
pub struct StepStarted {
    /// The instance.
    pub instance: WorkflowInstance,
    /// The attempt.
    pub step_run: StepRun,
    /// The instance.
    pub actor: ModelRef,
    /// Whose authority.
    pub run_as: Actor,
}

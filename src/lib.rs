//! Workflows for Laravel Rust.

pub mod actions;
mod bridges;
pub mod calendars;
mod commands;
/// The condition interpreter (the PHP `@internal` `Evaluator`), reachable for tests.
#[doc(hidden)]
pub mod conditions;
pub mod config;
mod contract;
pub mod contracts;
pub mod data;
pub mod doctor;
mod engine;
pub mod enums;
mod error;
pub mod events;
pub mod failure;
mod fake;
pub mod graph;
mod handles;
pub mod http;
mod inputs;
pub mod jobs;
mod listeners;
mod manager;
mod messages;
pub mod models;
mod php;
mod provider;
mod registry;
pub mod resources;
pub mod schedule;
pub mod schema;
pub mod steps;
pub mod subjects;
mod support;
pub mod templates;
pub mod testing;
pub mod time;
pub mod values;

#[cfg(feature = "webhooks")]
pub use bridges::webhooks::WebhooksDeliverer;
pub use config::WorkflowsConfig;
pub use contract::WorkflowsApi;
pub use engine::escalations::{EscalationAction, EscalationActions, escalation_actions};
pub use engine::{ExceptionMapper, StepFailure, map_exceptions};
pub use error::{DefinitionLookup, Result, StepTypeProblem, WorkflowsError};
pub use fake::{RecordedOperation, WorkflowsFake};
pub use handles::{
    CalendarsAccessor, CatalogueAccessor, DefinitionHandle, DefinitionsAccessor, DryRunTree, InstancesAccessor,
    OwnersAccessor, PendingDryRun, PendingStart, SchemaAccessor, SubjectHandle, SubjectsAccessor, TriggersAccessor,
    VersionsAccessor, Workflows, workflows,
};
pub use listeners::{EventMappings, MappedEvent, WorkflowEvent};
pub use manager::WorkflowsManager;
pub use provider::WorkflowsServiceProvider;

#[doc(hidden)]
pub use package_toolkit_for_rust_laravel::async_trait;

/// The translation namespace: `workflows::validation.unknown_type`.
pub const NAMESPACE: &str = "workflows";

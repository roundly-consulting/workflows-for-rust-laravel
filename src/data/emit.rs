use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value};

use super::StartResult;
use crate::error::WorkflowsError;
use crate::subjects::{HostModel, WorkflowSubject};

/// A domain event to emit (the PHP `EmitData`).
#[derive(Clone)]
pub struct EmitData {
    /// The dotted event key.
    pub event: String,
    /// The subject it is about.
    pub subject: Option<HostModel>,
    /// The payload.
    pub payload: Map<String, Value>,
    /// The start idempotency key.
    pub idempotency_key: Option<String>,
    /// Who caused it.
    pub user: Option<ModelRef>,
    /// The owner (resolved from the subject when it has one).
    pub owner: Option<ModelRef>,
}

impl std::fmt::Debug for EmitData {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("EmitData")
            .field("event", &self.event)
            .field("subject", &self.subject.as_ref().map(|subject| subject.reference()))
            .field("payload", &self.payload)
            .finish_non_exhaustive()
    }
}

impl EmitData {
    /// The event `event`.
    #[must_use]
    pub fn new(event: impl Into<String>) -> Self {
        Self {
            event: event.into(),
            subject: None,
            payload: Map::new(),
            idempotency_key: None,
            user: None,
            owner: None,
        }
    }

    /// About `subject`.
    #[must_use]
    pub fn subject<M: WorkflowSubject + Clone>(mut self, subject: &M) -> Self {
        self.subject = Some(crate::subjects::host(subject.clone()));
        self
    }

    /// About a loaded subject.
    #[must_use]
    pub fn subject_model(mut self, subject: Option<HostModel>) -> Self {
        self.subject = subject;
        self
    }

    /// With `payload`.
    #[must_use]
    pub fn payload(mut self, payload: Map<String, Value>) -> Self {
        self.payload = payload;
        self
    }

    /// With an idempotency key.
    #[must_use]
    pub fn idempotency_key(mut self, key: impl Into<String>) -> Self {
        self.idempotency_key = Some(key.into());
        self
    }

    /// Caused by `user`.
    #[must_use]
    pub fn user(mut self, user: Option<ModelRef>) -> Self {
        self.user = user;
        self
    }

    /// Of `owner`.
    #[must_use]
    pub fn owner(mut self, owner: Option<ModelRef>) -> Self {
        self.owner = owner;
        self
    }
}

/// A definition an emit could not start.
#[derive(Debug, Clone)]
pub struct EmitFailure {
    /// The definition key.
    pub definition: String,
    /// Why.
    pub error: WorkflowsError,
}

impl EmitFailure {
    /// The error code.
    #[must_use]
    pub fn code(&self) -> &'static str {
        self.error.code()
    }
}

/// What an emit did (the PHP `EmitResult`).
#[derive(Debug, Clone, Default)]
pub struct EmitResult {
    /// The starts (skipped ones included).
    pub started: Vec<StartResult>,
    /// How many waits it resumed.
    pub resumed: i64,
    /// The definitions that could not start.
    pub failed: Vec<EmitFailure>,
}

impl EmitResult {
    /// The starts a trigger condition skipped.
    #[must_use]
    pub fn skipped(&self) -> Vec<&StartResult> {
        self.started.iter().filter(|result| result.was_skipped()).collect()
    }
}

/// An inbound delivery of the webhooks package (the PHP `WebhookDelivery`).
#[derive(Debug, Clone, PartialEq)]
pub struct WebhookDelivery {
    /// The inbound endpoint id.
    pub endpoint: String,
    /// The endpoint's owner.
    pub owner: Option<ModelRef>,
    /// The delivery id.
    pub delivery_id: String,
    /// The JSON payload.
    pub payload: Map<String, Value>,
}

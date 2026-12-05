use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value};

use crate::enums::TriggerType;
use crate::models::{StepRun, WorkflowInstance};
use crate::subjects::{HostModel, WorkflowSubject};

/// What starts an instance (the PHP `StartData`).
#[derive(Clone)]
pub struct StartData {
    /// The definition key.
    pub key: String,
    /// The subject.
    pub subject: Option<HostModel>,
    /// The owner whose definition runs (`None`: app-wide).
    pub owner: Option<ModelRef>,
    /// The manual input.
    pub input: Map<String, Value>,
    /// Who starts it.
    pub by: Option<ModelRef>,
    /// The start idempotency key.
    pub idempotency_key: Option<String>,
    /// How it starts.
    pub trigger: TriggerType,
    /// The trigger payload (event payload, webhook body).
    pub payload: Map<String, Value>,
    /// The parent step (`start_workflow`).
    pub parent: Option<StepRun>,
    /// Whether a form trigger submits the form.
    pub submit_form: bool,
    /// Whether the idempotency key never expires (child starts).
    pub internal_key: bool,
}

impl std::fmt::Debug for StartData {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StartData")
            .field("key", &self.key)
            .field("subject", &self.subject.as_ref().map(|subject| subject.reference()))
            .field("owner", &self.owner)
            .field("trigger", &self.trigger)
            .finish_non_exhaustive()
    }
}

impl StartData {
    /// Starts the definition `key` manually.
    #[must_use]
    pub fn new(key: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            subject: None,
            owner: None,
            input: Map::new(),
            by: None,
            idempotency_key: None,
            trigger: TriggerType::Manual,
            payload: Map::new(),
            parent: None,
            submit_form: false,
            internal_key: false,
        }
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

    /// The owner's definition.
    #[must_use]
    pub fn owner(mut self, owner: Option<ModelRef>) -> Self {
        self.owner = owner;
        self
    }

    /// With `input`.
    #[must_use]
    pub fn input(mut self, input: Map<String, Value>) -> Self {
        self.input = input;
        self
    }

    /// Started by `user`.
    #[must_use]
    pub fn by(mut self, user: Option<ModelRef>) -> Self {
        self.by = user;
        self
    }

    /// With a start idempotency key.
    #[must_use]
    pub fn idempotency_key(mut self, key: impl Into<String>) -> Self {
        self.idempotency_key = Some(key.into());
        self
    }

    /// Submits the trigger's form with the input (the forms bridge).
    #[must_use]
    pub const fn submit_form(mut self, submit: bool) -> Self {
        self.submit_form = submit;
        self
    }

    /// Via `trigger` with `payload`.
    #[must_use]
    pub fn trigger(mut self, trigger: TriggerType, payload: Map<String, Value>) -> Self {
        self.trigger = trigger;
        self.payload = payload;
        self
    }
}

/// What a start did (the PHP `StartResult`).
#[derive(Debug, Clone)]
pub struct StartResult {
    /// The instance (the existing one for a repeated idempotency key).
    pub instance: Option<WorkflowInstance>,
    /// Whether it was created now.
    pub created: bool,
    /// Why it was skipped (`condition_false`).
    pub skipped: Option<String>,
    /// The definition key.
    pub definition: Option<String>,
    /// Why it was refused (`start_rate_exceeded`).
    pub refused: Option<String>,
}

impl StartResult {
    /// Whether it was skipped.
    #[must_use]
    pub const fn was_skipped(&self) -> bool {
        self.skipped.is_some()
    }

    /// Whether it was refused.
    #[must_use]
    pub const fn was_refused(&self) -> bool {
        self.refused.is_some()
    }
}

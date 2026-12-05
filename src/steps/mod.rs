//! Step types: the contract a host implements, what a step returns, the context it runs in and
//! the catalogue of registered types (the PHP `Steps` namespace and `StepCatalogue`).

mod builtin;
mod context;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::{Arc, PoisonError, RwLock};

use package_toolkit_for_rust_laravel::async_trait;
use serde_json::{Map, Value};

pub use self::builtin::{
    BranchStep, ConditionStep, DelayStep, EVENT_KEY, EndStep, LoopStep, SetFieldStep, StartWorkflowStep,
    TransitionStep, TriggerStep, WaitStep, WebhookStep, cron_of, declared_inputs, rule_allowed,
};
pub(crate) use self::builtin::{assert_not_refused, is_event_key};
pub use self::context::StepContext;
#[cfg(feature = "approvals")]
pub(crate) use self::context::resolve_parties;
pub(crate) use self::context::{authorize, capped, unresolved};
use crate::data::{RetryPolicy, SideEffect, Signal, ValidationError};
use crate::enums::{FieldType, SignalKind};
use crate::error::WorkflowsError;
use crate::failure::FailureCode;
use crate::graph::{Graph, Node};
use crate::subjects::SubjectType;
use crate::time::{Duration, Timestamp};

/// An outcome a step type can complete with (an edge label).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// The key (`approved`).
    pub key: String,
    /// The label.
    pub label: String,
    /// Whether an edge for it is required.
    pub required: bool,
}

impl Outcome {
    /// `next`.
    #[must_use]
    pub fn next() -> Self {
        Self {
            key: "next".to_owned(),
            label: crate::messages::get("steps.outcomes.next", &[]),
            required: true,
        }
    }

    /// `key`, labelled from `workflows::steps.outcomes.<key>` (else the key).
    #[must_use]
    pub fn of(key: &str, required: bool) -> Self {
        let line = format!("steps.outcomes.{key}");
        let label = crate::messages::get(&line, &[]);
        let label = if label == format!("workflows::{line}") {
            key.to_owned()
        } else {
            label
        };
        Self {
            key: key.to_owned(),
            label,
            required,
        }
    }

    /// `key` with its own label.
    #[must_use]
    pub fn labelled(key: &str, label: &str, required: bool) -> Self {
        Self {
            key: key.to_owned(),
            label: label.to_owned(),
            required,
        }
    }
}

/// What a waiting step waits for.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WaitSpec {
    /// A timer.
    pub until: Option<Timestamp>,
    /// An event key.
    pub event: Option<String>,
    /// The event match (`subject`, `where`).
    pub matching: Map<String, Value>,
    /// A condition to poll.
    pub condition: Option<Map<String, Value>>,
    /// How often to poll it.
    pub poll: Option<Duration>,
    /// A timeout after.
    pub timeout: Option<Duration>,
    /// A timeout at.
    pub timeout_at: Option<Timestamp>,
    /// The outcome a timeout completes with.
    pub timeout_outcome: String,
    /// Whether the engine resumes it once right away (a probe).
    pub probe: bool,
    /// Extra timers.
    pub timers: Vec<Timestamp>,
}

impl WaitSpec {
    fn base() -> Self {
        Self {
            timeout_outcome: "timed_out".to_owned(),
            ..Self::default()
        }
    }

    /// Wakes at `at`.
    #[must_use]
    pub fn until(at: Timestamp) -> Self {
        Self {
            until: Some(crate::time::second(at)),
            ..Self::base()
        }
    }

    /// Wakes on the event `key`.
    #[must_use]
    pub fn event(key: impl Into<String>, matching: Map<String, Value>) -> Self {
        Self {
            event: Some(key.into()),
            matching,
            ..Self::base()
        }
    }

    /// Wakes when `condition` holds (polled every `poll`, default 15 minutes).
    #[must_use]
    pub fn condition(condition: Map<String, Value>, poll: Option<Duration>) -> Self {
        Self {
            condition: Some(condition),
            poll,
            ..Self::base()
        }
    }

    /// Times out after `after` with `outcome`.
    #[must_use]
    pub fn timeout(mut self, after: Duration, outcome: &str) -> Self {
        self.timeout = Some(after);
        self.timeout_at = None;
        outcome.clone_into(&mut self.timeout_outcome);
        self
    }

    /// Times out at `at` with `outcome`.
    #[must_use]
    pub fn timeout_at(mut self, at: Timestamp, outcome: &str) -> Self {
        self.timeout = None;
        self.timeout_at = Some(crate::time::second(at));
        outcome.clone_into(&mut self.timeout_outcome);
        self
    }

    /// Resumes once right away (the engine re-checks).
    #[must_use]
    pub const fn probe(mut self) -> Self {
        self.probe = true;
        self
    }

    /// Also wakes at `at`.
    #[must_use]
    pub fn also_at(mut self, at: Timestamp) -> Self {
        self.timers.push(crate::time::second(at));
        self
    }
}

/// Complete, wait or fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResultKind {
    /// Done, with an outcome.
    Complete,
    /// Waiting.
    Wait,
    /// Failed.
    Fail,
}

/// What a step returned.
#[derive(Debug, Clone, PartialEq)]
pub struct StepResult {
    /// Complete, wait or fail.
    pub kind: ResultKind,
    /// The outcome (edge label).
    pub outcome: String,
    /// The output (`steps.<id>.output`).
    pub output: Map<String, Value>,
    /// What it waits for.
    pub wait: Option<WaitSpec>,
    /// The failure code.
    pub failure_code: Option<String>,
    /// The failure message.
    pub failure_message: Option<String>,
    /// Side effects a dry run reports.
    pub would_do: Vec<SideEffect>,
    /// The failure's details.
    pub failure_details: Option<Map<String, Value>>,
}

impl StepResult {
    /// Completes with `outcome` and `output`.
    #[must_use]
    pub fn complete(outcome: &str, output: Map<String, Value>) -> Self {
        Self {
            kind: ResultKind::Complete,
            outcome: outcome.to_owned(),
            output,
            wait: None,
            failure_code: None,
            failure_message: None,
            would_do: Vec::new(),
            failure_details: None,
        }
    }

    /// Completes with `next`.
    #[must_use]
    pub fn next() -> Self {
        Self::complete("next", Map::new())
    }

    /// Waits for `spec`.
    #[must_use]
    pub fn wait(spec: WaitSpec, output: Map<String, Value>) -> Self {
        Self {
            kind: ResultKind::Wait,
            wait: Some(spec),
            ..Self::complete("next", output)
        }
    }

    /// Fails permanently.
    ///
    /// # Errors
    ///
    /// [`WorkflowsError::InvalidFailureDetails`] when the details nest too deep.
    pub fn fail(code: &str, message: &str, details: Option<Map<String, Value>>) -> Result<Self, WorkflowsError> {
        Ok(Self {
            kind: ResultKind::Fail,
            failure_code: Some(code.to_owned()),
            failure_message: Some(message.to_owned()),
            failure_details: crate::failure::normalise_details(details)?,
            ..Self::next()
        })
    }

    /// Adds a side effect a dry run reports.
    #[must_use]
    pub fn would_do(mut self, description: impl Into<String>, details: Map<String, Value>) -> Self {
        self.would_do.push(SideEffect {
            description: description.into(),
            details,
        });
        self
    }

    /// Whether it completed.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.kind == ResultKind::Complete
    }

    /// Whether it waits.
    #[must_use]
    pub fn is_wait(&self) -> bool {
        self.kind == ResultKind::Wait
    }

    /// Whether it failed.
    #[must_use]
    pub fn is_fail(&self) -> bool {
        self.kind == ResultKind::Fail
    }
}

/// Why a step stopped (the PHP `StepFailedException`, `RetryableStepException` and any other
/// throwable).
#[derive(Debug)]
pub enum StepError {
    /// A permanent failure.
    Failed {
        /// The code (`FailureCode` value or the host's own).
        code: String,
        /// The message.
        message: String,
        /// Structured details (boxed: they're rare and the error stays small).
        details: Option<Box<Map<String, Value>>>,
    },
    /// A transient failure the retry policy retries.
    Retryable {
        /// The code.
        code: String,
        /// The message.
        message: String,
        /// When to retry at the earliest.
        retry_after: Option<Timestamp>,
        /// Structured details (boxed: they're rare and the error stays small).
        details: Option<Box<Map<String, Value>>>,
    },
    /// A package error.
    Workflows(WorkflowsError),
    /// Anything else (retried as `exception`).
    Other(laravel::Error),
}

impl StepError {
    /// A permanent failure.
    #[must_use]
    pub fn failed(code: impl AsRef<str>, message: impl Into<String>) -> Self {
        Self::Failed {
            code: code.as_ref().to_owned(),
            message: message.into(),
            details: None,
        }
    }

    /// A permanent failure of a known code, with its translated message.
    #[must_use]
    pub fn because(code: FailureCode, replace: &[(&str, String)]) -> Self {
        Self::failed(code.as_str(), code.message(replace))
    }

    /// A retryable failure.
    #[must_use]
    pub fn retryable(code: impl AsRef<str>, message: impl Into<String>, retry_after: Option<Timestamp>) -> Self {
        Self::Retryable {
            code: code.as_ref().to_owned(),
            message: message.into(),
            retry_after,
            details: None,
        }
    }

    /// Attaches details (redacted and capped).
    ///
    /// # Errors
    ///
    /// [`WorkflowsError::InvalidFailureDetails`] when they nest too deep.
    pub fn with_details(self, details: Map<String, Value>) -> Result<Self, WorkflowsError> {
        let normalised = crate::failure::normalise_details(Some(details))?.map(Box::new);
        Ok(match self {
            Self::Failed { code, message, .. } => Self::Failed {
                code,
                message,
                details: normalised,
            },
            Self::Retryable {
                code,
                message,
                retry_after,
                ..
            } => Self::Retryable {
                code,
                message,
                retry_after,
                details: normalised,
            },
            other => other,
        })
    }
}

impl fmt::Display for StepError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Failed { message, .. } | Self::Retryable { message, .. } => formatter.write_str(message),
            Self::Workflows(error) => write!(formatter, "{error}"),
            Self::Other(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for StepError {}

impl From<WorkflowsError> for StepError {
    fn from(error: WorkflowsError) -> Self {
        match error {
            WorkflowsError::Framework(error) => Self::Other(error),
            other => Self::Workflows(other),
        }
    }
}

impl From<laravel::Error> for StepError {
    fn from(error: laravel::Error) -> Self {
        Self::from(WorkflowsError::lift(error))
    }
}

/// A step's return value.
pub type StepOutcome = Result<StepResult, StepError>;

/// What config validation sees: the graph, the node, the subject and owner types and the
/// declared inputs.
#[derive(Debug, Clone)]
pub struct ValidationScope {
    /// The graph.
    pub graph: Arc<Graph>,
    /// The node being validated.
    pub node: Option<Node>,
    /// The subject type.
    pub subject_type: Option<Arc<SubjectType>>,
    /// The owner type.
    pub owner_type: Option<Arc<SubjectType>>,
    /// The owner.
    pub owner: Option<package_toolkit_for_rust_laravel::reference::ModelRef>,
    /// The declared inputs.
    pub inputs: BTreeMap<String, FieldType>,
    /// The definition key.
    pub definition_key: Option<String>,
    ancestors: Arc<RwLock<BTreeMap<String, BTreeSet<String>>>>,
}

impl ValidationScope {
    /// A scope over `graph`.
    #[must_use]
    pub fn new(
        graph: Arc<Graph>,
        subject_type: Option<Arc<SubjectType>>,
        owner_type: Option<Arc<SubjectType>>,
        owner: Option<package_toolkit_for_rust_laravel::reference::ModelRef>,
        inputs: BTreeMap<String, FieldType>,
        definition_key: Option<String>,
    ) -> Self {
        Self {
            graph,
            node: None,
            subject_type,
            owner_type,
            owner,
            inputs,
            definition_key,
            ancestors: Arc::default(),
        }
    }

    /// The scope at `node`.
    #[must_use]
    pub fn for_node(&self, node: &Node) -> Self {
        Self {
            node: Some(node.clone()),
            ..self.clone()
        }
    }

    /// The node id.
    #[must_use]
    pub fn node_id(&self) -> Option<&str> {
        self.node.as_ref().map(|node| node.id.as_str())
    }

    /// Whether `node_id` precedes the current node on some path.
    #[must_use]
    pub fn is_ancestor(&self, node_id: &str) -> bool {
        let Some(node) = &self.node else {
            return false;
        };
        let cached = self
            .ancestors
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&node.id)
            .cloned();
        let ancestors = cached.unwrap_or_else(|| {
            let found = self.graph.ancestors(&node.id);
            self.ancestors
                .write()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(node.id.clone(), found.clone());
            found
        });
        ancestors.contains(node_id)
    }
}

/// A step type (the PHP `StepType`). Implement it for host steps; keys are dotted
/// (`acme.send_invoice`) and registered with `WorkflowsServiceProvider::step(…)`.
#[async_trait]
pub trait StepType: std::any::Any + Send + Sync {
    /// The catalogue key.
    fn key(&self) -> String;

    /// The label.
    fn label(&self) -> String;

    /// The config JSON Schema (the supported keyword subset).
    fn config_schema(&self) -> Value;

    /// Whether it changes anything (side-effect steps are authorized first).
    fn has_side_effects(&self) -> bool;

    /// Runs the step.
    async fn handle(&self, context: &StepContext) -> StepOutcome;

    /// The description.
    fn description(&self) -> Option<String> {
        None
    }

    /// The builder category.
    fn category(&self) -> String {
        "custom".to_owned()
    }

    /// The outcomes for `config`.
    fn outcomes(&self, _config: &Map<String, Value>) -> Vec<Outcome> {
        vec![Outcome::next()]
    }

    /// The output JSON Schema.
    fn output_schema(&self) -> Option<Value> {
        None
    }

    /// The policy ability side effects need.
    fn ability(&self) -> Option<String> {
        None
    }

    /// The ability for this run (default: [`ability`](Self::ability)).
    async fn ability_for(&self, _context: &StepContext) -> Option<String> {
        self.ability()
    }

    /// The type's own retry policy.
    fn retry(&self) -> Option<RetryPolicy> {
        None
    }

    /// Whether escalations may be configured on it.
    fn supports_escalations(&self) -> bool {
        false
    }

    /// Semantic config checks beyond the schema.
    async fn validate_config(&self, _config: &Map<String, Value>, _scope: &ValidationScope) -> Vec<ValidationError> {
        Vec::new()
    }

    /// JSON pointers of owner-specific config values (cleared on template export).
    fn owner_specific_paths(&self) -> Vec<String> {
        Vec::new()
    }

    /// Resumes a waiting step (default: timeouts complete with their outcome, timers with
    /// `next`, anything else fails `resume_unsupported`).
    async fn resume(&self, _context: &StepContext, signal: &Signal) -> StepOutcome {
        match signal.kind {
            SignalKind::Timeout => Ok(StepResult::complete(
                signal.outcome.as_deref().unwrap_or("timed_out"),
                Map::new(),
            )),
            SignalKind::Timer => Ok(StepResult::next()),
            _ => Err(StepError::because(
                FailureCode::ResumeUnsupported,
                &[("type", self.key())],
            )),
        }
    }

    /// What a dry run does instead (`None`: the dry run assumes `next`).
    async fn simulate(&self, _context: &StepContext) -> Option<StepOutcome> {
        None
    }

    /// Cleans up when the instance is cancelled while the step waits.
    async fn cancel(&self, _context: &StepContext) -> laravel::Result<()> {
        Ok(())
    }

    /// Reassigns a waiting step (escalations).
    async fn reassign(&self, _context: &StepContext, _to: &[crate::data::PartyReference]) -> Option<StepOutcome> {
        None
    }

    /// Whether it supports reassignment.
    fn supports_reassign(&self) -> bool {
        false
    }

    /// Whether it runs inside the result transaction.
    fn transactional(&self) -> bool {
        false
    }

    /// Whether its adapter is installed (only `transition` can be missing one).
    async fn available(&self) -> bool {
        true
    }
}

/// The reserved builtin keys.
pub const RESERVED: &[&str] = &[
    "trigger",
    "condition",
    "branch",
    "set_field",
    "transition",
    "delay",
    "wait",
    "loop",
    "start_workflow",
    "end",
    "approval",
    "notify",
    "webhook",
];

/// The packages a builtin key's adapter comes from.
pub const ADAPTERS: &[(&str, &str)] = &[
    ("approval", "approvals-for-rust-laravel"),
    ("notify", "notifications-for-rust-laravel"),
    ("transition", "lifecycle-for-rust-laravel"),
    ("webhook", "webhooks-for-rust-laravel"),
];

/// The registered step types, by key.
#[derive(Clone)]
pub struct StepCatalogue {
    types: Arc<RwLock<Types>>,
    errors: Arc<RwLock<Vec<WorkflowsError>>>,
}

impl fmt::Debug for StepCatalogue {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("StepCatalogue")
            .field("keys", &self.keys())
            .finish()
    }
}

/// The registered types in registration order (the PHP catalogue's array order, which the
/// export and builders list them in).
#[derive(Default)]
struct Types(Vec<(String, Arc<dyn StepType>)>);

impl Types {
    fn insert(&mut self, key: String, step: Arc<dyn StepType>) -> Option<Arc<dyn StepType>> {
        if let Some(slot) = self.0.iter_mut().find(|(existing, _)| *existing == key) {
            return Some(std::mem::replace(&mut slot.1, step));
        }
        self.0.push((key, step));
        None
    }

    fn get(&self, key: &str) -> Option<&Arc<dyn StepType>> {
        self.0
            .iter()
            .find(|(existing, _)| existing == key)
            .map(|(_, step)| step)
    }

    fn remove(&mut self, key: &str) -> Option<Arc<dyn StepType>> {
        let index = self.0.iter().position(|(existing, _)| existing == key)?;
        Some(self.0.remove(index).1)
    }

    fn keys(&self) -> impl Iterator<Item = &String> {
        self.0.iter().map(|(key, _)| key)
    }

    fn values(&self) -> impl Iterator<Item = &Arc<dyn StepType>> {
        self.0.iter().map(|(_, step)| step)
    }
}

impl Default for StepCatalogue {
    fn default() -> Self {
        let catalogue = Self {
            types: Arc::default(),
            errors: Arc::default(),
        };
        let builtins: [Arc<dyn StepType>; 10] = [
            Arc::new(TriggerStep),
            Arc::new(ConditionStep),
            Arc::new(BranchStep),
            Arc::new(SetFieldStep),
            Arc::new(TransitionStep),
            Arc::new(DelayStep),
            Arc::new(WaitStep),
            Arc::new(LoopStep),
            Arc::new(StartWorkflowStep),
            Arc::new(EndStep),
        ];
        for step in builtins {
            catalogue.insert(step);
        }
        catalogue
    }
}

fn valid_host_key(key: &str) -> bool {
    key.len() <= 64
        && key.contains('.')
        && key.split('.').all(|segment| {
            let bytes = segment.as_bytes();
            !bytes.is_empty()
                && bytes[0].is_ascii_lowercase()
                && bytes
                    .iter()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'_')
        })
}

impl StepCatalogue {
    fn insert(&self, step: Arc<dyn StepType>) {
        self.types
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(step.key(), step);
    }

    /// Registers a host step type.
    ///
    /// # Errors
    ///
    /// [`WorkflowsError::InvalidStepType`] for a reserved or malformed key or an unsupported
    /// schema, [`WorkflowsError::DuplicateStepType`] when the key is taken.
    pub fn register(&self, step: Arc<dyn StepType>) -> Result<(), WorkflowsError> {
        self.add(step, false)
    }

    /// Registers a builtin (bridge) step type.
    #[doc(hidden)]
    pub fn register_builtin(&self, step: Arc<dyn StepType>) -> Result<(), WorkflowsError> {
        self.add(step, true)
    }

    fn add(&self, step: Arc<dyn StepType>, builtin: bool) -> Result<(), WorkflowsError> {
        let key = step.key();
        if !builtin && (RESERVED.contains(&key.as_str()) || !valid_host_key(&key)) {
            return Err(WorkflowsError::InvalidStepType {
                key,
                problem: crate::error::StepTypeProblem::Key,
            });
        }
        let existing = self.find(&key);
        if let Some(existing) = existing {
            // The same type again is accepted (the PHP same-class rule); another type is not.
            let (existing, step): (&dyn std::any::Any, &dyn std::any::Any) = (existing.as_ref(), step.as_ref());
            if existing.type_id() == step.type_id() {
                return Ok(());
            }
            return Err(WorkflowsError::DuplicateStepType { key });
        }
        crate::schema::assert_supported(&step.config_schema(), &key)?;
        self.insert(step);
        Ok(())
    }

    pub(crate) fn record(&self, error: WorkflowsError) {
        self.errors.write().unwrap_or_else(PoisonError::into_inner).push(error);
    }

    pub(crate) fn take_errors(&self) -> Vec<WorkflowsError> {
        std::mem::take(&mut *self.errors.write().unwrap_or_else(PoisonError::into_inner))
    }

    /// The type keyed `key`.
    #[must_use]
    pub fn find(&self, key: &str) -> Option<Arc<dyn StepType>> {
        self.types
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(key)
            .cloned()
    }

    /// The type keyed `key`.
    ///
    /// # Errors
    ///
    /// [`WorkflowsError::UnknownStepType`] with a suggestion and the missing adapter package.
    pub async fn get(&self, key: &str) -> Result<Arc<dyn StepType>, WorkflowsError> {
        match self.find(key) {
            Some(step) => Ok(step),
            None => Err(WorkflowsError::UnknownStepType {
                key: key.to_owned(),
                suggestion: crate::support::closest(key, self.keys().iter().map(String::as_str)),
                package: self.missing_adapter(key).await,
            }),
        }
    }

    /// Swaps `key` for `step` (tests); returns the original to restore.
    pub fn swap(&self, key: &str, step: Arc<dyn StepType>) -> Option<Arc<dyn StepType>> {
        self.types
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key.to_owned(), step)
    }

    /// Restores a swapped key.
    pub fn restore(&self, key: &str, original: Option<Arc<dyn StepType>>) {
        let mut types = self.types.write().unwrap_or_else(PoisonError::into_inner);
        match original {
            Some(step) => types.insert(key.to_owned(), step),
            None => types.remove(key),
        };
    }

    /// Whether `key` is registered.
    #[must_use]
    pub fn has(&self, key: &str) -> bool {
        self.find(key).is_some()
    }

    /// Every key, in registration order.
    #[must_use]
    pub fn keys(&self) -> Vec<String> {
        self.types
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .keys()
            .cloned()
            .collect()
    }

    /// Every type, in registration order.
    #[must_use]
    pub fn all(&self) -> Vec<Arc<dyn StepType>> {
        self.types
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .cloned()
            .collect()
    }

    /// The adapter package `key` needs, when it is missing.
    pub async fn missing_adapter(&self, key: &str) -> Option<String> {
        let adapter = || {
            ADAPTERS
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, package)| (*package).to_owned())
        };
        match self.find(key) {
            None => adapter(),
            Some(step) if !step.available().await => adapter(),
            Some(_) => None,
        }
    }
}

/// The current catalogue (the builtins alone outside an app).
pub async fn catalogue() -> StepCatalogue {
    crate::registry::instance::<StepCatalogue>().await
}

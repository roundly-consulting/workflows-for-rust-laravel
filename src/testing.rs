//! Test helpers (the PHP `InteractsWithWorkflows` trait and the Pest expectations): scripted
//! step types, time travel with a wake, and instance assertions.

use std::sync::{Arc, Mutex, PoisonError};

use laravel::foundation::Application;
use package_toolkit_for_rust_laravel::async_trait;
use serde_json::{Map, Value};

use crate::data::{PartyReference, RetryPolicy, Signal, ValidationError, WakeReport};
use crate::enums::InstanceStatus;
use crate::error::{Result, WorkflowsError};
use crate::models::{StepRun, WorkflowInstance};
use crate::steps::{
    Outcome, StepCatalogue, StepContext, StepOutcome, StepResult, StepType, ValidationScope, catalogue,
};

/// What a scripted step type answers.
#[derive(Clone)]
pub enum Scripted {
    /// Completes with this outcome.
    Outcome(String),
    /// Returns this result.
    Result(Box<StepResult>),
    /// Calls this.
    With(Arc<dyn Fn(&StepContext) -> StepOutcome + Send + Sync>),
}

impl std::fmt::Debug for Scripted {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Outcome(outcome) => formatter.debug_tuple("Outcome").field(outcome).finish(),
            Self::Result(_) => formatter.write_str("Result(..)"),
            Self::With(_) => formatter.write_str("With(..)"),
        }
    }
}

impl From<&str> for Scripted {
    fn from(outcome: &str) -> Self {
        Self::Outcome(outcome.to_owned())
    }
}

impl From<StepResult> for Scripted {
    fn from(result: StepResult) -> Self {
        Self::Result(Box::new(result))
    }
}

/// A step type that answers from a script and records its runs; everything else comes from
/// the type it stands in for (the PHP `ScriptedStepType`).
pub struct ScriptedStepType {
    key: String,
    result: Scripted,
    original: Option<Arc<dyn StepType>>,
    outcomes: Vec<String>,
    runs: Mutex<Vec<StepContext>>,
}

impl std::fmt::Debug for ScriptedStepType {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ScriptedStepType")
            .field("key", &self.key)
            .field("result", &self.result)
            .finish_non_exhaustive()
    }
}

impl ScriptedStepType {
    /// A scripted `key` standing in for `original`; `outcomes` when there is no original.
    #[must_use]
    pub fn new(key: &str, result: Scripted, original: Option<Arc<dyn StepType>>, outcomes: Vec<String>) -> Self {
        Self {
            key: key.to_owned(),
            result,
            original,
            outcomes,
            runs: Mutex::new(Vec::new()),
        }
    }

    /// The type it stands in for.
    #[must_use]
    pub fn original(&self) -> Option<Arc<dyn StepType>> {
        self.original.clone()
    }

    /// The contexts it ran with.
    #[must_use]
    pub fn runs(&self) -> Vec<StepContext> {
        self.runs.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

#[async_trait]
impl StepType for ScriptedStepType {
    fn key(&self) -> String {
        self.key.clone()
    }

    fn label(&self) -> String {
        self.original
            .as_ref()
            .map_or_else(|| self.key.clone(), |original| original.label())
    }

    fn description(&self) -> Option<String> {
        self.original.as_ref().and_then(|original| original.description())
    }

    fn category(&self) -> String {
        self.original
            .as_ref()
            .map_or_else(|| "custom".to_owned(), |original| original.category())
    }

    fn config_schema(&self) -> Value {
        self.original.as_ref().map_or_else(
            || serde_json::json!({ "type": "object", "additionalProperties": true }),
            |original| original.config_schema(),
        )
    }

    fn outcomes(&self, config: &Map<String, Value>) -> Vec<Outcome> {
        match &self.original {
            Some(original) => original.outcomes(config),
            None => self
                .outcomes
                .iter()
                .map(|outcome| Outcome::of(outcome, false))
                .collect(),
        }
    }

    fn has_side_effects(&self) -> bool {
        self.original
            .as_ref()
            .is_some_and(|original| original.has_side_effects())
    }

    fn ability(&self) -> Option<String> {
        self.original.as_ref().and_then(|original| original.ability())
    }

    async fn ability_for(&self, context: &StepContext) -> Option<String> {
        match &self.original {
            Some(original) => original.ability_for(context).await,
            None => None,
        }
    }

    fn retry(&self) -> Option<RetryPolicy> {
        self.original.as_ref().and_then(|original| original.retry())
    }

    fn supports_escalations(&self) -> bool {
        self.original
            .as_ref()
            .is_none_or(|original| original.supports_escalations())
    }

    fn supports_reassign(&self) -> bool {
        self.original
            .as_ref()
            .is_none_or(|original| original.supports_reassign())
    }

    async fn reassign(&self, context: &StepContext, to: &[PartyReference]) -> Option<StepOutcome> {
        match &self.original {
            Some(original) => original.reassign(context, to).await,
            None => None,
        }
    }

    async fn validate_config(&self, config: &Map<String, Value>, scope: &ValidationScope) -> Vec<ValidationError> {
        match &self.original {
            Some(original) => original.validate_config(config, scope).await,
            None => Vec::new(),
        }
    }

    fn owner_specific_paths(&self) -> Vec<String> {
        self.original
            .as_ref()
            .map_or_default(|original| original.owner_specific_paths())
    }

    async fn handle(&self, context: &StepContext) -> StepOutcome {
        self.runs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(context.clone());
        match &self.result {
            Scripted::Outcome(outcome) => Ok(StepResult::complete(outcome, Map::new())),
            Scripted::Result(result) => Ok((**result).clone()),
            Scripted::With(script) => script(context),
        }
    }

    async fn resume(&self, context: &StepContext, signal: &Signal) -> StepOutcome {
        match &self.original {
            Some(original) => original.resume(context, signal).await,
            None => Ok(StepResult::complete(
                signal.outcome.as_deref().unwrap_or("next"),
                Map::new(),
            )),
        }
    }
}

/// A faked key, its stand-in and the type it replaced.
type FakedStep = (String, Arc<ScriptedStepType>, Option<Arc<dyn StepType>>);

/// The step types a test scripted; dropping it (or [`restore`](Self::restore)) puts the
/// originals back.
#[derive(Default)]
pub struct FakedSteps {
    catalogue: Option<StepCatalogue>,
    scripted: Vec<FakedStep>,
}

impl std::fmt::Debug for FakedSteps {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let keys: Vec<&str> = self.scripted.iter().map(|(key, _, _)| key.as_str()).collect();
        formatter
            .debug_struct("FakedSteps")
            .field("scripted", &keys)
            .finish_non_exhaustive()
    }
}

impl FakedSteps {
    /// Nothing scripted yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Scripts the step type `key` (the PHP `fakeStep`); `outcomes` are required for a type
    /// that isn't registered.
    ///
    /// # Errors
    ///
    /// [`WorkflowsError::InvalidUsage`] for an unregistered type without outcomes.
    pub async fn fake(
        &mut self,
        key: &str,
        result: impl Into<Scripted>,
        outcomes: Option<Vec<String>>,
    ) -> Result<Arc<ScriptedStepType>> {
        let catalogue = catalogue().await;
        let current = catalogue.find(key);
        let original = self
            .scripted
            .iter()
            .rev()
            .find(|(known, _, _)| known == key)
            .map_or(current, |(_, scripted, _)| scripted.original());
        if original.is_none() && outcomes.is_none() {
            return Err(WorkflowsError::InvalidUsage(format!(
                "The step type [{key}] is not registered: pass the outcomes it can end with."
            )));
        }
        let scripted = Arc::new(ScriptedStepType::new(
            key,
            result.into(),
            original,
            outcomes.unwrap_or_else(|| vec!["next".to_owned()]),
        ));
        let previous = catalogue.swap(key, scripted.clone());
        self.scripted.push((key.to_owned(), scripted.clone(), previous));
        self.catalogue = Some(catalogue);
        Ok(scripted)
    }

    /// Puts the original step types back.
    pub fn restore(&mut self) {
        if let Some(catalogue) = &self.catalogue {
            for (key, _, previous) in self.scripted.drain(..).rev() {
                catalogue.restore(&key, previous);
            }
        }
    }

    fn runs(&self, key: &str) -> Vec<StepContext> {
        self.scripted
            .iter()
            .rev()
            .find(|(known, _, _)| known == key)
            .map_or_default(|(_, scripted, _)| scripted.runs())
    }

    /// Asserts the scripted type `key` ran (`times` times, matching `filter`).
    ///
    /// # Panics
    ///
    /// When it didn't.
    pub fn assert_step_ran(&self, key: &str, times: Option<usize>, filter: Option<&dyn Fn(&StepContext) -> bool>) {
        let count = self
            .runs(key)
            .iter()
            .filter(|context| filter.is_none_or(|filter| filter(context)))
            .count();
        match times {
            Some(times) => assert_eq!(
                count, times,
                "Expected the step type [{key}] to run {times} time(s), it ran {count} time(s)."
            ),
            None => assert!(count > 0, "Expected the step type [{key}] to run, but no run matched."),
        }
    }

    /// Asserts the scripted type `key` didn't run.
    ///
    /// # Panics
    ///
    /// When it did.
    pub fn assert_step_not_ran(&self, key: &str) {
        let count = self.runs(key).len();
        assert_eq!(
            count, 0,
            "Expected the step type [{key}] not to run, but it ran {count} time(s)."
        );
    }
}

impl Drop for FakedSteps {
    fn drop(&mut self) {
        self.restore();
    }
}

/// Moves the test clock by `amount`, then wakes the engine (the PHP `travelAndWake`). Queued
/// work runs during the test in the `testing` environment, so nothing more is needed.
///
/// # Errors
///
/// As [`WorkflowsApi::wake`](crate::WorkflowsApi::wake).
pub async fn travel_and_wake(
    app: &Application,
    amount: impl Into<laravel::time::ZonedDateTimeArithmetic>,
) -> Result<WakeReport> {
    app.travel(amount);
    crate::handles::workflows().await.wake(None).await
}

async fn fresh(instance: &WorkflowInstance) -> WorkflowInstance {
    WorkflowInstance::query()
        .filter(WorkflowInstance::id.eq(instance.id))
        .first()
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| instance.clone())
}

/// The instance's path: each node visit once, in order.
pub async fn path(instance: &WorkflowInstance) -> Vec<String> {
    let runs = StepRun::query()
        .filter(StepRun::instance_id.eq(instance.id))
        .order_by(StepRun::id.asc())
        .get()
        .await
        .unwrap_or_default();
    let mut seen = std::collections::HashSet::new();
    runs.into_iter()
        .filter(|run| seen.insert(format!("{}#{}", run.node_id, run.visit)))
        .map(|run| run.node_id)
        .collect()
}

/// Asserts the instance is at `node`.
///
/// # Panics
///
/// When it isn't.
pub async fn assert_instance_at(instance: &WorkflowInstance, node: &str) {
    let current = fresh(instance).await.current_node_id;
    assert_eq!(
        current.as_deref(),
        Some(node),
        "Expected the instance at [{node}], it is at [{}].",
        current.clone().unwrap_or_default()
    );
}

/// Asserts the instance's status.
///
/// # Panics
///
/// When it differs.
pub async fn assert_instance_status(instance: &WorkflowInstance, status: InstanceStatus) {
    let current = fresh(instance).await.status;
    assert_eq!(
        current, status,
        "Expected the instance to be {status}, it is {current}."
    );
}

/// Asserts the instance's path.
///
/// # Panics
///
/// When it differs.
pub async fn assert_path(instance: &WorkflowInstance, expected: &[&str]) {
    assert_eq!(path(instance).await, expected);
}

/// Asserts the instance is waiting at `node` (the Pest `toBeWaitingAt`).
///
/// # Panics
///
/// When it isn't.
pub async fn assert_waiting_at(instance: &WorkflowInstance, node: &str) {
    let current = fresh(instance).await;
    assert_eq!(
        current.status,
        InstanceStatus::Waiting,
        "Expected the instance to be waiting, it is {}.",
        current.status
    );
    assert_eq!(
        current.current_node_id.as_deref(),
        Some(node),
        "Expected the instance waiting at [{node}], it is at [{}].",
        current.current_node_id.clone().unwrap_or_default()
    );
}

/// Asserts the instance completed via `expected` (the Pest `toHaveCompletedVia`).
///
/// # Panics
///
/// When it didn't.
pub async fn assert_completed_via(instance: &WorkflowInstance, expected: &[&str]) {
    let current = fresh(instance).await;
    assert_eq!(
        current.status,
        InstanceStatus::Completed,
        "Expected the instance to be completed, it is {}.",
        current.status
    );
    assert_eq!(path(&current).await, expected);
}

/// Asserts the instance failed with `code` (and `details`) (the Pest `toHaveFailedWith`).
///
/// # Panics
///
/// When it didn't.
pub async fn assert_failed_with(instance: &WorkflowInstance, code: &str, details: Option<&Map<String, Value>>) {
    let current = fresh(instance).await;
    assert_eq!(
        current.status,
        InstanceStatus::Failed,
        "Expected the instance to have failed, it is {}.",
        current.status
    );
    assert_eq!(current.failure_code.as_deref(), Some(code));
    if let Some(details) = details {
        assert_eq!(
            current.details().as_ref(),
            Some(details),
            "Expected other failure details."
        );
    }
}

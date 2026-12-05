//! The engine: claims, attempts, results, waits and signals (the PHP `Support\Engine`).

pub(crate) mod advancer;
pub(crate) mod attempts;
pub(crate) mod definitions;
pub(crate) mod escalations;
pub(crate) mod instances;
pub(crate) mod queue;
pub(crate) mod record;
pub(crate) mod run;
pub(crate) mod runtime;
pub(crate) mod signals;
pub(crate) mod waits;
pub(crate) mod webhooks;

use std::sync::{Arc, PoisonError, RwLock};

use serde_json::{Map, Value};

use crate::config::WorkflowsConfig;
use crate::data::RetryPolicy;
use crate::error::WorkflowsError;
use crate::failure::FailureCode;
use crate::graph::{Graph, Node};
use crate::steps::{StepError, StepType};
use crate::time::Timestamp;

/// A failed attempt (the PHP `StepFailure`).
#[derive(Debug, Clone, PartialEq)]
pub struct StepFailure {
    /// The stored code.
    pub code: String,
    /// The message.
    pub message: String,
    /// Whether the retry policy retries it.
    pub retryable: bool,
    /// When to retry at the earliest.
    pub retry_after: Option<Timestamp>,
    /// Structured details.
    pub details: Option<Map<String, Value>>,
}

impl StepFailure {
    /// A permanent failure.
    #[must_use]
    pub fn permanent(code: impl AsRef<str>, message: impl Into<String>, details: Option<Map<String, Value>>) -> Self {
        Self {
            code: code.as_ref().to_owned(),
            message: message.into(),
            retryable: false,
            retry_after: None,
            details,
        }
    }

    /// A transient failure.
    #[must_use]
    pub fn transient(
        code: impl AsRef<str>,
        message: impl Into<String>,
        retry_after: Option<Timestamp>,
        details: Option<Map<String, Value>>,
    ) -> Self {
        Self {
            code: code.as_ref().to_owned(),
            message: message.into(),
            retryable: true,
            retry_after,
            details,
        }
    }

    /// A permanent failure with a translated reason.
    #[must_use]
    pub fn because(code: FailureCode, replace: &[(&str, String)]) -> Self {
        Self::permanent(code.as_str(), code.message(replace), None)
    }
}

/// Maps a framework error a bridge knows to a step failure.
pub type ExceptionMapper = Arc<dyn Fn(&laravel::Error) -> Option<StepFailure> + Send + Sync>;

/// The mappers the engine asks before its own mapping (PHP `ExceptionMap`), held by the
/// application's container, so one app's mappers never apply in another.
#[derive(Clone, Default)]
pub(crate) struct ExceptionMappers(Arc<RwLock<Vec<ExceptionMapper>>>);

impl ExceptionMappers {
    /// Adds a mapper (PHP `ExceptionMap::register`).
    pub(crate) fn register(&self, mapper: ExceptionMapper) {
        self.0.write().unwrap_or_else(PoisonError::into_inner).push(mapper);
    }

    fn find(&self, error: &laravel::Error) -> Option<StepFailure> {
        let mappers = self.0.read().unwrap_or_else(PoisonError::into_inner).clone();
        mappers.iter().find_map(|mapper| mapper(error))
    }
}

/// What a step error records as (PHP `ExceptionMap::map`).
pub(crate) async fn map(error: StepError) -> StepFailure {
    map_with(&crate::registry::instance::<ExceptionMappers>().await, error)
}

fn map_with(mappers: &ExceptionMappers, error: StepError) -> StepFailure {
    match error {
        StepError::Failed { code, message, details } => StepFailure::permanent(code, message, details.map(|d| *d)),
        StepError::Retryable {
            code,
            message,
            retry_after,
            details,
        } => StepFailure::transient(code, message, retry_after.map(crate::time::second), details.map(|d| *d)),
        StepError::Workflows(error) => map_workflows(mappers, error),
        StepError::Other(error) => {
            if let Some(failure) = mappers.find(&error) {
                return failure;
            }
            match error.downcast_ref::<WorkflowsError>().cloned() {
                Some(workflows) => map_workflows(mappers, workflows),
                None => StepFailure::transient(FailureCode::Exception.as_str(), error.to_string(), None, None),
            }
        }
    }
}

fn map_workflows(mappers: &ExceptionMappers, error: WorkflowsError) -> StepFailure {
    match error {
        WorkflowsError::StepAuthorizationDenied { .. } => {
            StepFailure::permanent(FailureCode::AuthorizationDenied.as_str(), error.to_string(), None)
        }
        WorkflowsError::BusinessCalendarNeverOpen { .. } => {
            StepFailure::permanent(FailureCode::CalendarNeverOpen.as_str(), error.to_string(), None)
        }
        WorkflowsError::UnknownCalendar { .. } => {
            StepFailure::permanent(FailureCode::CalendarMissing.as_str(), error.to_string(), None)
        }
        WorkflowsError::Framework(error) => map_with(mappers, StepError::Other(error)),
        error => StepFailure::permanent(error.code(), error.to_string(), None),
    }
}

/// Whether a step output may be stored (PHP `Output::valid`).
pub(crate) fn output_valid(output: &Map<String, Value>) -> bool {
    fn plain(value: &Value, depth: usize) -> bool {
        if depth > 32 {
            return false;
        }
        match value {
            Value::Array(items) => items.iter().all(|item| plain(item, depth + 1)),
            Value::Object(map) => map.values().all(|item| plain(item, depth + 1)),
            _ => true,
        }
    }
    if !output.values().all(|value| plain(value, 1)) {
        return false;
    }
    let encoded = crate::support::php_json(&Value::Object(output.clone()), crate::support::PhpJson::ZERO_FRACTION);
    i64::try_from(encoded.len()).is_ok_and(|bytes| bytes <= WorkflowsConfig::current().steps_output_max_bytes.get())
}

/// The retry policy of a node (PHP `RetryPolicies::resolve`).
pub(crate) fn retry_policy(node: &Node, graph: &Graph, step: Option<&Arc<dyn StepType>>) -> RetryPolicy {
    let config = WorkflowsConfig::current();
    let cap = config.retry_max_attempts_cap.get();
    let mut policy = RetryPolicy::new(
        config.retry_max_attempts.get(),
        config.retry_backoff.0.clone(),
        config.retry_jitter,
    );
    if let Some(own) = step.and_then(|step| step.retry()) {
        policy = own;
    }
    if let Some(overlaid) = RetryPolicy::overlay(graph.setting("retry"), &policy, cap) {
        policy = overlaid;
    }
    if let Some(overlaid) = RetryPolicy::overlay(node.retry.clone().map(Value::Object).as_ref(), &policy, cap) {
        policy = overlaid;
    }
    policy.with_cap(cap)
}

/// The delay before `attempt`, with jitter (PHP `RetryPolicies::delay`).
pub(crate) fn retry_delay(policy: &RetryPolicy, attempt: i64) -> i64 {
    let base = policy.delay_before(attempt);
    if policy.jitter <= 0.0 || base == 0 {
        return base;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    let jitter = (base as f64 * policy.jitter * crate::support::random_unit()).floor() as i64;
    base.saturating_add(jitter)
}

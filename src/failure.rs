//! Failure codes and structured failure details (the PHP `FailureCode` and `FailureDetails`).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::config::WorkflowsConfig;
use crate::error::WorkflowsError;
use crate::messages;

macro_rules! codes {
    ($($variant:ident => $value:literal),* $(,)?) => {
        /// The engine's own failure codes (a step may also fail with a code of its own).
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[allow(missing_docs)]
        pub enum FailureCode {
            $(#[serde(rename = $value)] $variant,)*
        }

        impl FailureCode {
            /// Every code.
            pub const ALL: &'static [Self] = &[$(Self::$variant),*];

            /// The stored value.
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $value),*
                }
            }

            /// The code whose value is `value`.
            #[must_use]
            pub fn from_value(value: &str) -> Option<Self> {
                match value {
                    $($value => Some(Self::$variant),)*
                    _ => None,
                }
            }
        }
    };
}

codes! {
    AdapterMissing => "adapter_missing",
    ApprovalCancelled => "approval_cancelled",
    ApprovalClosed => "approval_closed",
    ApprovalMissing => "approval_missing",
    AuthorizationDenied => "authorization_denied",
    CalendarMissing => "calendar_missing",
    CalendarNeverOpen => "calendar_never_open",
    ChildNotStarted => "child_not_started",
    DelayFieldEmpty => "delay_field_empty",
    EndedByGraph => "ended_by_graph",
    EndpointNotAccepting => "endpoint_not_accepting",
    EndpointNotFound => "endpoint_not_found",
    Exception => "exception",
    FieldWriteRefused => "field_write_refused",
    IdempotencyConflict => "idempotency_conflict",
    InvalidApprovalRequest => "invalid_approval_request",
    InvalidEventType => "invalid_event_type",
    InvalidOutput => "invalid_output",
    InvalidValue => "invalid_value",
    LeaseExpired => "lease_expired",
    MissingEdge => "missing_edge",
    MissingOutcomeEdge => "missing_outcome_edge",
    MissingTrigger => "missing_trigger",
    NestingDepthExceeded => "nesting_depth_exceeded",
    NoApprovers => "no_approvers",
    NoResult => "no_result",
    NotificationRefused => "notification_refused",
    OwnerMismatch => "owner_mismatch",
    OwnerPaused => "owner_paused",
    PayloadTooLarge => "payload_too_large",
    ResumeUnsupported => "resume_unsupported",
    RolesUnavailable => "roles_unavailable",
    StartRateExceeded => "start_rate_exceeded",
    StepLimitExceeded => "step_limit_exceeded",
    StepMissing => "step_missing",
    SubjectMissing => "subject_missing",
    TransitionConflict => "transition_conflict",
    TransitionDenied => "transition_denied",
    TransitionUnusable => "transition_unusable",
    UnknownApprovalPreset => "unknown_approval_preset",
    UnknownEscalationAction => "unknown_escalation_action",
    UnknownStepType => "unknown_step_type",
    VersionMissing => "version_missing",
    WorkerTimeout => "worker_timeout",
}

impl std::fmt::Display for FailureCode {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FailureCode {
    /// A stored code as its case (a `code:detail` code by its prefix), `None` for a host code.
    #[must_use]
    pub fn from_stored(stored: &str) -> Option<Self> {
        Self::from_value(stored.split_once(':').map_or(stored, |(code, _)| code))
    }

    /// The detail after the colon (`guard_failed` in `transition_denied:guard_failed`).
    #[must_use]
    pub fn detail(stored: &str) -> Option<&str> {
        stored
            .split_once(':')
            .map(|(_, detail)| detail)
            .filter(|detail| !detail.is_empty())
    }

    /// Whether retrying the instance can help.
    #[must_use]
    pub const fn retryable(self) -> bool {
        matches!(
            self,
            Self::Exception
                | Self::LeaseExpired
                | Self::WorkerTimeout
                | Self::TransitionConflict
                | Self::AdapterMissing
                | Self::CalendarMissing
                | Self::RolesUnavailable
                | Self::AuthorizationDenied
                | Self::NoApprovers
                | Self::DelayFieldEmpty
                | Self::SubjectMissing
                | Self::OwnerMismatch
                | Self::UnknownStepType
                | Self::ChildNotStarted
                | Self::EndpointNotAccepting
                | Self::OwnerPaused
        )
    }

    /// The translated default message (`workflows::failures.<code>`).
    #[must_use]
    pub fn message(self, replace: &[(&str, String)]) -> String {
        messages::get(&format!("failures.{}", self.as_str()), replace)
    }
}

/// The replacement of a redacted value.
pub const REDACTED: &str = "[redacted]";
const MAX_DEPTH: usize = 32;
const SECRET_WORDS: &[&str] = &[
    "password",
    "passwd",
    "pwd",
    "passphrase",
    "secret",
    "secrets",
    "credential",
    "credentials",
    "cookie",
    "cookies",
    "authorization",
    "apikey",
    "apikeys",
    "privatekey",
    "bearer",
    "otp",
    "cvv",
    "cvc",
    "dsn",
];
const KEY_QUALIFIERS: &[&str] = &[
    "api",
    "private",
    "secret",
    "access",
    "signing",
    "encryption",
    "client",
    "master",
    "license",
    "session",
    "auth",
];

/// Normalises a step's failure details: empty → `None`; too deep → refused; secrets redacted;
/// over `WORKFLOWS_FAILURE_DETAILS_MAX_BYTES` → `{"truncated": true, "bytes": n}`.
pub fn normalise_details(details: Option<Map<String, Value>>) -> Result<Option<Map<String, Value>>, WorkflowsError> {
    let Some(details) = details.filter(|details| !details.is_empty()) else {
        return Ok(None);
    };
    assert_plain(&details, "", 0)?;
    let redacted = redact(details);
    let encoded = serde_json::to_string(&Value::Object(redacted.clone())).unwrap_or_default();
    let bytes = encoded.len();
    if i64::try_from(bytes).unwrap_or(i64::MAX) > WorkflowsConfig::current().failure_details_max_bytes.get() {
        let mut truncated = Map::new();
        truncated.insert("truncated".to_owned(), Value::Bool(true));
        truncated.insert("bytes".to_owned(), Value::from(bytes));
        return Ok(Some(truncated));
    }
    Ok(Some(php_round_trip(redacted)))
}

/// Whether a details key names a secret.
#[must_use]
pub fn is_secret(key: &str) -> bool {
    let mut snake = String::with_capacity(key.len() + 4);
    let mut previous: Option<char> = None;
    for character in key.chars() {
        if character.is_ascii_uppercase() && previous.is_some_and(|p| p.is_ascii_lowercase() || p.is_ascii_digit()) {
            snake.push('_');
        }
        snake.push(character);
        previous = Some(character);
    }
    let snake = snake.to_lowercase();
    let words: Vec<&str> = snake
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit()))
        .filter(|word| !word.is_empty())
        .collect();
    let Some(last) = words.last() else {
        return false;
    };
    if words.iter().any(|word| SECRET_WORDS.contains(word)) {
        return true;
    }
    let previous = words.len().checked_sub(2).and_then(|index| words.get(index)).copied();
    match *last {
        "token" | "auth" => true,
        "key" => previous.is_some_and(|word| KEY_QUALIFIERS.contains(&word)),
        "id" => previous == Some("session"),
        _ => false,
    }
}

fn assert_plain(value: &Map<String, Value>, path: &str, depth: usize) -> Result<(), WorkflowsError> {
    if depth >= MAX_DEPTH {
        return Err(WorkflowsError::InvalidFailureDetails {
            path: Some(if path.is_empty() {
                "(root)".to_owned()
            } else {
                path.to_owned()
            }),
        });
    }
    for (key, item) in value {
        let at = if path.is_empty() {
            key.clone()
        } else {
            format!("{path}.{key}")
        };
        assert_value(item, &at, depth)?;
    }
    Ok(())
}

fn assert_value(item: &Value, at: &str, depth: usize) -> Result<(), WorkflowsError> {
    match item {
        Value::Object(map) => assert_plain(map, at, depth + 1),
        Value::Array(list) => {
            if depth + 1 >= MAX_DEPTH {
                return Err(WorkflowsError::InvalidFailureDetails {
                    path: Some(at.to_owned()),
                });
            }
            for (index, entry) in list.iter().enumerate() {
                assert_value(entry, &format!("{at}.{index}"), depth + 1)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn redact(value: Map<String, Value>) -> Map<String, Value> {
    value
        .into_iter()
        .map(|(key, item)| {
            if is_secret(&key) {
                (key, Value::String(REDACTED.to_owned()))
            } else {
                (key, redact_value(item))
            }
        })
        .collect()
}

fn redact_value(item: Value) -> Value {
    match item {
        Value::Object(map) => Value::Object(redact(map)),
        Value::Array(list) => Value::Array(
            list.into_iter()
                .map(|entry| match entry {
                    Value::Object(map) => Value::Object(redact(map)),
                    other => redact_value(other),
                })
                .collect(),
        ),
        other => other,
    }
}

/// What PHP's `json_decode(json_encode(..), true)` makes of a value: an empty object becomes
/// an empty list (a PHP empty array).
pub(crate) fn php_round_trip(map: Map<String, Value>) -> Map<String, Value> {
    map.into_iter().map(|(key, value)| (key, php_value(value))).collect()
}

pub(crate) fn php_value(value: Value) -> Value {
    match value {
        Value::Object(map) if map.is_empty() => Value::Array(Vec::new()),
        Value::Object(map) => Value::Object(php_round_trip(map)),
        Value::Array(list) => Value::Array(list.into_iter().map(php_value).collect()),
        other => other,
    }
}

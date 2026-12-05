use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value, json};

use crate::enums::{ActorMode, SignalKind};
use crate::time::Timestamp;

/// Whose authority a step acts with: the system, or a user on whose behalf it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Actor {
    /// System or on behalf of.
    pub kind: ActorMode,
    /// The user.
    pub user: Option<ModelRef>,
}

impl Actor {
    /// The system (optionally naming the user who started it).
    #[must_use]
    pub const fn system(user: Option<ModelRef>) -> Self {
        Self {
            kind: ActorMode::System,
            user,
        }
    }

    /// On behalf of `user`.
    #[must_use]
    pub const fn on_behalf_of(user: ModelRef) -> Self {
        Self {
            kind: ActorMode::OnBehalfOf,
            user: Some(user),
        }
    }

    /// Whether it is the system.
    #[must_use]
    pub fn is_system(&self) -> bool {
        self.kind == ActorMode::System
    }
}

/// The longest delay one `retry.backoff` item may ask for: 30 days (the graph schema's maximum).
pub const MAX_BACKOFF_SECONDS: i64 = 86_400 * 30;

/// How often and how long apart a step is retried.
#[derive(Debug, Clone, PartialEq)]
pub struct RetryPolicy {
    /// Attempts in total.
    pub max_attempts: i64,
    /// Seconds before attempt 2, 3, … (the last repeats).
    pub backoff: Vec<i64>,
    /// Random spread (0 – 1).
    pub jitter: f64,
}

impl RetryPolicy {
    /// A policy.
    #[must_use]
    pub fn new(max_attempts: i64, backoff: Vec<i64>, jitter: f64) -> Self {
        Self {
            max_attempts,
            backoff,
            jitter,
        }
    }

    /// A graph `retry` block over `base`, capped; `None` when malformed.
    #[must_use]
    pub fn overlay(block: Option<&Value>, base: &Self, cap: i64) -> Option<Self> {
        let block = block?;
        let map = crate::graph::php_object(block)?;
        let attempts = match map.get("max_attempts") {
            None => base.max_attempts,
            Some(value) => value.as_i64()?,
        };
        if attempts < 1 {
            return None;
        }
        let backoff = match map.get("backoff") {
            None => base.backoff.clone(),
            Some(value) if crate::php::is_array(value) => {
                let mut seconds = Vec::new();
                for item in crate::php::map(Some(value)).values() {
                    seconds.push(
                        item.as_i64()
                            .filter(|second| (0..=MAX_BACKOFF_SECONDS).contains(second))?,
                    );
                }
                if seconds.is_empty() {
                    base.backoff.clone()
                } else {
                    seconds
                }
            }
            Some(_) => return None,
        };
        Some(Self::new(attempts.min(cap), backoff, base.jitter))
    }

    /// The delay before `attempt` (2 = the first retry).
    #[must_use]
    pub fn delay_before(&self, attempt: i64) -> i64 {
        if self.backoff.is_empty() {
            return 0;
        }
        let index = usize::try_from((attempt - 2).max(0))
            .unwrap_or(0)
            .min(self.backoff.len() - 1);
        self.backoff.get(index).copied().unwrap_or(0)
    }

    /// The policy with attempts capped.
    #[must_use]
    pub fn with_cap(&self, cap: i64) -> Self {
        Self::new(self.max_attempts.min(cap), self.backoff.clone(), self.jitter)
    }
}

/// What woke a waiting step.
#[derive(Debug, Clone, PartialEq)]
pub struct Signal {
    /// Timer, event, condition, timeout, …
    pub kind: SignalKind,
    /// The event key.
    pub key: Option<String>,
    /// The event payload.
    pub payload: Map<String, Value>,
    /// The outcome a timeout resumes with.
    pub outcome: Option<String>,
    /// The wait that fired.
    pub wait_id: Option<i64>,
}

impl Signal {
    /// A signal of `kind`.
    #[must_use]
    pub fn new(kind: SignalKind) -> Self {
        Self {
            kind,
            key: None,
            payload: Map::new(),
            outcome: None,
            wait_id: None,
        }
    }

    /// As stored in `resume_signal`.
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({
            "kind": self.kind.as_str(),
            "key": self.key,
            "payload": crate::failure::php_value(Value::Object(self.payload.clone())),
            "outcome": self.outcome,
            "wait_id": self.wait_id,
        })
    }

    /// A stored signal, `None` when malformed.
    #[must_use]
    pub fn from_value(stored: Option<&Value>) -> Option<Self> {
        let stored = stored?;
        let kind = stored
            .get("kind")
            .and_then(Value::as_str)
            .and_then(SignalKind::from_value)?;
        Some(Self {
            kind,
            key: stored.get("key").and_then(Value::as_str).map(str::to_owned),
            payload: crate::php::map(stored.get("payload")),
            outcome: stored.get("outcome").and_then(Value::as_str).map(str::to_owned),
            wait_id: stored
                .get("wait_id")
                .and_then(|id| id.as_i64().or_else(|| id.as_str().and_then(|id| id.parse().ok()))),
        })
    }
}

/// A side effect a dry run reports instead of doing.
#[derive(Debug, Clone, PartialEq)]
pub struct SideEffect {
    /// What it would do.
    pub description: String,
    /// Details.
    pub details: Map<String, Value>,
}

/// A party in a step config: a user, a subject field, a role or the starter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PartyReference {
    /// A user by key.
    User(Value),
    /// A party field (`subject.manager`).
    Field(String),
    /// A role resolved by the host.
    Role(String),
    /// Whoever started the instance.
    TriggeredBy,
}

impl PartyReference {
    /// A party from its config payload, `None` when malformed.
    #[must_use]
    pub fn from_value(payload: &Value) -> Option<Self> {
        let kind = payload.get("kind")?.as_str()?;
        let text = |key: &str| {
            payload
                .get(key)
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
        };
        match kind {
            "user" => match payload.get("id") {
                Some(id @ Value::Number(number)) if number.is_i64() => Some(Self::User(id.clone())),
                Some(Value::String(id)) if !id.is_empty() => Some(Self::User(Value::String(id.clone()))),
                _ => None,
            },
            "field" => text("field").map(Self::Field),
            "role" => text("role").map(Self::Role),
            "triggered_by" => Some(Self::TriggeredBy),
            _ => None,
        }
    }

    /// `kind|id|field|role`, as PHP keys a party when comparing lists.
    #[must_use]
    pub fn identity(&self) -> String {
        match self {
            Self::User(id) => format!("user|{}||", crate::php::string(id).unwrap_or_default()),
            Self::Field(field) => format!("field||{field}|"),
            Self::Role(role) => format!("role|||{role}"),
            Self::TriggeredBy => "triggered_by|||".to_owned(),
        }
    }

    /// Every well-formed party of a list payload.
    #[must_use]
    pub fn list(payload: Option<&Value>) -> Vec<Self> {
        payload
            .and_then(Value::as_array)
            .map_or_default(|items| items.iter().filter_map(Self::from_value).collect())
    }
}

/// What a lifecycle transition did.
#[derive(Debug, Clone, PartialEq)]
pub struct TransitionOutcome {
    /// Whether it was applied.
    pub applied: bool,
    /// The denial code.
    pub denied_code: Option<String>,
    /// The denial message.
    pub denied_message: Option<String>,
    /// When a retry may succeed.
    pub retry_after: Option<Timestamp>,
    /// Whether a retry may succeed.
    pub retryable: bool,
}

impl TransitionOutcome {
    /// Applied.
    #[must_use]
    pub const fn applied() -> Self {
        Self {
            applied: true,
            denied_code: None,
            denied_message: None,
            retry_after: None,
            retryable: false,
        }
    }

    /// Denied.
    #[must_use]
    pub fn denied(
        code: impl Into<String>,
        message: impl Into<String>,
        retryable: bool,
        retry_after: Option<Timestamp>,
    ) -> Self {
        Self {
            applied: false,
            denied_code: Some(code.into()),
            denied_message: Some(message.into()),
            retry_after,
            retryable,
        }
    }
}

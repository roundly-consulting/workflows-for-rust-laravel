//! The package's errors (the PHP `WorkflowsException` family): each carries the PHP error code,
//! the HTTP status and a translated message (`workflows::exceptions.*`).

use std::collections::BTreeMap;

use crate::data::ValidationReport;
use crate::messages;

/// Where an unknown definition was looked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefinitionLookup {
    /// By key, without an owner scope.
    Any,
    /// Among one owner's definitions.
    Owned,
    /// Among the app-wide definitions.
    AppWide,
    /// By webhook endpoint (`key` holds the endpoint id).
    Endpoint,
}

/// Why a step type can't be registered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepTypeProblem {
    /// A key outside the rules (host keys need a dot).
    Key,
    /// A config schema keyword outside the supported subset.
    Keyword {
        /// The keyword.
        keyword: String,
        /// Where.
        path: String,
    },
    /// A config schema `pattern` that is not a valid regex.
    Pattern {
        /// Where.
        path: String,
    },
}

/// Everything the package can fail with.
#[derive(Debug, Clone, thiserror::Error, laravel::errors::Status)]
pub enum WorkflowsError {
    /// No such definition.
    #[error("{}", unknown_definition(.key, *.lookup))]
    #[status(404)]
    UnknownDefinition {
        /// The key (or endpoint id).
        key: String,
        /// Where it was looked for.
        lookup: DefinitionLookup,
    },
    /// The key is taken (or held by a soft-deleted definition).
    #[error("{}", line(if *.trashed { "definition_key_trashed" } else { "definition_key_taken" }, &[("key", .key.clone())]))]
    #[status(409)]
    DefinitionKeyTaken {
        /// The key.
        key: String,
        /// Held by a deleted definition.
        trashed: bool,
    },
    /// The definition isn't active.
    #[error("{}", line("definition_not_active", &[("key", .key.clone())]))]
    #[status(409)]
    DefinitionNotActive {
        /// The key.
        key: String,
    },
    /// No draft to publish.
    #[error("{}", line("nothing_to_publish", &[("key", .key.clone())]))]
    #[status(409)]
    NothingToPublish {
        /// The key.
        key: String,
    },
    /// No such version (or none yet).
    #[error("{}", no_version(.key, *.number))]
    #[status(404)]
    NoVersion {
        /// The definition key.
        key: String,
        /// The version number asked for.
        number: Option<i64>,
    },
    /// The graph doesn't validate.
    #[error("{}", invalid_graph(.0))]
    #[status(422)]
    InvalidGraph(Box<ValidationReport>),
    /// A published version was written.
    #[error("{}", line("published_version_immutable", &[("column", .column.clone())]))]
    #[status(409)]
    PublishedVersionImmutable {
        /// The column.
        column: String,
    },
    /// The draft changed under the caller.
    #[error("{}", line("draft_conflict", &[("key", .key.clone())]))]
    #[status(409)]
    DraftConflict {
        /// The definition key.
        key: String,
    },
    /// No such step type.
    #[error("{}", unknown_step_type(.key, .suggestion.as_deref(), .package.as_deref()))]
    #[status(422)]
    UnknownStepType {
        /// The key.
        key: String,
        /// The closest registered key.
        suggestion: Option<String>,
        /// The package the type needs.
        package: Option<String>,
    },
    /// A step type key registered twice.
    #[error("{}", line("duplicate_step_type", &[("key", .key.clone())]))]
    #[status(500)]
    DuplicateStepType {
        /// The key.
        key: String,
    },
    /// A step type that can't be registered.
    #[error("{}", invalid_step_type(.key, .problem))]
    #[status(500)]
    InvalidStepType {
        /// The key.
        key: String,
        /// Why.
        problem: StepTypeProblem,
    },
    /// No such subject type.
    #[error("{}", suggested("unknown_subject_type", "key", .key, .suggestion.as_deref()))]
    #[status(422)]
    UnknownSubjectType {
        /// The key.
        key: String,
        /// The closest registered key.
        suggestion: Option<String>,
    },
    /// A model that isn't a registered subject.
    #[error("{}", line("unregistered_subject_model", &[("model", .model.clone())]))]
    #[status(422)]
    UnregisteredSubjectModel {
        /// The model's morph name.
        model: String,
    },
    /// The subject's type isn't the definition's.
    #[error("{}", line("subject_type_mismatch", &[("expected", .expected.clone()), ("given", .given.clone())]))]
    #[status(422)]
    SubjectTypeMismatch {
        /// The definition's type.
        expected: String,
        /// The subject's.
        given: String,
    },
    /// The subject belongs to another owner (reported as not found).
    #[error("{}", line("subject_owner_mismatch", &[]))]
    #[status(404)]
    SubjectOwnerMismatch,
    /// The definition starts from another trigger.
    #[error("{}", line("trigger_mismatch", &[("key", .key.clone()), ("trigger", .trigger.clone()), ("path", .path.clone())]))]
    #[status(409)]
    TriggerMismatch {
        /// The definition key.
        key: String,
        /// Its trigger type.
        trigger: String,
        /// The path used.
        path: String,
    },
    /// The manual-trigger input doesn't validate.
    #[error("{}", line("invalid_trigger_input", &[]))]
    #[status(422)]
    InvalidTriggerInput {
        /// Field → messages.
        errors: BTreeMap<String, Vec<String>>,
    },
    /// A webhook start without an idempotency key.
    #[error("{}", line("missing_idempotency_key", &[]))]
    #[status(422)]
    MissingIdempotencyKey,
    /// An on-behalf-of definition started without a user.
    #[error("{}", line("missing_triggering_user", &[("key", .key.clone())]))]
    #[status(422)]
    MissingTriggeringUser {
        /// The definition key.
        key: String,
    },
    /// Only failed instances retry.
    #[error("{}", not_retryable(.status.as_deref()))]
    #[status(409)]
    InstanceNotRetryable {
        /// The instance status, `None` when it failed outside a step.
        status: Option<String>,
    },
    /// The instance has ended.
    #[error("{}", line("instance_not_cancellable", &[("status", .status.clone())]))]
    #[status(409)]
    InstanceNotCancellable {
        /// The instance status.
        status: String,
    },
    /// A template that can't be imported.
    #[error("{}", line("invalid_template", &[("reason", .reason.clone())]))]
    #[status(422)]
    InvalidTemplate {
        /// Why.
        reason: String,
    },
    /// Versions of different definitions compared.
    #[error("{}", line("invalid_diff", &[]))]
    #[status(422)]
    InvalidDiff,
    /// A business calendar with no open time.
    #[error("{}", line("calendar_never_open", &[("days", .days.to_string())]))]
    #[status(422)]
    BusinessCalendarNeverOpen {
        /// The search window.
        days: i64,
    },
    /// No such calendar.
    #[error("{}", suggested("unknown_calendar", "calendar", .calendar, .suggestion.as_deref()))]
    #[status(422)]
    UnknownCalendar {
        /// The name.
        calendar: String,
        /// The closest registered name.
        suggestion: Option<String>,
    },
    /// A step's authorization was denied.
    #[error("{}", authorization_denied(.reason.as_deref(), .ability.as_deref(), .node))]
    #[status(403)]
    StepAuthorizationDenied {
        /// The authorizer's reason.
        reason: Option<String>,
        /// The ability checked.
        ability: Option<String>,
        /// The node.
        node: String,
    },
    /// A definition key outside the rules.
    #[error("{}", line("invalid_definition_key", &[("key", .key.clone())]))]
    #[status(422)]
    InvalidDefinitionKey {
        /// The key.
        key: String,
    },
    /// A subject-typed definition started without a subject.
    #[error("{}", line("definition_needs_subject", &[("key", .key.clone())]))]
    #[status(422)]
    DefinitionNeedsSubject {
        /// The definition key.
        key: String,
    },
    /// An event key that can't be emitted.
    #[error("{}", line("invalid_event_key", &[("key", .key.clone())]))]
    #[status(422)]
    InvalidEventKey {
        /// The key.
        key: String,
    },
    /// The endpoint and the definition have different owners.
    #[error("{}", line("endpoint_owner_mismatch", &[]))]
    #[status(404)]
    EndpointOwnerMismatch,
    /// The owner is paused.
    #[error("{}", line("owner_paused", &[("key", .key.clone())]))]
    #[status(423)]
    OwnerPaused {
        /// The definition key.
        key: String,
    },
    /// Failure details that are not plain JSON (`path`), or not an object (`None`).
    #[error("{}", invalid_failure_details(.path.as_deref()))]
    #[status(500)]
    InvalidFailureDetails {
        /// Where.
        path: Option<String>,
    },
    /// The configuration is invalid.
    #[error("{0}")]
    #[status(500)]
    InvalidConfiguration(String),
    /// The API was used wrongly.
    #[error("{0}")]
    #[status(500)]
    InvalidUsage(String),
    /// A database or framework failure.
    #[error("{0}")]
    Framework(laravel::Error),
}

impl From<laravel::Error> for WorkflowsError {
    fn from(error: laravel::Error) -> Self {
        Self::lift(error)
    }
}

impl From<package_toolkit_for_rust_laravel::config::ConfigError> for WorkflowsError {
    fn from(error: package_toolkit_for_rust_laravel::config::ConfigError) -> Self {
        Self::InvalidConfiguration(error.to_string())
    }
}

impl WorkflowsError {
    /// The error as it is, when a framework error wraps one.
    #[must_use]
    pub fn lift(error: laravel::Error) -> Self {
        error.downcast_ref::<Self>().cloned().unwrap_or(Self::Framework(error))
    }

    /// The PHP twin's stable error code (`unknown_definition`, `draft_conflict`, …).
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::UnknownDefinition { .. } => "unknown_definition",
            Self::DefinitionKeyTaken { trashed: true, .. } => "definition_key_trashed",
            Self::DefinitionKeyTaken { .. } => "definition_key_taken",
            Self::DefinitionNotActive { .. } => "definition_not_active",
            Self::NothingToPublish { .. } => "nothing_to_publish",
            Self::NoVersion { .. } => "no_version",
            Self::InvalidGraph(_) => "invalid_graph",
            Self::PublishedVersionImmutable { .. } => "published_version_immutable",
            Self::DraftConflict { .. } => "draft_conflict",
            Self::UnknownStepType { .. } => "unknown_step_type",
            Self::DuplicateStepType { .. } => "duplicate_step_type",
            Self::InvalidStepType { problem, .. } => match problem {
                StepTypeProblem::Key => "invalid_step_key",
                StepTypeProblem::Keyword { .. } => "unsupported_schema_keyword",
                StepTypeProblem::Pattern { .. } => "invalid_schema_pattern",
            },
            Self::UnknownSubjectType { .. } => "unknown_subject_type",
            Self::UnregisteredSubjectModel { .. } => "unregistered_subject_model",
            Self::SubjectTypeMismatch { .. } => "subject_type_mismatch",
            Self::SubjectOwnerMismatch => "subject_owner_mismatch",
            Self::TriggerMismatch { .. } => "trigger_mismatch",
            Self::InvalidTriggerInput { .. } => "invalid_trigger_input",
            Self::MissingIdempotencyKey => "missing_idempotency_key",
            Self::MissingTriggeringUser { .. } => "missing_triggering_user",
            Self::InstanceNotRetryable { .. } => "instance_not_retryable",
            Self::InstanceNotCancellable { .. } => "instance_not_cancellable",
            Self::InvalidTemplate { .. } => "invalid_template",
            Self::InvalidDiff => "invalid_diff",
            Self::BusinessCalendarNeverOpen { .. } => "calendar_never_open",
            Self::UnknownCalendar { .. } => "unknown_calendar",
            Self::StepAuthorizationDenied { .. } => "authorization_denied",
            Self::InvalidDefinitionKey { .. } => "invalid_definition_key",
            Self::DefinitionNeedsSubject { .. } => "definition_needs_subject",
            Self::InvalidEventKey { .. } => "invalid_event_key",
            Self::EndpointOwnerMismatch => "owner_mismatch",
            Self::OwnerPaused { .. } => "owner_paused",
            Self::InvalidFailureDetails { .. } => "invalid_failure_details",
            Self::InvalidConfiguration(_) => "invalid_configuration",
            Self::InvalidUsage(_) => "invalid_usage",
            Self::Framework(_) => "framework",
        }
    }

    /// The HTTP status.
    #[must_use]
    pub const fn status(&self) -> u16 {
        match self {
            Self::UnknownDefinition { .. }
            | Self::NoVersion { .. }
            | Self::SubjectOwnerMismatch
            | Self::EndpointOwnerMismatch => 404,
            Self::DefinitionKeyTaken { .. }
            | Self::DefinitionNotActive { .. }
            | Self::NothingToPublish { .. }
            | Self::PublishedVersionImmutable { .. }
            | Self::DraftConflict { .. }
            | Self::TriggerMismatch { .. }
            | Self::InstanceNotRetryable { .. }
            | Self::InstanceNotCancellable { .. } => 409,
            Self::StepAuthorizationDenied { .. } => 403,
            Self::OwnerPaused { .. } => 423,
            Self::DuplicateStepType { .. }
            | Self::InvalidStepType { .. }
            | Self::InvalidFailureDetails { .. }
            | Self::InvalidConfiguration(_)
            | Self::InvalidUsage(_)
            | Self::Framework(_) => 500,
            _ => 422,
        }
    }

    /// The log context: the code plus the key, node or instance the error names.
    #[must_use]
    pub fn context(&self) -> BTreeMap<String, String> {
        let mut context = BTreeMap::from([("code".to_owned(), self.code().to_owned())]);
        let key = match self {
            Self::UnknownDefinition { key, lookup } if *lookup != DefinitionLookup::Endpoint => Some(key),
            Self::DefinitionKeyTaken { key, .. }
            | Self::DefinitionNotActive { key }
            | Self::NothingToPublish { key }
            | Self::NoVersion { key, .. }
            | Self::DraftConflict { key }
            | Self::UnknownStepType { key, .. }
            | Self::DuplicateStepType { key }
            | Self::InvalidStepType { key, .. }
            | Self::UnknownSubjectType { key, .. }
            | Self::TriggerMismatch { key, .. }
            | Self::MissingTriggeringUser { key }
            | Self::InvalidDefinitionKey { key }
            | Self::DefinitionNeedsSubject { key }
            | Self::InvalidEventKey { key }
            | Self::OwnerPaused { key } => Some(key),
            _ => None,
        };
        if let Some(key) = key {
            context.insert("key".to_owned(), key.clone());
        }
        if let Self::StepAuthorizationDenied {
            reason: None,
            ability: None,
            node,
        } = self
        {
            context.insert("node".to_owned(), node.clone());
        }
        context
    }

    /// The field errors of an invalid trigger input.
    #[must_use]
    pub fn field_errors(&self) -> Option<&BTreeMap<String, Vec<String>>> {
        match self {
            Self::InvalidTriggerInput { errors } => Some(errors),
            _ => None,
        }
    }

    /// The validation report of an invalid graph.
    #[must_use]
    pub fn validation_report(&self) -> Option<&ValidationReport> {
        match self {
            Self::InvalidGraph(report) => Some(report),
            _ => None,
        }
    }

    pub(crate) fn usage(message: impl Into<String>) -> Self {
        Self::InvalidUsage(message.into())
    }

    pub(crate) fn unknown_definition(key: impl Into<String>, lookup: DefinitionLookup) -> Self {
        Self::UnknownDefinition {
            key: key.into(),
            lookup,
        }
    }
}

fn line(key: &str, replace: &[(&str, String)]) -> String {
    messages::get(&format!("exceptions.{key}"), replace)
}

fn unknown_definition(key: &str, lookup: DefinitionLookup) -> String {
    match lookup {
        DefinitionLookup::Any => line("unknown_definition", &[("key", key.to_owned())]),
        DefinitionLookup::Owned => line("unknown_definition_owned", &[("key", key.to_owned())]),
        DefinitionLookup::AppWide => line("unknown_definition_app_wide", &[("key", key.to_owned())]),
        DefinitionLookup::Endpoint => line("unknown_definition_endpoint", &[("endpoint", key.to_owned())]),
    }
}

fn no_version(key: &str, number: Option<i64>) -> String {
    match number {
        Some(number) => line("no_version", &[("key", key.to_owned()), ("number", number.to_string())]),
        None => line("no_version_yet", &[("key", key.to_owned())]),
    }
}

fn unknown_step_type(key: &str, suggestion: Option<&str>, package: Option<&str>) -> String {
    if let Some(package) = package {
        return line(
            "unknown_step_type_package",
            &[("key", key.to_owned()), ("package", package.to_owned())],
        );
    }
    suggested("unknown_step_type", "key", key, suggestion)
}

fn suggested(code: &str, name: &str, value: &str, suggestion: Option<&str>) -> String {
    match suggestion {
        Some(suggestion) => line(
            &format!("{code}_suggest"),
            &[(name, value.to_owned()), ("suggestion", suggestion.to_owned())],
        ),
        None => line(code, &[(name, value.to_owned())]),
    }
}

fn invalid_step_type(key: &str, problem: &StepTypeProblem) -> String {
    match problem {
        StepTypeProblem::Key => line("invalid_step_key", &[("key", key.to_owned())]),
        StepTypeProblem::Keyword { keyword, path } => line(
            "unsupported_schema_keyword",
            &[
                ("key", key.to_owned()),
                ("keyword", keyword.clone()),
                ("path", path.clone()),
            ],
        ),
        StepTypeProblem::Pattern { path } => line(
            "invalid_schema_pattern",
            &[("key", key.to_owned()), ("path", path.clone())],
        ),
    }
}

fn not_retryable(status: Option<&str>) -> String {
    match status {
        Some(status) => line("instance_not_retryable", &[("status", status.to_owned())]),
        None => line("instance_not_retryable_no_step", &[]),
    }
}

fn authorization_denied(reason: Option<&str>, ability: Option<&str>, node: &str) -> String {
    match (reason.filter(|reason| !reason.is_empty()), ability) {
        (Some(reason), _) => reason.to_owned(),
        (None, Some(ability)) => line("authorization_denied", &[("ability", ability.to_owned())]),
        (None, None) => line("authorization_denied_step", &[("node", node.to_owned())]),
    }
}

fn invalid_failure_details(path: Option<&str>) -> String {
    match path {
        Some(path) => line("invalid_failure_details", &[("path", path.to_owned())]),
        None => line("invalid_failure_details_list", &[]),
    }
}

const LISTED: usize = 3;

fn invalid_graph(report: &ValidationReport) -> String {
    let errors = report.errors_only();
    if errors.is_empty() {
        return line("invalid_graph", &[("count", "0".to_owned())]);
    }
    let described: Vec<String> = errors.iter().take(LISTED).map(|error| describe(error)).collect();
    let mut problems = described.join(", ");
    if errors.len() > LISTED {
        problems = line(
            "invalid_graph_more",
            &[("problems", problems), ("count", (errors.len() - LISTED).to_string())],
        );
    }
    line(
        "invalid_graph_listed",
        &[("count", errors.len().to_string()), ("problems", problems)],
    )
}

fn describe(error: &crate::data::ValidationError) -> String {
    let where_ = if let Some(edge) = &error.edge {
        line(
            "invalid_graph_at_edge",
            &[
                ("code", error.code.as_str().to_owned()),
                ("from", edge.from.clone()),
                ("to", edge.to.clone()),
            ],
        )
    } else if let Some(node) = &error.node {
        line(
            "invalid_graph_at_node",
            &[("code", error.code.as_str().to_owned()), ("node", node.clone())],
        )
    } else {
        error.code.as_str().to_owned()
    };
    let param = error.params.values().find_map(|value| {
        value
            .as_str()
            .filter(|text| {
                (1..=64).contains(&text.len())
                    && text
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '/' | '-'))
            })
            .map(ToOwned::to_owned)
    });
    match param {
        Some(param) => format!("{where_} ({param})"),
        None => where_,
    }
}

/// The package's result.
pub type Result<T, E = WorkflowsError> = std::result::Result<T, E>;

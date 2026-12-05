//! The package's closed sets, with the PHP twin's values and translated labels
//! (`workflows::enums.*`).

use enums_for_rust_laravel::Helpers;
use laravel::prelude::*;
use serde::{Deserialize, Serialize};

macro_rules! values {
    ($name:ident { $($variant:ident => $value:literal),* $(,)? }) => {
        impl $name {
            /// Every case, in declaration order.
            pub const ALL: &'static [Self] = &[$(Self::$variant),*];

            /// The stored / wire value (as in PHP).
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $value),*
                }
            }

            /// The case whose value is `value`.
            #[must_use]
            pub fn from_value(value: &str) -> Option<Self> {
                match value {
                    $($value => Some(Self::$variant),)*
                    _ => None,
                }
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str(self.as_str())
            }
        }
    };
}

/// Whose authority a step acts with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum, Helpers)]
#[serde(rename_all = "snake_case")]
#[helpers(translated_labels = "workflows::enums.actor_mode")]
#[allow(missing_docs)]
pub enum ActorMode {
    System,
    OnBehalfOf,
}
values!(ActorMode { System => "system", OnBehalfOf => "on_behalf_of" });

/// A condition clause operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Helpers)]
#[serde(rename_all = "snake_case")]
#[helpers(translated_labels = "workflows::enums.condition_operator")]
#[allow(missing_docs)]
pub enum ConditionOperator {
    Equals,
    In,
    Gt,
    Lt,
    Between,
    #[serde(rename = "empty")]
    IsEmpty,
    Contains,
    Before,
    After,
}
values!(ConditionOperator {
    Equals => "equals", In => "in", Gt => "gt", Lt => "lt", Between => "between", IsEmpty => "empty",
    Contains => "contains", Before => "before", After => "after",
});

/// A definition's status.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum, Helpers)]
#[serde(rename_all = "snake_case")]
#[helpers(translated_labels = "workflows::enums.definition_status")]
#[allow(missing_docs)]
pub enum DefinitionStatus {
    Draft,
    Active,
    Retired,
}
values!(DefinitionStatus { Draft => "draft", Active => "active", Retired => "retired" });

/// A doctor finding's level.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Helpers)]
#[serde(rename_all = "snake_case")]
#[helpers(translated_labels = "workflows::enums.doctor_level")]
#[allow(missing_docs)]
pub enum DoctorLevel {
    Ok,
    Warn,
    Fail,
}
values!(DoctorLevel { Ok => "ok", Warn => "warn", Fail => "fail" });

/// A duration unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Helpers)]
#[serde(rename_all = "snake_case")]
#[helpers(translated_labels = "workflows::enums.duration_unit")]
#[allow(missing_docs)]
pub enum DurationUnit {
    Minutes,
    Hours,
    Days,
    Weeks,
    Months,
    BusinessMinutes,
    BusinessHours,
    BusinessDays,
}
values!(DurationUnit {
    Minutes => "minutes", Hours => "hours", Days => "days", Weeks => "weeks", Months => "months",
    BusinessMinutes => "business_minutes", BusinessHours => "business_hours", BusinessDays => "business_days",
});

impl DurationUnit {
    /// Whether it counts business time.
    #[must_use]
    pub const fn is_business(self) -> bool {
        matches!(self, Self::BusinessMinutes | Self::BusinessHours | Self::BusinessDays)
    }
}

/// An escalation row's status.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum, Helpers)]
#[serde(rename_all = "snake_case")]
#[helpers(translated_labels = "workflows::enums.escalation_status")]
#[allow(missing_docs)]
pub enum EscalationStatus {
    Pending,
    Claimed,
    Fired,
    Failed,
    Cancelled,
}
values!(EscalationStatus {
    Pending => "pending", Claimed => "claimed", Fired => "fired", Failed => "failed", Cancelled => "cancelled",
});

/// A subject field's type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Helpers)]
#[serde(rename_all = "snake_case")]
#[helpers(translated_labels = "workflows::enums.field_type")]
#[allow(missing_docs)]
pub enum FieldType {
    String,
    Text,
    Integer,
    Decimal,
    Boolean,
    Date,
    Datetime,
    Enum,
    Party,
    List,
}
values!(FieldType {
    String => "string", Text => "text", Integer => "integer", Decimal => "decimal", Boolean => "boolean",
    Date => "date", Datetime => "datetime", Enum => "enum", Party => "party", List => "list",
});

/// An instance's status.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum, Helpers)]
#[serde(rename_all = "snake_case")]
#[helpers(translated_labels = "workflows::enums.instance_status")]
#[allow(missing_docs)]
pub enum InstanceStatus {
    Running,
    Waiting,
    Completed,
    Failed,
    Cancelled,
}
values!(InstanceStatus {
    Running => "running", Waiting => "waiting", Completed => "completed", Failed => "failed", Cancelled => "cancelled",
});

impl InstanceStatus {
    /// Completed, failed or cancelled.
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }

    /// Running or waiting.
    #[must_use]
    pub const fn is_active(self) -> bool {
        matches!(self, Self::Running | Self::Waiting)
    }
}

/// A validation finding's severity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Helpers)]
#[serde(rename_all = "snake_case")]
#[helpers(translated_labels = "workflows::enums.severity")]
#[allow(missing_docs)]
pub enum Severity {
    Error,
    Warning,
}
values!(Severity { Error => "error", Warning => "warning" });

/// What woke a step.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Helpers)]
#[serde(rename_all = "snake_case")]
#[helpers(translated_labels = "workflows::enums.signal_kind")]
#[allow(missing_docs)]
pub enum SignalKind {
    Timer,
    Event,
    Condition,
    Probe,
    Retry,
    Timeout,
}
values!(SignalKind {
    Timer => "timer", Event => "event", Condition => "condition", Probe => "probe", Retry => "retry",
    Timeout => "timeout",
});

/// A step run's status.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum, Helpers)]
#[serde(rename_all = "snake_case")]
#[helpers(translated_labels = "workflows::enums.step_run_status")]
#[allow(missing_docs)]
pub enum StepRunStatus {
    Queued,
    Running,
    Waiting,
    Completed,
    Failed,
    Cancelled,
}
values!(StepRunStatus {
    Queued => "queued", Running => "running", Waiting => "waiting", Completed => "completed", Failed => "failed",
    Cancelled => "cancelled",
});

/// What a sync did with one file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Helpers)]
#[serde(rename_all = "snake_case")]
#[helpers(translated_labels = "workflows::enums.sync_status")]
#[allow(missing_docs)]
pub enum SyncStatus {
    Created,
    Drafted,
    Published,
    Unchanged,
    Invalid,
    Failed,
}
values!(SyncStatus {
    Created => "created", Drafted => "drafted", Published => "published", Unchanged => "unchanged",
    Invalid => "invalid", Failed => "failed",
});

/// How a version starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum, Helpers)]
#[serde(rename_all = "snake_case")]
#[helpers(translated_labels = "workflows::enums.trigger_type")]
#[allow(missing_docs)]
pub enum TriggerType {
    Manual,
    Event,
    Schedule,
    Webhook,
}
values!(TriggerType { Manual => "manual", Event => "event", Schedule => "schedule", Webhook => "webhook" });

/// A validation finding's code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Helpers)]
#[serde(rename_all = "snake_case")]
#[helpers(translated_labels = "workflows::enums.validation_code")]
#[allow(missing_docs)]
pub enum ValidationCode {
    InvalidSchemaVersion,
    InvalidStructure,
    InvalidNodeId,
    DuplicateNode,
    DanglingEdge,
    GraphTooLarge,
    UnknownNodeType,
    AdapterMissing,
    InvalidConfig,
    TriggerCount,
    NoEnd,
    TriggerHasIncoming,
    EndHasOutgoing,
    MissingOutcome,
    UnknownOutcome,
    DuplicateOutcome,
    OutcomeLabelRequired,
    UnreachableNode,
    CycleWithoutBreaker,
    UnknownField,
    OperatorNotAllowed,
    InvalidValue,
    UnknownInput,
    InvalidReference,
    FieldNotWritable,
    SubjectOwnerUnresolvable,
    UnknownSubjectType,
    ActorRequiresUser,
    UnresolvedImportReference,
    UnknownDefinition,
    ChildTriggerNotManual,
    MissingChildInput,
    SelfStart,
    UnknownCalendar,
    RolesUnavailable,
    InvalidCron,
    ConditionTooComplex,
    UnknownTransition,
    UnknownNotificationType,
    UnknownForm,
    UnknownWebhookEvent,
    WebhookEndpointTaken,
    ApproversExcluded,
}
values!(ValidationCode {
    InvalidSchemaVersion => "invalid_schema_version", InvalidStructure => "invalid_structure",
    InvalidNodeId => "invalid_node_id", DuplicateNode => "duplicate_node", DanglingEdge => "dangling_edge",
    GraphTooLarge => "graph_too_large", UnknownNodeType => "unknown_node_type", AdapterMissing => "adapter_missing",
    InvalidConfig => "invalid_config", TriggerCount => "trigger_count", NoEnd => "no_end",
    TriggerHasIncoming => "trigger_has_incoming", EndHasOutgoing => "end_has_outgoing",
    MissingOutcome => "missing_outcome", UnknownOutcome => "unknown_outcome", DuplicateOutcome => "duplicate_outcome",
    OutcomeLabelRequired => "outcome_label_required", UnreachableNode => "unreachable_node",
    CycleWithoutBreaker => "cycle_without_breaker", UnknownField => "unknown_field",
    OperatorNotAllowed => "operator_not_allowed", InvalidValue => "invalid_value", UnknownInput => "unknown_input",
    InvalidReference => "invalid_reference", FieldNotWritable => "field_not_writable",
    SubjectOwnerUnresolvable => "subject_owner_unresolvable", UnknownSubjectType => "unknown_subject_type",
    ActorRequiresUser => "actor_requires_user", UnresolvedImportReference => "unresolved_import_reference",
    UnknownDefinition => "unknown_definition", ChildTriggerNotManual => "child_trigger_not_manual",
    MissingChildInput => "missing_child_input", SelfStart => "self_start", UnknownCalendar => "unknown_calendar",
    RolesUnavailable => "roles_unavailable", InvalidCron => "invalid_cron",
    ConditionTooComplex => "condition_too_complex", UnknownTransition => "unknown_transition",
    UnknownNotificationType => "unknown_notification_type", UnknownForm => "unknown_form",
    UnknownWebhookEvent => "unknown_webhook_event", WebhookEndpointTaken => "webhook_endpoint_taken",
    ApproversExcluded => "approvers_excluded",
});

/// A version's status.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum, Helpers)]
#[serde(rename_all = "snake_case")]
#[helpers(translated_labels = "workflows::enums.version_status")]
#[allow(missing_docs)]
pub enum VersionStatus {
    Draft,
    Published,
    Superseded,
}
values!(VersionStatus { Draft => "draft", Published => "published", Superseded => "superseded" });

/// What a wait row waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum, Helpers)]
#[serde(rename_all = "snake_case")]
#[helpers(translated_labels = "workflows::enums.wait_kind")]
#[allow(missing_docs)]
pub enum WaitKind {
    Timer,
    Event,
    Condition,
    Retry,
    Timeout,
}
values!(WaitKind { Timer => "timer", Event => "event", Condition => "condition", Retry => "retry", Timeout => "timeout" });

impl WaitKind {
    /// The signal kind a fired wait resumes with.
    #[must_use]
    pub const fn signal(self) -> SignalKind {
        match self {
            Self::Timer => SignalKind::Timer,
            Self::Event => SignalKind::Event,
            Self::Condition => SignalKind::Condition,
            Self::Retry => SignalKind::Retry,
            Self::Timeout => SignalKind::Timeout,
        }
    }
}

/// A wait row's status.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum, Helpers)]
#[serde(rename_all = "snake_case")]
#[helpers(translated_labels = "workflows::enums.wait_status")]
#[allow(missing_docs)]
pub enum WaitStatus {
    Pending,
    Claimed,
    Fired,
    Cancelled,
}
values!(WaitStatus { Pending => "pending", Claimed => "claimed", Fired => "fired", Cancelled => "cancelled" });

/// A mutating operation the fake records.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Helpers)]
#[serde(rename_all = "snake_case")]
#[helpers(translated_labels = "workflows::enums.workflow_operation")]
#[allow(missing_docs)]
pub enum WorkflowOperation {
    CreateDefinition,
    RestoreDefinition,
    Edit,
    DiscardDraft,
    Publish,
    Retire,
    Activate,
    ResolveFlag,
    Import,
    Start,
    Emit,
    Signal,
    Webhook,
    Retry,
    Cancel,
    Touch,
    Wake,
    Prune,
    DryRun,
    RotateWebhook,
    Sync,
}
values!(WorkflowOperation {
    CreateDefinition => "create_definition", RestoreDefinition => "restore_definition", Edit => "edit",
    DiscardDraft => "discard_draft", Publish => "publish", Retire => "retire", Activate => "activate",
    ResolveFlag => "resolve_flag", Import => "import", Start => "start", Emit => "emit", Signal => "signal",
    Webhook => "webhook", Retry => "retry", Cancel => "cancel", Touch => "touch", Wake => "wake",
    Prune => "prune", DryRun => "dry_run", RotateWebhook => "rotate_webhook", Sync => "sync",
});

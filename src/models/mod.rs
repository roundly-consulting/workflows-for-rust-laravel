//! The package's eight tables. Every model soft-deletes like the PHP twin (`deleted_at`): the
//! package's own reads skip trashed rows, and `workflows:prune` deletes for good.

mod dry_run;
mod escalation;
mod idempotency_key;
mod instance;
mod step_run;
mod version;
mod wait;
mod workflow_definition;

pub use dry_run::{WorkflowDryRun, WorkflowDryRunFactory};
pub use escalation::{WorkflowEscalation, WorkflowEscalationFactory};
pub use idempotency_key::{WorkflowIdempotencyKey, WorkflowIdempotencyKeyFactory};
pub use instance::{WorkflowInstance, WorkflowInstanceFactory};
pub use step_run::{StepRun, StepRunFactory};
pub use version::{MUTABLE_WHEN_PUBLISHED, WorkflowVersion, WorkflowVersionFactory};
pub use wait::{WorkflowWait, WorkflowWaitFactory};
pub use workflow_definition::{WorkflowDefinition, WorkflowDefinitionFactory};

use serde_json::{Map, Value};

/// A JSON column read as an object (an empty PHP array reads as an empty object).
pub(crate) fn object(value: Option<&Value>) -> Map<String, Value> {
    value.and_then(crate::graph::php_object).unwrap_or_default()
}

/// A JSON object column's stored value, as the PHP twin stores it (`{}` as `[]`).
pub(crate) fn stored(map: Map<String, Value>) -> Value {
    crate::failure::php_value(Value::Object(map))
}

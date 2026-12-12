use laravel::model::{BelongsTo, Faker, IntoCreate, create, factory, model};
use laravel::time::Timestamp;
use serde_json::{Map, Value};

use crate::enums::StepRunStatus;
use crate::failure::FailureCode;
use crate::models::WorkflowInstance;

/// One attempt of a node visit (`workflow_step_runs`).
#[model(table = "workflow_step_runs", hooks)]
pub struct StepRun {
    /// The key.
    pub id: crate::keys::WorkflowId,
    /// The instance.
    pub instance_id: crate::keys::WorkflowId,
    /// The node.
    pub node_id: String,
    /// The node's step type.
    pub node_type: String,
    /// The visit (1 + loops back to the node).
    pub visit: i64,
    /// The attempt (1 + retries).
    pub attempt: i64,
    /// Queued, running, waiting, completed, failed or cancelled.
    pub status: StepRunStatus,
    /// `wf:<ulid>:<node>:<visit>`.
    pub idempotency_key: String,
    /// The resolved config it ran with.
    pub input: Option<Value>,
    /// What it returned.
    pub output: Option<Value>,
    /// The signal it resumes with.
    pub resume_signal: Option<Value>,
    /// The outcome it completed with.
    pub outcome: Option<String>,
    /// Why it failed.
    pub error_code: Option<String>,
    /// The failure message.
    pub error_message: Option<String>,
    /// Whether the failure may be retried.
    pub error_retryable: Option<bool>,
    /// The failure's details.
    pub error_details: Option<Value>,
    /// The worker's claim.
    pub claim_token: Option<String>,
    /// When the claim lapses.
    pub lease_until: Option<Timestamp>,
    /// When a retry runs.
    pub scheduled_for: Option<Timestamp>,
    /// When its job was pushed.
    pub dispatched_at: Option<Timestamp>,
    /// When a probe was pushed.
    pub probe_pushed_at: Option<Timestamp>,
    /// Started.
    pub started_at: Option<Timestamp>,
    /// Finished.
    pub finished_at: Option<Timestamp>,
    /// Created.
    pub created_at: Option<Timestamp>,
    /// Updated.
    pub updated_at: Option<Timestamp>,
    /// Soft-deleted.
    pub deleted_at: Option<Timestamp>,

    /// The instance.
    #[belongs_to]
    pub instance: BelongsTo<WorkflowInstance>,
}

impl laravel::model::Hooks for StepRun {
    async fn creating(draft: &mut laravel::model::Draft<Self>) -> laravel::Result<()> {
        crate::keys::mint(draft, Self::id).await
    }
}

impl StepRun {
    /// The error code as a known code.
    #[must_use]
    pub fn error(&self) -> Option<FailureCode> {
        self.error_code.as_deref().and_then(FailureCode::from_stored)
    }

    /// The failure's details, `None` when empty.
    #[must_use]
    pub fn details(&self) -> Option<Map<String, Value>> {
        self.error_details
            .as_ref()
            .and_then(Value::as_object)
            .filter(|details| !details.is_empty())
            .cloned()
    }

    /// The output as an object.
    #[must_use]
    pub fn output_map(&self) -> Map<String, Value> {
        super::object(self.output.as_ref())
    }
}

/// Builds queued `end` runs.
#[factory(StepRun)]
pub struct StepRunFactory;

impl StepRunFactory {
    fn definition(_fake: &mut Faker) -> impl IntoCreate<StepRun> {
        let now = crate::time::now();
        create!(StepRun {
            instance: WorkflowInstance::factory(),
            node_id: "end",
            node_type: "end",
            visit: 1_i64,
            attempt: 1_i64,
            status: StepRunStatus::Queued,
            idempotency_key: format!("wf:{}:end:1", laravel::str::ulid().to_string().to_lowercase()),
            created_at: Some(now),
            updated_at: Some(now),
        })
    }
}

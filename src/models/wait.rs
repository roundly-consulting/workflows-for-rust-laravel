use laravel::model::{BelongsTo, Faker, IntoCreate, create, factory, model};
use laravel::time::{Timestamp, ToSpan};
use serde_json::Value;

use crate::enums::{WaitKind, WaitStatus};
use crate::models::{StepRun, WorkflowInstance};

/// What a waiting step waits for (`workflow_waits`).
#[model(table = "workflow_waits", hooks)]
pub struct WorkflowWait {
    /// The key.
    pub id: crate::keys::WorkflowId,
    /// The instance.
    pub instance_id: crate::keys::WorkflowId,
    /// The waiting attempt.
    pub step_run_id: crate::keys::WorkflowId,
    /// Timer, event, condition, retry or timeout.
    pub kind: WaitKind,
    /// When it is due.
    pub due_at: Option<Timestamp>,
    /// The event it waits for.
    pub event_key: Option<String>,
    /// The event's match.
    #[column("match")]
    pub matching: Option<Value>,
    /// The condition it waits for.
    pub condition: Option<Value>,
    /// The outcome it resumes with.
    pub outcome: Option<String>,
    /// The delivered payload.
    pub payload: Option<Value>,
    /// Pending, claimed, fired or cancelled.
    pub status: WaitStatus,
    /// The claim.
    pub claim_token: Option<String>,
    /// When it was claimed.
    pub claimed_at: Option<Timestamp>,
    /// When it fired.
    pub fired_at: Option<Timestamp>,
    /// Created.
    pub created_at: Option<Timestamp>,
    /// Updated.
    pub updated_at: Option<Timestamp>,
    /// Soft-deleted.
    pub deleted_at: Option<Timestamp>,

    /// The instance.
    #[belongs_to]
    pub instance: BelongsTo<WorkflowInstance>,
    /// The waiting attempt.
    #[belongs_to]
    pub step_run: BelongsTo<StepRun>,
}

impl laravel::model::Hooks for WorkflowWait {
    async fn creating(draft: &mut laravel::model::Draft<Self>) -> laravel::Result<()> {
        crate::keys::mint(draft, Self::id).await
    }
}

/// Builds pending timers due in an hour.
#[factory(WorkflowWait)]
pub struct WorkflowWaitFactory;

impl WorkflowWaitFactory {
    fn definition(_fake: &mut Faker) -> impl IntoCreate<WorkflowWait> {
        let now = crate::time::now();
        create!(WorkflowWait {
            instance: WorkflowInstance::factory(),
            step_run: StepRun::factory(),
            kind: WaitKind::Timer,
            due_at: Some(now.checked_add(1.hour()).unwrap_or(now)),
            status: WaitStatus::Pending,
            created_at: Some(now),
            updated_at: Some(now),
        })
    }
}

use laravel::model::{BelongsTo, Faker, IntoCreate, create, factory, model};
use laravel::time::{SignedDuration, Timestamp};
use serde_json::Value;

use crate::enums::EscalationStatus;
use crate::models::{StepRun, WorkflowInstance};

/// An escalation level of a waiting step (`workflow_escalations`).
#[model(table = "workflow_escalations", hooks)]
pub struct WorkflowEscalation {
    /// The key.
    pub id: crate::keys::WorkflowId,
    /// The instance.
    pub instance_id: crate::keys::WorkflowId,
    /// The waiting attempt.
    pub step_run_id: crate::keys::WorkflowId,
    /// 1, 2, …
    pub level: i64,
    /// When it fires.
    pub due_at: Timestamp,
    /// The actions it runs.
    pub actions: Value,
    /// Pending, claimed, fired, failed or cancelled.
    pub status: EscalationStatus,
    /// Attempts so far.
    #[default]
    pub attempts: i64,
    /// The claim.
    pub claim_token: Option<String>,
    /// When it was claimed.
    pub claimed_at: Option<Timestamp>,
    /// When it fired.
    pub fired_at: Option<Timestamp>,
    /// When it was cancelled.
    pub cancelled_at: Option<Timestamp>,
    /// Why it failed.
    pub error_code: Option<String>,
    /// The failure message.
    pub error_message: Option<String>,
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

impl laravel::model::Hooks for WorkflowEscalation {
    async fn creating(draft: &mut laravel::model::Draft<Self>) -> laravel::Result<()> {
        crate::keys::mint(draft, Self::id).await
    }
}

/// Builds pending level-1 escalations due in a day.
#[factory(WorkflowEscalation)]
pub struct WorkflowEscalationFactory;

impl WorkflowEscalationFactory {
    fn definition(_fake: &mut Faker) -> impl IntoCreate<WorkflowEscalation> {
        let now = crate::time::now();
        create!(WorkflowEscalation {
            instance: WorkflowInstance::factory(),
            step_run: StepRun::factory(),
            level: 1_i64,
            due_at: now.checked_add(SignedDuration::from_hours(24)).unwrap_or(now),
            actions: serde_json::json!([]),
            status: EscalationStatus::Pending,
            created_at: Some(now),
            updated_at: Some(now),
        })
    }
}

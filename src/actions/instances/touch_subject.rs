use crate::engine::queue;
use crate::enums::{SignalKind, WaitKind, WaitStatus};
use crate::error::Result;
use crate::models::{WorkflowInstance, WorkflowWait};
use crate::subjects::HostModel;

/// Re-checks the condition waits on a subject (after it changed).
#[derive(Debug, Clone, Copy, Default)]
pub struct TouchSubject;

impl TouchSubject {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Queues a condition check for each pending condition wait of `subject`; returns how many.
    ///
    /// # Errors
    ///
    /// A query failure.
    pub async fn execute(&self, subject: &HostModel) -> Result<i64> {
        let reference = subject.reference();
        // A subquery, as PHP: a subject's every instance, plucked, binds one parameter per row.
        let Some(id) = crate::keys::subject(&reference) else {
            return Ok(0);
        };
        let instances = laravel::db::table("workflow_instances")
            .select(["id"])
            .filter(WorkflowInstance::subject_type.eq(reference.kind.clone()))
            .filter(WorkflowInstance::subject_id.eq(Some(id)))
            .filter(WorkflowInstance::deleted_at.is_null());
        let waits = WorkflowWait::query()
            .filter(WorkflowWait::status.eq(WaitStatus::Pending))
            .filter(WorkflowWait::kind.eq(WaitKind::Condition))
            .filter(WorkflowWait::instance_id.is_in(instances))
            .order_by(WorkflowWait::id.asc())
            .get()
            .await?;
        let mut count = 0;
        for wait in waits {
            queue::resume(wait.step_run_id, Some(wait.id), SignalKind::Condition).await?;
            count += 1;
        }
        Ok(count)
    }
}

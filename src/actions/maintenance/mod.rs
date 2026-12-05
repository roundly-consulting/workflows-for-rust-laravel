//! Housekeeping.

use crate::config::WorkflowsConfig;
use crate::data::PruneReport;
use crate::enums::InstanceStatus;
use crate::error::Result;
use crate::models::{WorkflowDryRun, WorkflowIdempotencyKey, WorkflowInstance};

/// Deletes ended instances, expired idempotency keys and old dry runs.
#[derive(Debug, Clone, Copy, Default)]
pub struct Prune;

impl Prune {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Prunes as of now.
    ///
    /// # Errors
    ///
    /// A query failure.
    pub async fn execute(&self) -> Result<PruneReport> {
        let now = crate::time::now();
        let config = WorkflowsConfig::current();
        let cutoff = config.prune_instances_after.before(now);
        let mut instances = 0;
        loop {
            let live_parents: Vec<Option<i64>> = WorkflowInstance::query()
                .filter(WorkflowInstance::parent_instance_id.is_not_null())
                .filter(WorkflowInstance::status.is_in([InstanceStatus::Running, InstanceStatus::Waiting]))
                .pluck(WorkflowInstance::parent_instance_id)
                .await?;
            let batch: Vec<i64> = WorkflowInstance::query()
                .filter(WorkflowInstance::status.is_in([
                    InstanceStatus::Completed,
                    InstanceStatus::Cancelled,
                    InstanceStatus::Failed,
                ]))
                .filter(WorkflowInstance::ended_at.lt(cutoff))
                .filter(WorkflowInstance::id.is_not_in(live_parents.into_iter().flatten().collect::<Vec<_>>()))
                .order_by(WorkflowInstance::id.asc())
                .limit(500)
                .pluck(WorkflowInstance::id)
                .await?;
            for id in &batch {
                instances += i64::try_from(
                    WorkflowInstance::query()
                        .filter(WorkflowInstance::id.eq(*id))
                        .delete()
                        .await?,
                )
                .unwrap_or(0);
            }
            if batch.len() < 500 {
                break;
            }
        }
        let idempotency_keys = WorkflowIdempotencyKey::query()
            .filter(WorkflowIdempotencyKey::expires_at.is_not_null())
            .filter(WorkflowIdempotencyKey::expires_at.lt(now))
            .delete()
            .await?;
        let dry_runs = WorkflowDryRun::query()
            .filter(WorkflowDryRun::created_at.lt(config.prune_dry_runs_after.before(now)))
            .delete()
            .await?;
        Ok(PruneReport {
            instances,
            idempotency_keys: i64::try_from(idempotency_keys).unwrap_or(i64::MAX),
            dry_runs: i64::try_from(dry_runs).unwrap_or(i64::MAX),
        })
    }
}

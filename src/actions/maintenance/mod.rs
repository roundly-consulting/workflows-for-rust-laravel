//! Housekeeping.

use laravel::db;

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
        let mut previous: Vec<crate::keys::WorkflowId> = Vec::new();
        loop {
            // A subquery, as PHP: a plucked list binds one parameter per row.
            let live_parents = db::table("workflow_instances")
                .select(["parent_instance_id"])
                .filter(WorkflowInstance::parent_instance_id.is_not_null())
                .filter(WorkflowInstance::status.is_in([InstanceStatus::Running, InstanceStatus::Waiting]));
            let batch: Vec<crate::keys::WorkflowId> = WorkflowInstance::query()
                .filter(WorkflowInstance::status.is_in([
                    InstanceStatus::Completed,
                    InstanceStatus::Cancelled,
                    InstanceStatus::Failed,
                ]))
                .filter(WorkflowInstance::ended_at.lt(cutoff))
                .filter(WorkflowInstance::id.is_not_in(live_parents))
                .order_by(WorkflowInstance::id.asc())
                .limit(500)
                .pluck(WorkflowInstance::id)
                .await?;
            // A batch that reads the same keys again deleted nothing (a key whose spelling never
            // matches its bind, such as an upper-case ULID): it would repeat forever.
            if !batch.is_empty() && batch == previous {
                crate::keys::advanced("workflow_instances", batch.last(), batch.last())?;
            }
            for id in &batch {
                // One per instance, as PHP counts its `forceDelete()`s: SQLite's affected-row
                // count also holds the step runs, waits and keys the delete cascades to.
                let deleted = WorkflowInstance::query()
                    .filter(WorkflowInstance::id.eq(*id))
                    .delete()
                    .await?;
                instances += i64::from(deleted > 0);
            }
            if batch.len() < 500 {
                break;
            }
            previous = batch;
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

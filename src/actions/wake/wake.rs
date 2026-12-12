use laravel::db;
use laravel::model::update;
use package_toolkit_for_rust_laravel::reference::ModelRef;

use super::{EvaluateSchedules, Reclaim};
use crate::config::WorkflowsConfig;
use crate::data::WakeReport;
use crate::engine::queue;
use crate::enums::{EscalationStatus, SignalKind, StepRunStatus, WaitKind, WaitStatus};
use crate::error::{Result, WorkflowsError};
use crate::models::{StepRun, WorkflowEscalation, WorkflowInstance, WorkflowWait};
use crate::time::Timestamp;

/// The cache key of the last wake (`workflows:doctor` reads it).
pub const LAST_RUN: &str = "workflows:wake:last";

const DUE_KINDS: [WaitKind; 4] = [WaitKind::Timer, WaitKind::Retry, WaitKind::Timeout, WaitKind::Condition];

/// Fires due timers, retries, timeouts, polls and escalations, and starts due schedules.
#[derive(Debug, Clone, Copy, Default)]
pub struct Wake;

impl Wake {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// One wake pass at `now` (default: the clock), claiming at most `limit` (capped by
    /// `wake.batch`) of each kind.
    ///
    /// # Errors
    ///
    /// A query failure.
    pub async fn execute(&self, now: Option<Timestamp>, limit: Option<i64>) -> Result<WakeReport> {
        let now = now.unwrap_or_else(crate::time::now);
        let configured = WorkflowsConfig::current().wake_batch.get();
        let batch = u64::try_from(limit.unwrap_or(configured).min(configured)).unwrap_or(0);
        let reclaimed = Box::pin(Reclaim::new().execute(Some(now))).await?;
        let paused = paused_owners(now).await?;
        let mut report = WakeReport::default();
        for wait in claim_waits(now, batch, &paused).await? {
            match wait.kind {
                WaitKind::Retry => {
                    report.retries += 1;
                    retry(&wait, now).await?;
                }
                WaitKind::Timeout => {
                    report.timeouts += 1;
                    queue::resume(wait.step_run_id, Some(wait.id), SignalKind::Timeout).await?;
                }
                WaitKind::Condition => {
                    report.polls += 1;
                    queue::resume(wait.step_run_id, Some(wait.id), SignalKind::Condition).await?;
                }
                WaitKind::Timer | WaitKind::Event => {
                    if wait.kind == WaitKind::Timer {
                        report.timers += 1;
                    }
                    queue::resume(wait.step_run_id, Some(wait.id), SignalKind::Timer).await?;
                }
            }
        }
        for escalation in claim_escalations(now, batch, &paused).await? {
            report.escalations += 1;
            queue::escalate(escalation.id).await?;
        }
        report.schedules = EvaluateSchedules::new().execute(now).await?;
        laravel::cache::put(LAST_RUN, crate::time::iso(now), std::time::Duration::from_hours(87600)).await?;
        report.reclaimed = reclaimed.claims + reclaimed.leases;
        report.requeued = reclaimed.requeued;
        Ok(report)
    }
}

/// The owners (`type`, `id`) of due work that are paused (empty without an owner-state binding).
/// The due ids stay in subqueries, as PHP's `Pauses::pausedInstances`: plucked, they would bind one
/// parameter per row and fail past the driver's limit.
async fn paused_owners(now: Timestamp) -> Result<Vec<(String, crate::keys::OwnerKey)>> {
    let Some(state) = crate::contracts::owner_state().await else {
        return Ok(Vec::new());
    };
    let waits = db::table("workflow_waits")
        .select(["instance_id"])
        .filter(WorkflowWait::status.eq(WaitStatus::Pending))
        .filter(WorkflowWait::kind.is_in(DUE_KINDS))
        .filter(WorkflowWait::due_at.le(now));
    let escalations = db::table("workflow_escalations")
        .select(["instance_id"])
        .filter(WorkflowEscalation::status.eq(EscalationStatus::Pending))
        .filter(WorkflowEscalation::due_at.le(now));
    let owners: Vec<(String, crate::keys::OwnerKey)> = db::table("workflow_instances")
        .select(["owner_type", "owner_id"])
        .distinct()
        .filter(WorkflowInstance::id.is_in(waits) | WorkflowInstance::id.is_in(escalations))
        .filter(WorkflowInstance::owner_type.is_not_null())
        .filter(WorkflowInstance::owner_id.is_not_null())
        .get()
        .await?;
    let registry = crate::subjects::subjects().await;
    let mut paused = Vec::new();
    for (kind, id) in owners {
        let owner = ModelRef::new(kind.clone(), id);
        if registry.exists(&owner).await? != Some(false) && state.is_paused(&owner).await {
            paused.push((kind, id));
        }
    }
    Ok(paused)
}

/// The instances of `paused` owners, as a subquery.
fn paused_instances(paused: &[(String, crate::keys::OwnerKey)]) -> db::Builder {
    let mut owners = None;
    for (kind, id) in paused {
        let one = WorkflowInstance::owner_type.eq(kind.clone()) & WorkflowInstance::owner_id.eq(Some(*id));
        owners = Some(match owners {
            None => one,
            Some(any) => any | one,
        });
    }
    let query = db::table("workflow_instances").select(["id"]);
    match owners {
        Some(owners) => query.filter(owners),
        None => query,
    }
}

async fn claim_waits(
    now: Timestamp,
    batch: u64,
    paused: &[(String, crate::keys::OwnerKey)],
) -> Result<Vec<WorkflowWait>> {
    let mut due = WorkflowWait::query()
        .filter(WorkflowWait::deleted_at.is_null())
        .filter(WorkflowWait::status.eq(WaitStatus::Pending))
        .filter(WorkflowWait::kind.is_in(DUE_KINDS))
        .filter(WorkflowWait::due_at.le(now));
    if !paused.is_empty() {
        due = due.filter(WorkflowWait::instance_id.is_not_in(paused_instances(paused)));
    }
    let ids: Vec<crate::keys::WorkflowId> = due
        .order_by(WorkflowWait::due_at.asc())
        .order_by(WorkflowWait::id.asc())
        .limit(batch)
        .pluck(WorkflowWait::id)
        .await?;
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let token = laravel::str::ulid().to_string();
    update!(WorkflowWait::query()
        .filter(WorkflowWait::id.is_in(ids))
        .filter(WorkflowWait::status.eq(WaitStatus::Pending)) {
        status: WaitStatus::Claimed,
        claim_token: Some(token.clone()),
        claimed_at: Some(now),
        updated_at: Some(now),
    })
    .await?;
    Ok(WorkflowWait::query()
        .filter(WorkflowWait::claim_token.eq(token))
        .filter(WorkflowWait::status.eq(WaitStatus::Claimed))
        .order_by(WorkflowWait::due_at.asc())
        .order_by(WorkflowWait::id.asc())
        .get()
        .await?)
}

async fn claim_escalations(
    now: Timestamp,
    batch: u64,
    paused: &[(String, crate::keys::OwnerKey)],
) -> Result<Vec<WorkflowEscalation>> {
    let mut due = WorkflowEscalation::query()
        .filter(WorkflowEscalation::deleted_at.is_null())
        .filter(WorkflowEscalation::status.eq(EscalationStatus::Pending))
        .filter(WorkflowEscalation::due_at.le(now));
    if !paused.is_empty() {
        due = due.filter(WorkflowEscalation::instance_id.is_not_in(paused_instances(paused)));
    }
    let ids: Vec<crate::keys::WorkflowId> = due
        .order_by(WorkflowEscalation::due_at.asc())
        .order_by(WorkflowEscalation::id.asc())
        .limit(batch)
        .pluck(WorkflowEscalation::id)
        .await?;
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let token = laravel::str::ulid().to_string();
    update!(WorkflowEscalation::query()
        .filter(WorkflowEscalation::id.is_in(ids))
        .filter(WorkflowEscalation::status.eq(EscalationStatus::Pending)) {
        status: EscalationStatus::Claimed,
        claim_token: Some(token.clone()),
        claimed_at: Some(now),
        updated_at: Some(now),
    })
    .await?;
    Ok(WorkflowEscalation::query()
        .filter(WorkflowEscalation::claim_token.eq(token))
        .filter(WorkflowEscalation::status.eq(EscalationStatus::Claimed))
        .order_by(WorkflowEscalation::id.asc())
        .get()
        .await?)
}

async fn retry(wait: &WorkflowWait, now: Timestamp) -> Result<()> {
    let wait_id = wait.id;
    let run = wait.step_run_id;
    db::transaction(async |_| {
        update!(WorkflowWait::query().filter(WorkflowWait::id.eq(wait_id)) {
            status: WaitStatus::Fired,
            fired_at: Some(now),
            updated_at: Some(crate::time::now()),
        })
        .await?;
        let clock = crate::time::now();
        let due = if now < clock { now } else { clock };
        update!(StepRun::query()
            .filter(StepRun::id.eq(run))
            .filter(StepRun::status.eq(StepRunStatus::Queued))
            .filter(StepRun::scheduled_for.gt(due)) {
            scheduled_for: Some(due),
        })
        .await?;
        Ok(())
    })
    .await
    .map_err(WorkflowsError::lift)?;
    queue::run_step(run).await?;
    Ok(())
}

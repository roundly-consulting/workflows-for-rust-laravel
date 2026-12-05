use laravel::db;
use laravel::model::update;

use crate::config::WorkflowsConfig;
use crate::data::ReclaimReport;
use crate::engine::{StepFailure, queue, record};
use crate::enums::{EscalationStatus, SignalKind, StepRunStatus, WaitKind, WaitStatus};
use crate::error::Result;
use crate::failure::FailureCode;
use crate::models::{StepRun, WorkflowEscalation, WorkflowWait};
use crate::time::Timestamp;

/// Releases stale claims, fails expired leases and requeues lost work.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Reclaim;

impl Reclaim {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Reclaims as of `now`.
    ///
    /// # Errors
    ///
    /// A query failure.
    pub async fn execute(&self, now: Option<Timestamp>) -> Result<ReclaimReport> {
        let now = now.unwrap_or_else(crate::time::now);
        let config = WorkflowsConfig::current();
        let stale = config.wake_claim_ttl.before(now);
        let batch = u64::try_from(config.wake_batch.get()).unwrap_or(1);
        let mut requeued = redeliver_events(now, stale, batch).await?;
        let mut claims = update!(WorkflowWait::query()
            .filter(WorkflowWait::status.eq(WaitStatus::Claimed))
            .filter(WorkflowWait::kind.ne(WaitKind::Event))
            .filter(WorkflowWait::claimed_at.lt(stale)) {
            status: WaitStatus::Pending,
            claim_token: None,
            updated_at: Some(now),
        })
        .await?;
        claims += update!(WorkflowEscalation::query()
            .filter(WorkflowEscalation::status.eq(EscalationStatus::Claimed))
            .filter(WorkflowEscalation::claimed_at.lt(stale)) {
            status: EscalationStatus::Pending,
            claim_token: None,
            updated_at: Some(now),
        })
        .await?;
        let mut leases = 0;
        let expired = StepRun::query()
            .filter(StepRun::status.eq(StepRunStatus::Running))
            .filter(StepRun::lease_until.lt(now))
            .order_by(StepRun::id.asc())
            .limit(batch)
            .get()
            .await?;
        for run in expired {
            let failure = StepFailure::transient(
                FailureCode::LeaseExpired.as_str(),
                crate::messages::get("failures.lease_expired", &[]),
                None,
                None,
            );
            if Box::pin(record::fail_expired(run.id, failure, Some(now))).await? {
                leases += 1;
            }
        }
        requeued += reprobe(now, batch).await?;
        let requeue_before = config.engine_requeue_after.before(now);
        // A subquery, as PHP: a plucked id list binds one parameter per row and fails past the
        // driver's limit, which would stop every wake under a retry backlog.
        let retrying = db::table("workflow_waits")
            .select(["step_run_id"])
            .filter(WorkflowWait::kind.eq(WaitKind::Retry))
            .filter(WorkflowWait::status.eq(WaitStatus::Pending));
        let lost = StepRun::query()
            .filter(StepRun::status.eq(StepRunStatus::Queued))
            .filter(StepRun::scheduled_for.is_null() | StepRun::scheduled_for.le(now))
            .filter(StepRun::dispatched_at.is_null() | StepRun::dispatched_at.lt(requeue_before))
            .filter(StepRun::id.is_not_in(retrying))
            .order_by(StepRun::id.asc())
            .limit(batch)
            .get()
            .await?;
        for run in lost {
            if run.dispatched_at.is_some() || run.created_at.is_none_or(|created| created < requeue_before) {
                queue::run_step(run.id).await?;
                requeued += 1;
            }
        }
        Ok(ReclaimReport {
            claims: i64::try_from(claims).unwrap_or(i64::MAX),
            leases,
            requeued,
        })
    }
}

async fn redeliver_events(now: Timestamp, stale: Timestamp, batch: u64) -> Result<i64> {
    let mut redelivered = 0;
    let waits = WorkflowWait::query()
        .filter(WorkflowWait::status.eq(WaitStatus::Claimed))
        .filter(WorkflowWait::kind.eq(WaitKind::Event))
        .filter(WorkflowWait::claimed_at.lt(stale))
        .order_by(WorkflowWait::id.asc())
        .limit(batch)
        .get()
        .await?;
    for wait in waits {
        let claimed = update!(WorkflowWait::query()
            .filter(WorkflowWait::id.eq(wait.id))
            .filter(WorkflowWait::status.eq(WaitStatus::Claimed))
            .filter(WorkflowWait::claim_token.eq(wait.claim_token.clone().unwrap_or_default())) {
            claim_token: Some(laravel::str::ulid().to_string()),
            claimed_at: Some(now),
            updated_at: Some(now),
        })
        .await?;
        if claimed == 1 {
            queue::resume(wait.step_run_id, Some(wait.id), SignalKind::Event).await?;
            redelivered += 1;
        }
    }
    Ok(redelivered)
}

async fn reprobe(now: Timestamp, batch: u64) -> Result<i64> {
    let before = WorkflowsConfig::current().engine_requeue_after.before(now);
    let mut reprobed = 0;
    let runs = StepRun::query()
        .filter(StepRun::status.eq(StepRunStatus::Waiting))
        .filter(StepRun::probe_pushed_at.lt(before))
        .order_by(StepRun::id.asc())
        .limit(batch)
        .get()
        .await?;
    for run in runs {
        let pushed = update!(StepRun::query()
            .filter(StepRun::id.eq(run.id))
            .filter(StepRun::status.eq(StepRunStatus::Waiting))
            .filter(StepRun::probe_pushed_at.eq(run.probe_pushed_at.unwrap_or(now))) {
            probe_pushed_at: Some(now),
            updated_at: Some(now),
        })
        .await?;
        if pushed == 1 {
            queue::resume(run.id, None, SignalKind::Probe).await?;
            reprobed += 1;
        }
    }
    Ok(reprobed)
}

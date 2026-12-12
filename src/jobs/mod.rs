//! The engine's queued jobs.

use crate::keys::WorkflowId;
use laravel::queue::{Queueable, job};

use crate::engine::StepFailure;
use crate::enums::SignalKind;
use crate::failure::FailureCode;

/// Runs a queued step attempt.
#[derive(Debug, Clone, Queueable)]
pub struct RunStepJob {
    /// The step run.
    pub step_run_id: WorkflowId,
}

/// The queue's own limit on one attempt: above the longest lease the config allows (a day), so the
/// worker never stops a handler early. laravel-rust job options are static, so the lease-derived
/// bound is [`attempt_timeout`], enforced inside each handler.
const QUEUE_TIMEOUT_SECONDS: i64 = 86_400 + 60;

/// How long one attempt may run: PHP's `max(30, lease − 30)`, so a handler stops before its lease
/// lapses and reclaim never starts a retry next to it.
#[doc(hidden)]
pub fn attempt_timeout() -> std::time::Duration {
    let lease = crate::config::WorkflowsConfig::current().engine_lease.total_seconds();
    std::time::Duration::from_secs(lease.saturating_sub(30).max(30).unsigned_abs())
}

/// Runs `work` within [`attempt_timeout`]; past it, the work is dropped (its transaction rolls back)
/// and the attempt fails, as PHP's worker timeout does.
async fn bounded(work: impl Future<Output = laravel::Result<()>>) -> laravel::Result<()> {
    let limit = attempt_timeout();
    tokio::time::timeout(limit, work)
        .await
        .map_err(|_| laravel::Error::msg(format!("workflows: the attempt ran past {}s", limit.as_secs())))?
}

#[job(name = "workflows.run_step", tries = 1, timeout = QUEUE_TIMEOUT_SECONDS.seconds())]
impl RunStepJob {
    async fn handle(self) -> laravel::Result<()> {
        bounded(crate::engine::run::run_step(self.step_run_id)).await
    }

    async fn failed(self, _error: &laravel::Error) -> laravel::Result<()> {
        let failure = StepFailure::transient(
            FailureCode::WorkerTimeout.as_str(),
            FailureCode::WorkerTimeout.message(&[]),
            None,
            None,
        );
        Box::pin(crate::engine::record::fail_expired(self.step_run_id, failure, None)).await?;
        Ok(())
    }
}

/// Resumes a waiting step.
#[derive(Debug, Clone, Queueable)]
pub struct ResumeStepJob {
    /// The step run.
    pub step_run_id: WorkflowId,
    /// The wait that fired (`None`: a probe).
    pub wait_id: Option<WorkflowId>,
    /// The signal kind.
    pub kind: String,
}

#[job(name = "workflows.resume_step", tries = 1, timeout = QUEUE_TIMEOUT_SECONDS.seconds())]
impl ResumeStepJob {
    async fn handle(self) -> laravel::Result<()> {
        let kind = SignalKind::from_value(&self.kind).unwrap_or(SignalKind::Probe);
        bounded(crate::engine::run::resume_step(self.step_run_id, self.wait_id, kind)).await
    }
}

/// Fires a due escalation.
#[derive(Debug, Clone, Queueable)]
pub struct FireEscalationJob {
    /// The escalation.
    pub escalation_id: WorkflowId,
}

#[job(name = "workflows.fire_escalation", tries = 1, timeout = QUEUE_TIMEOUT_SECONDS.seconds())]
impl FireEscalationJob {
    async fn handle(self) -> laravel::Result<()> {
        bounded(crate::engine::escalations::fire(self.escalation_id)).await
    }
}

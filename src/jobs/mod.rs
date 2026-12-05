//! The engine's queued jobs.

use laravel::queue::{Queueable, job};

use crate::engine::StepFailure;
use crate::enums::SignalKind;
use crate::failure::FailureCode;

/// Runs a queued step attempt.
#[derive(Debug, Clone, Queueable)]
pub struct RunStepJob {
    /// The step run.
    pub step_run_id: i64,
}

// Fixed at the type (laravel-rust job options are static): PHP's max(30, lease − 30) at the default
// ten-minute lease.
#[job(name = "workflows.run_step", tries = 1, timeout = 570.seconds())]
impl RunStepJob {
    async fn handle(self) -> laravel::Result<()> {
        crate::engine::run::run_step(self.step_run_id).await
    }

    async fn failed(self, _error: &laravel::Error) -> laravel::Result<()> {
        crate::engine::record::fail_expired(
            self.step_run_id,
            StepFailure::transient(
                FailureCode::WorkerTimeout.as_str(),
                FailureCode::WorkerTimeout.message(&[]),
                None,
                None,
            ),
            None,
        )
        .await?;
        Ok(())
    }
}

/// Resumes a waiting step.
#[derive(Debug, Clone, Queueable)]
pub struct ResumeStepJob {
    /// The step run.
    pub step_run_id: i64,
    /// The wait that fired (`None`: a probe).
    pub wait_id: Option<i64>,
    /// The signal kind.
    pub kind: String,
}

#[job(name = "workflows.resume_step", tries = 1, timeout = 570.seconds())]
impl ResumeStepJob {
    async fn handle(self) -> laravel::Result<()> {
        let kind = SignalKind::from_value(&self.kind).unwrap_or(SignalKind::Probe);
        crate::engine::run::resume_step(self.step_run_id, self.wait_id, kind).await
    }
}

/// Fires a due escalation.
#[derive(Debug, Clone, Queueable)]
pub struct FireEscalationJob {
    /// The escalation.
    pub escalation_id: i64,
}

#[job(name = "workflows.fire_escalation", tries = 1, timeout = 570.seconds())]
impl FireEscalationJob {
    async fn handle(self) -> laravel::Result<()> {
        crate::engine::escalations::fire(self.escalation_id).await
    }
}

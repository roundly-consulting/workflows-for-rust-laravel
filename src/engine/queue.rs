//! Where engine work runs: queued jobs, or inline after the commit (PHP `EngineQueue` +
//! `SyncRunner`).

use crate::keys::WorkflowId;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};

use laravel::db;
use laravel::db::{Values, col, table};

use crate::calendars::BoxFuture;
use crate::config::WorkflowsConfig;
use crate::enums::SignalKind;
use crate::jobs::{FireEscalationJob, ResumeStepJob, RunStepJob};

/// A unit of engine work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Work {
    RunStep(WorkflowId),
    Resume {
        run: WorkflowId,
        wait: Option<WorkflowId>,
        kind: SignalKind,
    },
    Escalate(WorkflowId),
}

// PHP SyncRunner::MAX_ITEMS: one drain never runs more than this.
const MAX_ITEMS: usize = 100_000;

type Runner = Arc<Mutex<VecDeque<Work>>>;

tokio::task_local! {
    // The drain loop of this task: work pushed while it runs queues behind it, like the PHP
    // runner's reentrancy guard. Task-local, so concurrent requests never share a queue.
    static RUNNER: Runner;
}

/// Queues a step attempt (and stamps `dispatched_at`).
pub(crate) async fn run_step(run: WorkflowId) -> laravel::Result<()> {
    table("workflow_step_runs")
        .filter(col("id").eq(run))
        .update(Values::new().set("dispatched_at", crate::time::now()))
        .await?;
    push(Work::RunStep(run)).await
}

/// Queues a resume.
pub(crate) async fn resume(run: WorkflowId, wait: Option<WorkflowId>, kind: SignalKind) -> laravel::Result<()> {
    push(Work::Resume { run, wait, kind }).await
}

/// Queues an escalation.
pub(crate) async fn escalate(escalation: WorkflowId) -> laravel::Result<()> {
    push(Work::Escalate(escalation)).await
}

async fn push(work: Work) -> laravel::Result<()> {
    let config = WorkflowsConfig::current();
    if config.queue_enabled {
        return dispatch(work, &config).await;
    }
    if RUNNER
        .try_with(|runner| {
            runner
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push_back(work.clone());
        })
        .is_ok()
    {
        return Ok(());
    }
    // Runs at once outside a transaction, else once the outermost one commits.
    db::after_commit(move || drain(work)).await
}

async fn dispatch(work: Work, config: &WorkflowsConfig) -> laravel::Result<()> {
    macro_rules! send {
        ($job:expr) => {{
            let mut pending = $job.dispatch();
            if let Some(connection) = config.queue_connection.as_deref().filter(|name| !name.is_empty()) {
                pending = pending.on_connection(connection);
            }
            if let Some(queue) = config.queue_name.as_deref().filter(|name| !name.is_empty()) {
                pending = pending.on_queue(queue);
            }
            pending.await?;
        }};
    }
    match work {
        Work::RunStep(step_run_id) => send!(RunStepJob { step_run_id }),
        Work::Resume { run, wait, kind } => {
            send!(ResumeStepJob {
                step_run_id: run,
                wait_id: wait,
                kind: kind.as_str().to_owned()
            });
        }
        Work::Escalate(escalation_id) => send!(FireEscalationJob { escalation_id }),
    }
    Ok(())
}

fn drain(first: Work) -> BoxFuture<'static, laravel::Result<()>> {
    Box::pin(async move {
        let runner: Runner = Arc::new(Mutex::new(VecDeque::from([first])));
        RUNNER
            .scope(Arc::clone(&runner), async move {
                let mut ran = 0;
                while ran < MAX_ITEMS {
                    let next = runner.lock().unwrap_or_else(PoisonError::into_inner).pop_front();
                    let Some(work) = next else {
                        break;
                    };
                    ran += 1;
                    execute(work).await?;
                }
                Ok(())
            })
            .await
    })
}

fn execute(work: Work) -> BoxFuture<'static, laravel::Result<()>> {
    Box::pin(async move {
        match work {
            Work::RunStep(run) => super::run::run_step(run).await,
            Work::Resume { run, wait, kind } => super::run::resume_step(run, wait, kind).await,
            Work::Escalate(escalation) => super::escalations::fire(escalation).await,
        }
    })
}

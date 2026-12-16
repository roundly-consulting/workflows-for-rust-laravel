//! Claiming and running attempts (the PHP `RunStepAction` + `ResumeStepAction`).

use crate::keys::WorkflowId;
use laravel::db;
use laravel::model::update;

use super::record::lock;
use super::{attempts, record, runtime, waits};
use crate::config::WorkflowsConfig;
use crate::data::Signal;
use crate::enums::{InstanceStatus, SignalKind, StepRunStatus, WaitKind, WaitStatus};
use crate::events::{InstanceResumed, StepStarted, instance_ref};
use crate::models::{StepRun, WorkflowInstance, WorkflowWait};
use crate::subjects::{same, subjects};

struct Claimed {
    instance: WorkflowInstance,
    run: StepRun,
    token: String,
    signal: Option<Signal>,
}

async fn load(run: WorkflowId) -> laravel::Result<Option<(WorkflowInstance, StepRun)>> {
    // Trashed rows are gone, as PHP's `SoftDeletes` scope reads them: a host-trashed instance stops.
    let Some(run) = StepRun::query()
        .filter(StepRun::id.eq(run))
        .filter(StepRun::deleted_at.is_null())
        .first()
        .await?
    else {
        return Ok(None);
    };
    let instance = WorkflowInstance::query()
        .filter(WorkflowInstance::id.eq(run.instance_id))
        .filter(WorkflowInstance::deleted_at.is_null())
        .first()
        .await?;
    Ok(instance.map(|instance| (instance, run)))
}

fn lease_until(now: crate::time::Timestamp) -> crate::time::Timestamp {
    WorkflowsConfig::current().engine_lease.after(now)
}

/// Claims and runs a queued attempt.
pub(crate) async fn run_step(run: WorkflowId) -> laravel::Result<()> {
    let Some((instance, run)) = load(run).await? else {
        return Ok(());
    };
    let owner = runtime::owner(&instance).await?;
    let (instance_id, run_id) = (instance.id, run.id);
    crate::contracts::owner_context()
        .await
        .run(owner.as_ref(), Box::pin(run_claimed(instance_id, run_id)))
        .await
}

async fn run_claimed(instance: WorkflowId, run: WorkflowId) -> laravel::Result<()> {
    let Some(claim) = claim_run(instance, run).await? else {
        return Ok(());
    };
    let Claimed {
        instance,
        mut run,
        token,
        ..
    } = claim;
    let run_as = runtime::actor(&instance).await;
    StepStarted {
        instance: instance.clone(),
        step_run: run.clone(),
        actor: instance_ref(&instance),
        run_as,
    }
    .dispatch()
    .await?;
    let signal = Signal::from_value(run.resume_signal.as_ref());
    let outcome = attempts::run(&instance, &mut run, signal.as_ref()).await?;
    Box::pin(record::execute(instance.id, run.id, token, outcome, signal)).await
}

async fn claim_run(instance: WorkflowId, run: WorkflowId) -> laravel::Result<Option<Claimed>> {
    db::transaction(async |_| {
        let Some(mut instance) = WorkflowInstance::query()
            .filter(WorkflowInstance::id.eq(instance))
            .filter(WorkflowInstance::deleted_at.is_null())
            .lock_for_update()
            .first()
            .await?
        else {
            return Ok(None);
        };
        if !instance.status.is_active() {
            return Ok(None);
        }
        let Some(mut run) = StepRun::query()
            .filter(StepRun::id.eq(run))
            .filter(StepRun::deleted_at.is_null())
            .lock_for_update()
            .first()
            .await?
        else {
            return Ok(None);
        };
        if run.status != StepRunStatus::Queued {
            return Ok(None);
        }
        let now = crate::time::now();
        if run.scheduled_for.is_some_and(|scheduled| scheduled > now) {
            return Ok(None);
        }
        let token = laravel::str::ulid().to_string();
        update!(run {
            status: StepRunStatus::Running,
            claim_token: Some(token.clone()),
            lease_until: Some(lease_until(now)),
            started_at: Some(now),
        })
        .await?;
        let lock_version = instance.lock_version + 1;
        update!(instance {
            status: InstanceStatus::Running,
            current_node_id: Some(run.node_id.clone()),
            lock_version: lock_version,
        })
        .await?;
        Ok(Some(Claimed {
            instance,
            run,
            token,
            signal: None,
        }))
    })
    .await
}

/// Resumes a waiting attempt (`wait`: the wait that fired; `None` with a probe).
pub(crate) async fn resume_step(run: WorkflowId, wait: Option<WorkflowId>, kind: SignalKind) -> laravel::Result<()> {
    let Some((instance, run)) = load(run).await? else {
        return Ok(());
    };
    let owner = runtime::owner(&instance).await?;
    let (instance_id, run_id) = (instance.id, run.id);
    crate::contracts::owner_context()
        .await
        .run(
            owner.as_ref(),
            Box::pin(resume_claimed(instance_id, run_id, wait, kind)),
        )
        .await
}

async fn resume_claimed(
    instance: WorkflowId,
    run: WorkflowId,
    wait: Option<WorkflowId>,
    kind: SignalKind,
) -> laravel::Result<()> {
    let Some(claim) = claim_resume(instance, run, wait, kind).await? else {
        return Ok(());
    };
    let Claimed {
        instance,
        mut run,
        token,
        signal,
    } = claim;
    let signal = signal.unwrap_or_else(|| Signal::new(SignalKind::Probe));
    let run_as = runtime::actor(&instance).await;
    InstanceResumed {
        instance: instance.clone(),
        step_run: run.clone(),
        signal: signal.kind,
        actor: instance_ref(&instance),
        run_as,
    }
    .dispatch()
    .await?;
    let outcome = attempts::run(&instance, &mut run, Some(&signal)).await?;
    Box::pin(record::execute(instance.id, run.id, token, outcome, Some(signal))).await
}

#[allow(clippy::too_many_lines)]
async fn claim_resume(
    instance: WorkflowId,
    run: WorkflowId,
    wait: Option<WorkflowId>,
    kind: SignalKind,
) -> laravel::Result<Option<Claimed>> {
    Box::pin(db::transaction(async |_| {
        let (instance, run) = lock(instance, run).await?;
        let wait = match wait {
            Some(id) => {
                WorkflowWait::query()
                    .filter(WorkflowWait::id.eq(id))
                    .lock_for_update()
                    .first()
                    .await?
            }
            None => None,
        };
        let (Some(mut instance), Some(mut run)) = (instance, run) else {
            return Ok(None);
        };
        let now = crate::time::now();
        if instance.status.is_active() && run.status == StepRunStatus::Running {
            return Ok(None);
        }
        // A claimed event handed to a queued retry waits for that attempt to wait again.
        if instance.status.is_active()
            && run.status == StepRunStatus::Queued
            && wait.as_ref().is_some_and(|wait| wait.status == WaitStatus::Claimed)
        {
            return Ok(None);
        }
        let open = |wait: &WorkflowWait| matches!(wait.status, WaitStatus::Pending | WaitStatus::Claimed);
        if !instance.status.is_active() || run.status != StepRunStatus::Waiting {
            if let Some(mut wait) = wait
                && open(&wait)
            {
                update!(wait {
                    status: WaitStatus::Cancelled
                })
                .await?;
            }
            return Ok(None);
        }
        let mut signal = Signal::new(SignalKind::Probe);
        if kind != SignalKind::Probe {
            let Some(mut wait) = wait.filter(open) else {
                return Ok(None);
            };
            if wait.kind == WaitKind::Condition && !condition_holds(&instance, &wait).await? {
                let seconds = wait
                    .payload
                    .as_ref()
                    .and_then(|payload| payload.get("poll_seconds"))
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(900);
                let due = now
                    .checked_add(laravel::time::SignedDuration::from_secs(seconds.max(60)))
                    .unwrap_or(now);
                update!(wait {
                    status: WaitStatus::Pending,
                    claim_token: None,
                    due_at: Some(due)
                })
                .await?;
                return Ok(None);
            }
            // An event that claimed its wait before this deadline arrived in time: it wins over
            // the timeout or timer, even when its resume job runs later.
            if matches!(wait.kind, WaitKind::Timeout | WaitKind::Timer)
                && let Some(due) = wait.due_at
                && let Some(event) = WorkflowWait::query()
                    .filter(WorkflowWait::step_run_id.eq(run.id))
                    .filter(WorkflowWait::kind.eq(WaitKind::Event))
                    .filter(WorkflowWait::status.eq(WaitStatus::Claimed))
                    .filter(WorkflowWait::claimed_at.le(due))
                    .order_by(WorkflowWait::claimed_at.asc())
                    .order_by(WorkflowWait::id.asc())
                    .lock_for_update()
                    .first()
                    .await?
            {
                wait = event;
            }
            update!(wait {
                status: WaitStatus::Fired,
                fired_at: Some(now)
            })
            .await?;
            let others = WorkflowWait::query()
                .filter(WorkflowWait::step_run_id.eq(run.id))
                .filter(WorkflowWait::id.ne(wait.id))
                .filter(WorkflowWait::status.is_in([WaitStatus::Pending, WaitStatus::Claimed]));
            update!(others {
                status: WaitStatus::Cancelled,
                updated_at: Some(now)
            })
            .await?;
            signal = Signal {
                kind: waits::signal_kind(wait.kind),
                key: wait.event_key.clone(),
                payload: waits::payload_of(&wait),
                outcome: wait.outcome.clone(),
                wait_id: Some(wait.id),
            };
        }
        let token = laravel::str::ulid().to_string();
        update!(run {
            status: StepRunStatus::Running,
            resume_signal: Some(signal.to_value()),
            probe_pushed_at: None,
            claim_token: Some(token.clone()),
            lease_until: Some(lease_until(now)),
        })
        .await?;
        let lock_version = instance.lock_version + 1;
        update!(instance {
            status: InstanceStatus::Running,
            lock_version: lock_version
        })
        .await?;
        Ok(Some(Claimed {
            instance,
            run,
            token,
            signal: Some(signal),
        }))
    }))
    .await
}

async fn condition_holds(instance: &WorkflowInstance, wait: &WorkflowWait) -> laravel::Result<bool> {
    let Some(version) = runtime::version(instance).await? else {
        return Ok(false);
    };
    let Some(condition) = wait.condition.as_ref().and_then(crate::graph::php_object) else {
        return Ok(false);
    };
    let owner = runtime::owner(instance).await?;
    let subject = if instance.subject_type.is_some() {
        runtime::subject(instance).await?
    } else {
        None
    };
    if instance.subject_type.is_some() {
        let Some(found) = &subject else {
            return Ok(false);
        };
        if instance.owner_type.is_some() && !same(owner.as_ref(), subjects().await.owner_of(found).await?.as_ref()) {
            return Ok(false);
        }
    }
    let scope = runtime::scope(instance, &version, subject, owner, None, None).await?;
    let starter = runtime::starter(instance).await?;
    let scope = crate::values::ValueScope { starter, ..scope };
    Ok(crate::conditions::evaluate(&condition, &scope).await?)
}

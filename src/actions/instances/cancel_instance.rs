use crate::keys::WorkflowId;
use laravel::db;
use laravel::model::update;

use crate::calendars::BoxFuture;
use crate::engine::advancer::{self, After};
use crate::engine::{record, runtime};
use crate::enums::{InstanceStatus, StepRunStatus};
use crate::error::{Result, WorkflowsError};
use crate::events::{InstanceCancelled, instance_ref};
use crate::models::{StepRun, WorkflowInstance};

/// Cancels a running or waiting instance and its running children.
#[derive(Debug, Clone, Copy, Default)]
pub struct CancelInstance;

impl CancelInstance {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Cancels `instance` with an optional `reason`.
    ///
    /// # Errors
    ///
    /// [`WorkflowsError::InstanceNotCancellable`] when it already ended, or a query failure.
    pub async fn execute(&self, instance: WorkflowInstance, reason: Option<String>) -> Result<WorkflowInstance> {
        let owner = runtime::owner(&instance).await?;
        let id = instance.id;
        let mut outcome: Option<Result<()>> = None;
        let work = async {
            outcome = Some(cancel_locked(id, reason).await);
            Ok(())
        };
        crate::contracts::owner_context()
            .await
            .run(owner.as_ref(), Box::pin(work))
            .await?;
        outcome.unwrap_or(Ok(()))?;
        WorkflowInstance::query()
            .filter(WorkflowInstance::id.eq(id))
            .first()
            .await?
            .ok_or_else(|| WorkflowsError::usage("the instance is gone"))
    }
}

async fn cancel_locked(id: WorkflowId, reason: Option<String>) -> Result<()> {
    let mut after = Vec::new();
    db::transaction(async |_| {
        // A trashed instance is gone (PHP's soft-delete scope): nothing to cancel.
        let Some(mut locked) = WorkflowInstance::query()
            .filter(WorkflowInstance::id.eq(id))
            .filter(WorkflowInstance::deleted_at.is_null())
            .lock_for_update()
            .first()
            .await?
        else {
            return Err(WorkflowsError::usage("the instance is gone").into());
        };
        if !locked.status.is_active() {
            return Err(WorkflowsError::InstanceNotCancellable {
                status: locked.status.as_str().to_owned(),
            }
            .into());
        }
        cancel(&mut locked, reason.clone(), &mut after).await?;
        Ok(())
    })
    .await
    .map_err(WorkflowsError::lift)?;
    advancer::flush(after).await?;
    Ok(())
}

fn cancel<'a>(
    instance: &'a mut WorkflowInstance,
    reason: Option<String>,
    after: &'a mut Vec<After>,
) -> BoxFuture<'a, Result<()>> {
    Box::pin(async move {
        advancer::retire_waits_and_escalations(instance.id, None).await?;
        let runs = StepRun::query()
            .filter(StepRun::instance_id.eq(instance.id))
            .filter(StepRun::status.is_in([StepRunStatus::Waiting, StepRunStatus::Queued, StepRunStatus::Running]))
            .order_by(StepRun::id.asc())
            .get()
            .await?;
        for mut run in runs {
            record::cancel_hook(instance, &with_state(&run).await?).await;
            if run.status != StepRunStatus::Running {
                update!(run {
                    status: StepRunStatus::Cancelled,
                    finished_at: Some(crate::time::now())
                })
                .await?;
            }
        }
        let lock_version = instance.lock_version + 1;
        update!(instance {
            status: InstanceStatus::Cancelled,
            ended_at: Some(crate::time::now()),
            lock_version: lock_version
        })
        .await?;
        let run_as = runtime::actor(instance).await;
        InstanceCancelled {
            instance: instance.clone(),
            reason: reason.clone(),
            actor: instance_ref(instance),
            run_as,
        }
        .dispatch()
        .await?;
        let children = WorkflowInstance::query()
            .filter(WorkflowInstance::parent_instance_id.eq(instance.id))
            .filter(WorkflowInstance::status.is_in([InstanceStatus::Running, InstanceStatus::Waiting]))
            .filter(WorkflowInstance::deleted_at.is_null())
            .order_by(WorkflowInstance::id.asc())
            .lock_for_update()
            .get()
            .await?;
        for mut child in children {
            cancel(&mut child, reason.clone(), after).await?;
        }
        if instance.parent_instance_id.is_some() {
            after.push(After::SignalParent {
                key: format!("@instance.{}.ended", instance.ulid.to_lowercase()),
                status: "cancelled".to_owned(),
            });
        }
        Ok(())
    })
}

/// The attempt with the latest earlier output of its visit when it has none of its own.
async fn with_state(run: &StepRun) -> Result<StepRun> {
    if !run.output_map().is_empty() {
        return Ok(run.clone());
    }
    let earlier = StepRun::query()
        .filter(StepRun::instance_id.eq(run.instance_id))
        .filter(StepRun::node_id.eq(run.node_id.clone()))
        .filter(StepRun::visit.eq(run.visit))
        .filter(StepRun::attempt.lt(run.attempt))
        .filter(StepRun::output.is_not_null())
        .order_by(StepRun::attempt.desc())
        .first()
        .await?;
    Ok(match earlier {
        Some(earlier) => StepRun {
            output: earlier.output,
            ..run.clone()
        },
        None => run.clone(),
    })
}

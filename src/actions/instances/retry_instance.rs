use crate::keys::WorkflowId;
use laravel::db;
use laravel::model::update;

use crate::engine::{advancer, queue, runtime};
use crate::enums::{InstanceStatus, StepRunStatus};
use crate::error::{Result, WorkflowsError};
use crate::events::{InstanceRetried, instance_ref};
use crate::models::{StepRun, WorkflowDefinition, WorkflowInstance};

/// Retries a failed instance from its failed step.
#[derive(Debug, Clone, Copy, Default)]
pub struct RetryInstance;

impl RetryInstance {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Queues a new attempt of the failed step.
    ///
    /// # Errors
    ///
    /// [`WorkflowsError::InstanceNotRetryable`] unless it failed at a step,
    /// [`WorkflowsError::OwnerPaused`], or a query failure.
    pub async fn execute(&self, instance: WorkflowInstance) -> Result<WorkflowInstance> {
        let owner = runtime::owner(&instance).await?;
        if crate::contracts::is_paused(owner.as_ref()).await {
            let key = WorkflowDefinition::query()
                .filter(WorkflowDefinition::id.eq(instance.definition_id))
                .first()
                .await?
                .map_or_default(|definition| definition.key);
            return Err(WorkflowsError::OwnerPaused { key });
        }
        let id = instance.id;
        let mut outcome: Option<Result<()>> = None;
        let work = async {
            outcome = Some(retry(id).await);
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

async fn retry(id: WorkflowId) -> Result<()> {
    let run = db::transaction(async |_| {
        let Some(mut locked) = WorkflowInstance::query()
            .filter(WorkflowInstance::id.eq(id))
            .lock_for_update()
            .first()
            .await?
        else {
            return Err(WorkflowsError::usage("the instance is gone").into());
        };
        let last = StepRun::query()
            .filter(StepRun::instance_id.eq(locked.id))
            .order_by(StepRun::id.desc())
            .first()
            .await?;
        if locked.status != InstanceStatus::Failed {
            return Err(WorkflowsError::InstanceNotRetryable {
                status: Some(locked.status.as_str().to_owned()),
            }
            .into());
        }
        let Some(last) = last.filter(|last| last.status == StepRunStatus::Failed) else {
            return Err(WorkflowsError::InstanceNotRetryable { status: None }.into());
        };
        let graph = runtime::version(&locked).await?.map(|version| version.parsed_graph());
        let Some(node) = graph.as_ref().and_then(|graph| graph.node(&last.node_id)).cloned() else {
            return Err(WorkflowsError::InstanceNotRetryable {
                status: Some(locked.status.as_str().to_owned()),
            }
            .into());
        };
        let mut next = advancer::create_run(
            &locked,
            &node,
            last.attempt + 1,
            Some(last.visit),
            Some(last.idempotency_key.clone()),
        )
        .await?;
        if last.resume_signal.is_some() {
            let (signal, input, output) = (last.resume_signal.clone(), last.input.clone(), last.output.clone());
            update!(next {
                resume_signal: signal,
                input: input,
                output: output
            })
            .await?;
        }
        let lock_version = locked.lock_version + 1;
        update!(locked {
            status: InstanceStatus::Running,
            failure_code: None,
            failure_message: None,
            failed_node_id: None,
            failure_details: None,
            ended_at: None,
            current_node_id: Some(node.id.clone()),
            lock_version: lock_version,
        })
        .await?;
        let run_as = runtime::actor(&locked).await;
        InstanceRetried {
            instance: locked.clone(),
            step_run: next.clone(),
            actor: instance_ref(&locked),
            run_as,
        }
        .dispatch()
        .await?;
        Ok(next)
    })
    .await
    .map_err(WorkflowsError::lift)?;
    queue::run_step(run.id).await?;
    Ok(())
}

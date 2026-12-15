//! Firing due escalations (the PHP `FireEscalationAction` + `EscalationActions`).

use crate::keys::WorkflowId;
use std::collections::BTreeMap;
use std::sync::{Arc, PoisonError, RwLock};

use laravel::db;
use laravel::model::update;
use package_toolkit_for_rust_laravel::async_trait;
use serde_json::{Map, Value};

use super::{StepFailure, runtime, waits};
use crate::config::WorkflowsConfig;
use crate::data::{PartyReference, StartData, ValidationError};
use crate::enums::{EscalationStatus, StepRunStatus};
use crate::events::{EscalationFailed, EscalationTriggered, instance_ref};
use crate::failure::FailureCode;
use crate::graph::Node;
use crate::models::{StepRun, WorkflowEscalation, WorkflowInstance};
use crate::steps::{StepContext, StepError, StepType, ValidationScope, catalogue};

/// An escalation action type a bridge or host adds (`notify`).
#[async_trait]
pub trait EscalationAction: Send + Sync {
    /// Runs the action; `key` is its idempotency key.
    async fn run(&self, context: &StepContext, config: &Map<String, Value>, key: &str) -> Result<(), StepError>;

    /// Validates the action's config at `path`.
    async fn validate(&self, config: &Map<String, Value>, scope: &ValidationScope, path: &str) -> Vec<ValidationError>;
}

/// The registered escalation action types.
#[derive(Clone, Default)]
pub struct EscalationActions(Arc<RwLock<BTreeMap<String, Arc<dyn EscalationAction>>>>);

impl std::fmt::Debug for EscalationActions {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_tuple("EscalationActions").field(&self.keys()).finish()
    }
}

impl EscalationActions {
    /// Registers the action type `kind`.
    pub fn register(&self, kind: &str, action: Arc<dyn EscalationAction>) {
        self.0
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(kind.to_owned(), action);
    }

    /// The action type `kind`.
    #[must_use]
    pub fn find(&self, kind: &str) -> Option<Arc<dyn EscalationAction>> {
        self.0.read().unwrap_or_else(PoisonError::into_inner).get(kind).cloned()
    }

    /// The registered kinds.
    #[must_use]
    pub fn keys(&self) -> Vec<String> {
        self.0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .keys()
            .cloned()
            .collect()
    }
}

/// The current escalation action registry.
pub async fn escalation_actions() -> EscalationActions {
    crate::registry::instance::<EscalationActions>().await
}

/// Fires the escalation `id` when it is still due.
pub(crate) async fn fire(id: WorkflowId) -> laravel::Result<()> {
    let Some(escalation) = WorkflowEscalation::query()
        .filter(WorkflowEscalation::id.eq(id))
        .filter(WorkflowEscalation::deleted_at.is_null())
        .first()
        .await?
    else {
        return Ok(());
    };
    // A trashed instance is gone to the engine, as PHP's `SoftDeletes` scope hides it.
    let Some(instance) = WorkflowInstance::query()
        .filter(WorkflowInstance::id.eq(escalation.instance_id))
        .filter(WorkflowInstance::deleted_at.is_null())
        .first()
        .await?
    else {
        return Ok(());
    };
    let owner = runtime::owner(&instance).await?;
    let (instance_id, escalation_id) = (instance.id, escalation.id);
    crate::contracts::owner_context()
        .await
        .run(owner.as_ref(), Box::pin(fire_locked(instance_id, escalation_id)))
        .await
}

async fn visit_run(escalation: &WorkflowEscalation, statuses: &[StepRunStatus]) -> laravel::Result<Option<StepRun>> {
    let Some(first) = StepRun::query()
        .filter(StepRun::id.eq(escalation.step_run_id))
        .filter(StepRun::deleted_at.is_null())
        .first()
        .await?
    else {
        return Ok(None);
    };
    StepRun::query()
        .filter(StepRun::instance_id.eq(first.instance_id))
        .filter(StepRun::node_id.eq(first.node_id.clone()))
        .filter(StepRun::visit.eq(first.visit))
        .filter(StepRun::status.is_in(statuses.to_vec()))
        .filter(StepRun::deleted_at.is_null())
        .order_by(StepRun::attempt.desc())
        .lock_for_update()
        .first()
        .await
}

#[allow(clippy::too_many_lines)]
async fn fire_locked(instance: WorkflowId, escalation: WorkflowId) -> laravel::Result<()> {
    Box::pin(db::transaction(async |_| {
        let Some(instance) = WorkflowInstance::query()
            .filter(WorkflowInstance::id.eq(instance))
            .filter(WorkflowInstance::deleted_at.is_null())
            .lock_for_update()
            .first()
            .await?
        else {
            return Ok(());
        };
        let Some(mut escalation) = WorkflowEscalation::query()
            .filter(WorkflowEscalation::id.eq(escalation))
            .filter(WorkflowEscalation::deleted_at.is_null())
            .lock_for_update()
            .first()
            .await?
        else {
            return Ok(());
        };
        if !matches!(escalation.status, EscalationStatus::Pending | EscalationStatus::Claimed) {
            return Ok(());
        }
        let run = visit_run(&escalation, &[StepRunStatus::Running, StepRunStatus::Waiting]).await?;
        let queued = if run.is_none() && instance.status.is_active() {
            visit_run(&escalation, &[StepRunStatus::Queued]).await?
        } else {
            None
        };
        if let Some(queued) = queued {
            let now = crate::time::now();
            let after = queued.scheduled_for.filter(|scheduled| *scheduled > now).unwrap_or(now);
            let due = after
                .checked_add(laravel::time::SignedDuration::from_mins(1))
                .unwrap_or(after);
            update!(escalation {
                status: EscalationStatus::Pending,
                claim_token: None,
                due_at: due
            })
            .await?;
            return Ok(());
        }
        let version = runtime::version(&instance).await?;
        let graph = version.as_ref().map(|version| Arc::new(version.parsed_graph()));
        let node = match (&run, &graph) {
            (Some(run), Some(graph)) => graph.node(&run.node_id).cloned(),
            _ => None,
        };
        let step = match &node {
            Some(node) => catalogue().await.find(&node.kind),
            None => None,
        };
        let (true, Some(run), Some(version), Some(graph), Some(node), Some(step)) =
            (instance.status.is_active(), run, version, graph, node, step)
        else {
            update!(escalation {
                status: EscalationStatus::Cancelled,
                cancelled_at: Some(crate::time::now())
            })
            .await?;
            return Ok(());
        };
        let subject = if instance.subject_type.is_some() {
            runtime::subject(&instance).await?
        } else {
            None
        };
        let owner = runtime::owner(&instance).await?;
        let context = runtime::context(
            &instance,
            &run,
            &version,
            Arc::clone(&graph),
            &node,
            subject,
            owner.clone(),
            None,
        )
        .await?;
        let actions: Vec<Map<String, Value>> = crate::php::list(Some(&escalation.actions))
            .iter()
            .filter_map(crate::graph::php_object)
            .collect();
        let level = escalation.level;
        let mut failed: Option<StepError> = None;
        let ran = db::transaction(async |_| {
            for (index, action) in actions.iter().enumerate() {
                if let Err(error) = self::action(&context, &step, &node, action, level, index).await {
                    failed = Some(error);
                    return Err(laravel::Error::msg("workflows: escalation action failed"));
                }
            }
            Ok(())
        })
        .await;
        if let Err(error) = ran {
            let error = failed.unwrap_or(StepError::Other(error));
            let failure = super::map(error).await;
            return on_failure(&instance, &run, &mut escalation, &node, &graph, &step, failure).await;
        }
        let now = crate::time::now();
        let attempts = escalation.attempts + 1;
        update!(escalation {
            status: EscalationStatus::Fired,
            fired_at: Some(now),
            attempts: attempts
        })
        .await?;
        let first = StepRun::query()
            .filter(StepRun::id.eq(escalation.step_run_id))
            .filter(StepRun::deleted_at.is_null())
            .first()
            .await?;
        let Some(first) = first else {
            return Err(laravel::Error::from(StepError::failed(
                FailureCode::StepMissing.as_str(),
                FailureCode::VersionMissing.message(&[]),
            )));
        };
        let calendar = waits::for_graph(&graph);
        waits::level(
            &instance,
            &first,
            &node,
            level + 1,
            now,
            &runtime::timezone(&version),
            calendar.as_deref(),
            owner.as_ref(),
        )
        .await?;
        let run_as = runtime::actor(&instance).await;
        EscalationTriggered {
            instance: instance.clone(),
            step_run: run,
            level,
            actions,
            actor: instance_ref(&instance),
            run_as,
        }
        .dispatch()
        .await?;
        Ok(())
    }))
    .await
}

async fn action(
    context: &StepContext,
    step: &Arc<dyn StepType>,
    node: &Node,
    action: &Map<String, Value>,
    level: i64,
    index: usize,
) -> Result<(), StepError> {
    let kind = action.get("type").and_then(Value::as_str).unwrap_or_default();
    let key = format!("esc:{}:{level}:{index}", context.idempotency_key());
    let ability = if kind == "reassign" { step.ability() } else { None };
    crate::steps::authorize(
        context.actor(),
        ability.as_deref(),
        context.subject(),
        node,
        context.instance(),
        Vec::new(),
    )
    .await?;
    if kind == "reassign" {
        let parties = PartyReference::list(action.get("to"));
        let step = Arc::clone(step);
        context
            .once(&format!("reassign:{level}:{index}"), || async move {
                if let Some(Err(error)) = step.reassign(context, &parties).await {
                    return Err(error);
                }
                Ok(Value::Bool(true))
            })
            .await?;
        return Ok(());
    }
    if kind == "start_workflow" {
        return start_workflow(context, action, &key).await;
    }
    match escalation_actions().await.find(kind) {
        Some(registered) => registered.run(context, action, &key).await,
        None => Err(StepError::because(
            FailureCode::UnknownEscalationAction,
            &[("action", kind.to_owned())],
        )),
    }
}

async fn start_workflow(context: &StepContext, action: &Map<String, Value>, key: &str) -> Result<(), StepError> {
    let limit = WorkflowsConfig::current().max_depth.get();
    if context.instance().depth + 1 > limit {
        return Err(StepError::because(
            FailureCode::NestingDepthExceeded,
            &[("limit", limit.to_string())],
        ));
    }
    let owner = crate::models::WorkflowDefinition::query()
        .filter(crate::models::WorkflowDefinition::id.eq(context.instance().definition_id))
        .first()
        .await?
        .and_then(|definition| definition.owner());
    let definition_key = action
        .get("definition")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let child = super::definitions::query(owner.as_ref(), false)
        .filter(crate::models::WorkflowDefinition::key.eq(definition_key.clone()))
        .first()
        .await?;
    let subject = if child.as_ref().is_some_and(|child| child.subject_key.is_none()) {
        None
    } else {
        context.subject().cloned()
    };
    let mut data = StartData::new(definition_key)
        .subject_model(subject)
        .owner(owner)
        .by(context.actor().user.clone())
        .idempotency_key(key);
    data.parent = Some(context.step_run().clone());
    data.internal_key = true;
    let result = match super::instances::start(data).await {
        Ok(result) => result,
        Err(crate::WorkflowsError::Framework(error)) => return Err(StepError::Other(error)),
        Err(error) => return Err(StepError::failed(error.code(), error.to_string())),
    };
    crate::steps::assert_not_refused(&result)
}

#[allow(clippy::too_many_arguments)]
async fn on_failure(
    instance: &WorkflowInstance,
    run: &StepRun,
    escalation: &mut WorkflowEscalation,
    node: &Node,
    graph: &crate::graph::Graph,
    step: &Arc<dyn StepType>,
    failure: StepFailure,
) -> laravel::Result<()> {
    let policy = super::retry_policy(node, graph, Some(step));
    let attempts = escalation.attempts + 1;
    let code: String = failure.code.chars().take(64).collect();
    if failure.retryable && attempts < policy.max_attempts {
        let now = crate::time::now();
        let due = now
            .checked_add(laravel::time::SignedDuration::from_secs(super::retry_delay(
                &policy,
                attempts + 1,
            )))
            .unwrap_or(now);
        update!(escalation {
            attempts: attempts,
            error_code: Some(code),
            error_message: Some(failure.message.clone()),
            status: EscalationStatus::Pending,
            claim_token: None,
            due_at: due,
        })
        .await?;
        return Ok(());
    }
    update!(escalation {
        attempts: attempts,
        error_code: Some(code),
        error_message: Some(failure.message.clone()),
        status: EscalationStatus::Failed,
    })
    .await?;
    let run_as = runtime::actor(instance).await;
    EscalationFailed {
        instance: instance.clone(),
        step_run: run.clone(),
        level: escalation.level,
        code: failure.code,
        actor: instance_ref(instance),
        run_as,
    }
    .dispatch()
    .await?;
    Ok(())
}

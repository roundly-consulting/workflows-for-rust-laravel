//! Recording an attempt's result (the PHP `RecordStepResultAction` + `CancelHook`).

use crate::keys::WorkflowId;
use std::sync::Arc;

use laravel::db;
use laravel::model::update;
use serde_json::{Map, Value};

use super::advancer::{self, After};
use super::attempts::Outcome;
use super::{StepFailure, runtime, waits};
use crate::data::Signal;
use crate::enums::{InstanceStatus, SignalKind, StepRunStatus, WaitStatus};
use crate::error::Result;
use crate::events::{InstanceWaiting, StepCompleted, StepFailed, instance_ref};
use crate::failure::FailureCode;
use crate::graph::{Graph, Node};
use crate::models::{StepRun, WorkflowInstance, WorkflowVersion, WorkflowWait};
use crate::steps::{StepResult, catalogue};

/// Locks the instance and the attempt (in that order, as every writer does).
pub(crate) async fn lock(instance: WorkflowId, run: WorkflowId) -> Result<(Option<WorkflowInstance>, Option<StepRun>)> {
    let instance = WorkflowInstance::query()
        .filter(WorkflowInstance::id.eq(instance))
        .filter(WorkflowInstance::deleted_at.is_null())
        .lock_for_update()
        .first()
        .await?;
    let run = StepRun::query()
        .filter(StepRun::id.eq(run))
        .filter(StepRun::deleted_at.is_null())
        .lock_for_update()
        .first()
        .await?;
    Ok((instance, run))
}

fn merged(existing: Option<&Value>, output: &Map<String, Value>) -> Value {
    let mut merged = crate::php::map(existing);
    for (key, value) in output {
        merged.insert(key.clone(), value.clone());
    }
    crate::models::stored(merged)
}

/// Records the result of the attempt claimed with `token`.
pub(crate) async fn execute(
    instance: WorkflowId,
    run: WorkflowId,
    token: String,
    outcome: Outcome,
    signal: Option<Signal>,
) -> laravel::Result<()> {
    let mut after = Vec::new();
    // `committed`: a failing host listener of `StepCompleted` & co. never skips the advance.
    Box::pin(crate::support::committed(async || {
        let (Some(mut instance), Some(mut run)) = lock(instance, run).await? else {
            return Ok(());
        };
        if run.status != StepRunStatus::Running || run.claim_token.as_deref() != Some(token.as_str()) {
            tracing::info!(
                step_run = %run.id,
                status = run.status.as_str(),
                "workflows: stale step result discarded"
            );
            return Ok(());
        }
        if !instance.status.is_active() {
            let output = match &outcome {
                Outcome::Done(Ok(result)) if !result.output.is_empty() && super::output_valid(&result.output) => {
                    Some(merged(run.output.as_ref(), &result.output))
                }
                _ => run.output.clone(),
            };
            update!(run {
                status: StepRunStatus::Cancelled,
                finished_at: Some(crate::time::now()),
                output: output
            })
            .await?;
            cancel_hook(&instance, &run).await;
            return Ok(());
        }
        let result = outcome.resolve().await;
        apply(&mut instance, &mut run, result, signal.as_ref(), &mut after).await?;
        Ok(())
    }))
    .await?;
    advancer::flush(after).await
}

/// Fails a running attempt whose lease lapsed (a lost worker). Returns whether it did.
pub(crate) async fn fail_expired(
    run: WorkflowId,
    failure: StepFailure,
    now: Option<crate::time::Timestamp>,
) -> laravel::Result<bool> {
    let now = now.unwrap_or_else(crate::time::now);
    let Some(found) = StepRun::query().filter(StepRun::id.eq(run)).first().await? else {
        return Ok(false);
    };
    let mut after = Vec::new();
    let failed = Box::pin(crate::support::committed(async || {
        let (Some(mut instance), Some(mut locked)) = lock(found.instance_id, found.id).await? else {
            return Ok(false);
        };
        if locked.status != StepRunStatus::Running || locked.lease_until.is_none_or(|lease| lease >= now) {
            return Ok(false);
        }
        if !instance.status.is_active() {
            update!(locked {
                status: StepRunStatus::Cancelled
            })
            .await?;
            cancel_hook(&instance, &locked).await;
            return Ok(false);
        }
        apply(&mut instance, &mut locked, Err(failure), None, &mut after).await?;
        Ok(true)
    }))
    .await?;
    advancer::flush(after).await?;
    Ok(failed)
}

/// Lets the step clean up after a cancelled attempt; errors are swallowed (PHP `CancelHook`).
pub(crate) async fn cancel_hook(instance: &WorkflowInstance, run: &StepRun) {
    let Ok(Some(version)) = runtime::version(instance).await else {
        return;
    };
    let graph = Arc::new(version.parsed_graph());
    let Some(node) = graph.node(&run.node_id).cloned() else {
        return;
    };
    let Some(step) = catalogue().await.find(&node.kind) else {
        return;
    };
    let subject = if instance.subject_type.is_some() {
        runtime::subject(instance).await.ok().flatten()
    } else {
        None
    };
    let owner = runtime::owner(instance).await.ok().flatten();
    if let Ok(context) = runtime::context(instance, run, &version, graph, &node, subject, owner, None).await {
        // A savepoint: on PostgreSQL a failed statement would otherwise abort the caller's
        // transaction, and the cancel would fail after all.
        if let Err(error) = db::transaction(async |_| step.cancel(&context).await).await {
            tracing::warn!(step_run = %run.id, error = %error, "workflows: a step's cancel hook failed");
        }
    }
}

async fn apply(
    instance: &mut WorkflowInstance,
    run: &mut StepRun,
    result: std::result::Result<StepResult, StepFailure>,
    signal: Option<&Signal>,
    after: &mut Vec<After>,
) -> Result<()> {
    let version = runtime::version(instance).await?;
    let graph = version.as_ref().map(WorkflowVersion::parsed_graph);
    let node = graph.as_ref().and_then(|graph| graph.node(&run.node_id).cloned());
    let (Some(version), Some(graph), Some(node)) = (version, graph, node) else {
        let failure = match (&result, runtime::version(instance).await?.is_some()) {
            (Err(failure), true) => failure.clone(),
            _ => StepFailure::because(FailureCode::VersionMissing, &[]),
        };
        fail_run(run, &failure).await?;
        let node = run.node_id.clone();
        return advancer::fail(
            instance,
            &failure.code,
            &failure.message,
            Some(&node),
            after,
            failure.details,
        )
        .await;
    };
    let result = match result {
        Ok(result) if result.is_fail() => Err(StepFailure::permanent(
            result.failure_code.clone().unwrap_or_default(),
            result.failure_message.clone().unwrap_or_default(),
            result.failure_details.clone(),
        )),
        Ok(result) if !super::output_valid(&result.output) => {
            Err(StepFailure::because(FailureCode::InvalidOutput, &[]))
        }
        other => other,
    };
    match result {
        Err(failure) => self::failure(instance, run, &graph, &node, failure, after).await,
        Ok(result) if result.is_wait() => wait(instance, run, &version, &graph, &node, result, signal, after).await,
        Ok(result) => complete(instance, run, &graph, &node, result, after).await,
    }
}

async fn complete(
    instance: &mut WorkflowInstance,
    run: &mut StepRun,
    graph: &Graph,
    node: &Node,
    result: StepResult,
    after: &mut Vec<After>,
) -> Result<()> {
    let output = merged(run.output.as_ref(), &result.output);
    update!(run {
        status: StepRunStatus::Completed,
        outcome: Some(advancer::limit(&result.outcome, 32)),
        output: Some(output),
        finished_at: Some(crate::time::now()),
    })
    .await?;
    advancer::retire_waits_and_escalations(instance.id, Some(run.id)).await?;
    advancer::retire_escalations(run).await?;
    let run_as = runtime::actor(instance).await;
    StepCompleted {
        instance: instance.clone(),
        step_run: run.clone(),
        outcome: result.outcome.clone(),
        actor: instance_ref(instance),
        run_as,
    }
    .dispatch()
    .await?;
    if node.kind == "end" {
        return advancer::end(instance, run, node, after).await;
    }
    let Some(edge) = graph.edge_for(&node.id, &result.outcome) else {
        let message =
            FailureCode::MissingOutcomeEdge.message(&[("node", node.id.clone()), ("outcome", result.outcome.clone())]);
        return advancer::fail(
            instance,
            FailureCode::MissingOutcomeEdge.as_str(),
            &message,
            Some(&node.id),
            after,
            None,
        )
        .await;
    };
    let target = edge.to.clone();
    Box::pin(advancer::advance(instance, graph, &target, after)).await
}

#[allow(clippy::too_many_arguments)]
async fn wait(
    instance: &mut WorkflowInstance,
    run: &mut StepRun,
    version: &WorkflowVersion,
    graph: &Graph,
    node: &Node,
    result: StepResult,
    signal: Option<&Signal>,
    after: &mut Vec<After>,
) -> Result<()> {
    let output = merged(run.output.as_ref(), &result.output);
    update!(run {
        status: StepRunStatus::Waiting,
        output: Some(output)
    })
    .await?;
    let lock_version = instance.lock_version + 1;
    update!(instance {
        status: InstanceStatus::Waiting,
        current_node_id: Some(node.id.clone()),
        lock_version: lock_version,
    })
    .await?;
    let existing = waits::pending(run.id).await?;
    for claimed in &existing {
        if claimed.status == WaitStatus::Claimed {
            after.push(After::Resume {
                run: run.id,
                wait: Some(claimed.id),
                kind: waits::signal_kind(claimed.kind),
            });
        }
    }
    if signal.is_some_and(|signal| signal.kind == SignalKind::Probe) && !existing.is_empty() {
        return Ok(());
    }
    let owner = runtime::owner(instance).await?;
    let timezone = runtime::timezone(version);
    let calendar = waits::for_graph(graph);
    let created = match &result.wait {
        Some(spec) => waits::create(instance, run, spec, &timezone, calendar.as_deref(), owner.as_ref()).await?,
        None => Vec::new(),
    };
    if catalogue()
        .await
        .find(&node.kind)
        .is_some_and(|step| step.supports_escalations())
    {
        waits::escalate(instance, run, node, &timezone, calendar.as_deref(), owner.as_ref()).await?;
    }
    let run_as = runtime::actor(instance).await;
    InstanceWaiting {
        instance: instance.clone(),
        step_run: run.clone(),
        waits: created,
        actor: instance_ref(instance),
        run_as,
    }
    .dispatch()
    .await?;
    if result.wait.as_ref().is_some_and(|spec| spec.probe) {
        update!(run {
            probe_pushed_at: Some(crate::time::now())
        })
        .await?;
        after.push(After::Resume {
            run: run.id,
            wait: None,
            kind: SignalKind::Probe,
        });
    }
    Ok(())
}

async fn failure(
    instance: &mut WorkflowInstance,
    run: &mut StepRun,
    graph: &Graph,
    node: &Node,
    failure: StepFailure,
    after: &mut Vec<After>,
) -> Result<()> {
    fail_run(run, &failure).await?;
    let step = catalogue().await.find(&node.kind);
    let policy = super::retry_policy(node, graph, step.as_ref());
    let run_as = runtime::actor(instance).await;
    let retrying = failure.retryable && run.attempt < policy.max_attempts;
    if !retrying {
        advancer::retire_waits_and_escalations(instance.id, Some(run.id)).await?;
    }
    if retrying {
        let now = crate::time::now();
        let mut due = now
            .checked_add(laravel::time::SignedDuration::from_secs(super::retry_delay(
                &policy,
                run.attempt + 1,
            )))
            .unwrap_or(now);
        if let Some(retry_after) = failure.retry_after
            && retry_after > due
        {
            due = retry_after;
        }
        let mut next = advancer::create_run(
            instance,
            node,
            run.attempt + 1,
            Some(run.visit),
            Some(run.idempotency_key.clone()),
        )
        .await?;
        if run.resume_signal.is_some() {
            let (signal, input, output) = (run.resume_signal.clone(), run.input.clone(), run.output.clone());
            update!(next {
                scheduled_for: Some(due),
                resume_signal: signal,
                input: input,
                output: output
            })
            .await?;
        } else {
            update!(next {
                scheduled_for: Some(due)
            })
            .await?;
        }
        // A one-shot event that claimed its wait while this attempt ran is handed to the retry,
        // which delivers it once it waits again; everything else of the attempt is retired.
        update!(WorkflowWait::query()
            .filter(WorkflowWait::step_run_id.eq(run.id))
            .filter(WorkflowWait::status.eq(WaitStatus::Claimed)) {
            step_run_id: next.id,
        })
        .await?;
        advancer::retire_waits_and_escalations(instance.id, Some(run.id)).await?;
        waits::retry(instance, &next, due).await?;
        let lock_version = instance.lock_version + 1;
        update!(instance {
            status: InstanceStatus::Running,
            lock_version: lock_version
        })
        .await?;
        StepFailed {
            instance: instance.clone(),
            step_run: run.clone(),
            code: failure.code.clone(),
            will_retry: true,
            actor: instance_ref(instance),
            run_as,
            details: failure.details.clone(),
        }
        .dispatch()
        .await?;
        return Ok(());
    }
    advancer::retire_escalations(run).await?;
    StepFailed {
        instance: instance.clone(),
        step_run: run.clone(),
        code: failure.code.clone(),
        will_retry: false,
        actor: instance_ref(instance),
        run_as,
        details: failure.details.clone(),
    }
    .dispatch()
    .await?;
    advancer::fail(
        instance,
        &failure.code,
        &failure.message,
        Some(&node.id),
        after,
        failure.details,
    )
    .await
}

async fn fail_run(run: &mut StepRun, failure: &StepFailure) -> Result<()> {
    let details = failure
        .details
        .clone()
        .map(crate::models::stored)
        .or_else(|| run.error_details.clone());
    update!(run {
        status: StepRunStatus::Failed,
        error_code: Some(advancer::limit(&failure.code, 64)),
        error_message: Some(failure.message.clone()),
        error_retryable: Some(failure.retryable),
        finished_at: Some(crate::time::now()),
        error_details: details,
    })
    .await?;
    Ok(())
}

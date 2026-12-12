//! Moving an instance along its graph (the PHP `Advancer`).

use crate::keys::WorkflowId;
use laravel::model::{create, update};
use serde_json::{Map, Value};

use super::runtime;
use crate::config::WorkflowsConfig;
use crate::enums::{EscalationStatus, InstanceStatus, SignalKind, StepRunStatus, WaitStatus};
use crate::error::Result;
use crate::events::{InstanceCompleted, InstanceFailed, instance_ref};
use crate::failure::FailureCode;
use crate::graph::{Graph, Node};
use crate::models::{StepRun, WorkflowEscalation, WorkflowInstance, WorkflowWait};

/// Engine work that runs once the writing transaction commits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum After {
    RunStep(WorkflowId),
    Resume {
        run: WorkflowId,
        wait: Option<WorkflowId>,
        kind: SignalKind,
    },
    SignalParent {
        key: String,
        status: String,
    },
}

/// Runs the queued follow-up work, in order.
pub(crate) async fn flush(after: Vec<After>) -> laravel::Result<()> {
    for work in after {
        match work {
            After::RunStep(run) => super::queue::run_step(run).await?,
            After::Resume { run, wait, kind } => super::queue::resume(run, wait, kind).await?,
            After::SignalParent { key, status } => {
                let mut payload = Map::new();
                payload.insert("status".to_owned(), Value::String(status));
                super::signals::send(&key, None, payload, None, true).await?;
            }
        }
    }
    Ok(())
}

/// `str_limit($text, $limit, '')` on characters.
pub(crate) fn limit(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

/// `wf:<ulid>:<node>:<visit>`, capped at 100.
pub(crate) fn key(instance: &WorkflowInstance, node: &str, visit: i64) -> String {
    limit(&format!("wf:{}:{node}:{visit}", instance.ulid.to_lowercase()), 100)
}

/// The step limit: the config's, lowered by the graph's `limits.max_steps`.
pub(crate) fn max_steps(graph: &Graph) -> i64 {
    let limit = WorkflowsConfig::current().max_steps.get();
    match graph
        .setting("limits")
        .and_then(|limits| limits.get("max_steps"))
        .and_then(Value::as_i64)
    {
        Some(lower) if lower > 0 => limit.min(lower),
        _ => limit,
    }
}

/// Moves to `target`.
pub(crate) async fn advance(
    instance: &mut WorkflowInstance,
    graph: &Graph,
    target: &str,
    after: &mut Vec<After>,
) -> Result<()> {
    let Some(node) = graph.node(target).cloned() else {
        let message = FailureCode::MissingEdge.message(&[("node", target.to_owned())]);
        return fail(
            instance,
            FailureCode::MissingEdge.as_str(),
            &message,
            Some(target),
            after,
            None,
        )
        .await;
    };
    let limit = max_steps(graph);
    if instance.steps_count + 1 > limit {
        let message = FailureCode::StepLimitExceeded.message(&[("limit", limit.to_string())]);
        return fail(
            instance,
            FailureCode::StepLimitExceeded.as_str(),
            &message,
            Some(target),
            after,
            None,
        )
        .await;
    }
    let mut run = create_run(instance, &node, 1, None, None).await?;
    let steps = instance.steps_count + 1;
    let version = instance.lock_version + 1;
    update!(instance {
        current_node_id: Some(target.to_owned()),
        steps_count: steps,
        status: InstanceStatus::Running,
        lock_version: version,
    })
    .await?;
    if node.kind == "end" {
        return end(instance, &mut run, &node, after).await;
    }
    after.push(After::RunStep(run.id));
    Ok(())
}

/// Creates a queued attempt of `node`.
pub(crate) async fn create_run(
    instance: &WorkflowInstance,
    node: &Node,
    attempt: i64,
    visit: Option<i64>,
    key: Option<String>,
) -> Result<StepRun> {
    let visit = if let Some(visit) = visit {
        visit
    } else {
        let count = StepRun::query()
            .filter(StepRun::instance_id.eq(instance.id))
            .filter(StepRun::node_id.eq(node.id.clone()))
            .filter(StepRun::attempt.eq(1_i64))
            .count()
            .await?;
        i64::try_from(count).unwrap_or(i64::MAX) + 1
    };
    let key = key.unwrap_or_else(|| self::key(instance, &node.id, visit));
    Ok(create!(StepRun {
        instance_id: instance.id,
        node_id: node.id.clone(),
        node_type: node.kind.clone(),
        visit: visit,
        attempt: attempt,
        status: StepRunStatus::Queued,
        idempotency_key: key,
    })
    .await?)
}

/// Completes (or fails, for `status: failed`) at an `end` node.
pub(crate) async fn end(
    instance: &mut WorkflowInstance,
    run: &mut StepRun,
    node: &Node,
    after: &mut Vec<After>,
) -> Result<()> {
    let now = crate::time::now();
    // PHP stores an empty config as `[]`.
    let input = crate::failure::php_value(Value::Object(crate::steps::unresolved(Some(node))));
    update!(run {
        status: StepRunStatus::Completed,
        outcome: Some("end".to_owned()),
        input: Some(input),
        started_at: Some(now),
        finished_at: Some(now),
    })
    .await?;
    if node.config.get("status").and_then(Value::as_str) == Some("failed") {
        let message = match node.config.get("reason").and_then(Value::as_str) {
            Some(reason) if !reason.is_empty() => reason.to_owned(),
            _ => FailureCode::EndedByGraph.message(&[]),
        };
        return fail(
            instance,
            FailureCode::EndedByGraph.as_str(),
            &message,
            Some(&node.id),
            after,
            None,
        )
        .await;
    }
    let version = instance.lock_version + 1;
    update!(instance {
        status: InstanceStatus::Completed,
        current_node_id: Some(node.id.clone()),
        ended_at: Some(now),
        lock_version: version,
    })
    .await?;
    let run_as = runtime::actor(instance).await;
    InstanceCompleted {
        instance: instance.clone(),
        actor: instance_ref(instance),
        run_as,
    }
    .dispatch()
    .await?;
    signal_parent(instance, after);
    Ok(())
}

/// Fails the instance.
pub(crate) async fn fail(
    instance: &mut WorkflowInstance,
    code: &str,
    message: &str,
    node: Option<&str>,
    after: &mut Vec<After>,
    details: Option<Map<String, Value>>,
) -> Result<()> {
    let version = instance.lock_version + 1;
    let stored = details
        .clone()
        .map(crate::models::stored)
        .or_else(|| instance.failure_details.clone());
    update!(instance {
        status: InstanceStatus::Failed,
        failure_code: Some(limit(code, 64)),
        failure_message: Some(message.to_owned()),
        failed_node_id: node.map(str::to_owned),
        ended_at: Some(crate::time::now()),
        lock_version: version,
        failure_details: stored,
    })
    .await?;
    retire_waits_and_escalations(instance.id, None).await?;
    let run_as = runtime::actor(instance).await;
    InstanceFailed {
        instance: instance.clone(),
        code: code.to_owned(),
        message: message.to_owned(),
        node: node.map(str::to_owned),
        actor: instance_ref(instance),
        run_as,
        details,
    }
    .dispatch()
    .await?;
    signal_parent(instance, after);
    Ok(())
}

/// Cancels the open waits (of one attempt, or all with the escalations).
pub(crate) async fn retire_waits_and_escalations(instance: WorkflowId, run: Option<WorkflowId>) -> Result<()> {
    let now = Some(crate::time::now());
    let mut waits = WorkflowWait::query()
        .filter(WorkflowWait::instance_id.eq(instance))
        .filter(WorkflowWait::status.is_in([WaitStatus::Pending, WaitStatus::Claimed]));
    if let Some(run) = run {
        waits = waits.filter(WorkflowWait::step_run_id.eq(run));
    }
    update!(waits {
        status: WaitStatus::Cancelled,
        updated_at: now
    })
    .await?;
    if run.is_none() {
        let escalations = WorkflowEscalation::query()
            .filter(WorkflowEscalation::instance_id.eq(instance))
            .filter(WorkflowEscalation::status.is_in([EscalationStatus::Pending, EscalationStatus::Claimed]));
        update!(escalations {
            status: EscalationStatus::Cancelled,
            cancelled_at: now,
            updated_at: now
        })
        .await?;
    }
    Ok(())
}

/// Cancels the open escalations of a node visit.
pub(crate) async fn retire_escalations(run: &StepRun) -> Result<()> {
    let now = Some(crate::time::now());
    let runs: Vec<WorkflowId> = StepRun::query()
        .filter(StepRun::instance_id.eq(run.instance_id))
        .filter(StepRun::node_id.eq(run.node_id.clone()))
        .filter(StepRun::visit.eq(run.visit))
        .pluck(StepRun::id)
        .await?;
    let escalations = WorkflowEscalation::query()
        .filter(WorkflowEscalation::step_run_id.is_in(runs))
        .filter(WorkflowEscalation::status.is_in([EscalationStatus::Pending, EscalationStatus::Claimed]));
    update!(escalations {
        status: EscalationStatus::Cancelled,
        cancelled_at: now,
        updated_at: now
    })
    .await?;
    Ok(())
}

fn signal_parent(instance: &WorkflowInstance, after: &mut Vec<After>) {
    if instance.parent_instance_id.is_none() {
        return;
    }
    after.push(After::SignalParent {
        key: format!("@instance.{}.ended", instance.ulid.to_lowercase()),
        status: instance.status.as_str().to_owned(),
    });
}

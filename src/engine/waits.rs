//! Wait and escalation rows (the PHP `Waits`).

use crate::keys::WorkflowId;
use laravel::model::create;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value, json};

use crate::calendars::add_duration;
use crate::config::WorkflowsConfig;
use crate::enums::{EscalationStatus, SignalKind, WaitKind, WaitStatus};
use crate::error::Result;
use crate::graph::{Graph, Node};
use crate::models::{StepRun, WorkflowEscalation, WorkflowInstance, WorkflowWait};
use crate::steps::WaitSpec;
use crate::time::{Duration, Timestamp};

#[derive(Default)]
struct Row {
    due_at: Option<Timestamp>,
    event_key: Option<String>,
    matching: Option<Value>,
    condition: Option<Value>,
    outcome: Option<String>,
    payload: Option<Value>,
}

async fn row(instance: &WorkflowInstance, run: &StepRun, kind: WaitKind, row: Row) -> Result<WorkflowWait> {
    Ok(create!(WorkflowWait {
        instance_id: instance.id,
        step_run_id: run.id,
        kind: kind,
        status: WaitStatus::Pending,
        due_at: row.due_at,
        event_key: row.event_key,
        matching: row.matching,
        condition: row.condition,
        outcome: row.outcome,
        payload: row.payload,
    })
    .await?)
}

/// The rows a wait spec creates.
pub(crate) async fn create(
    instance: &WorkflowInstance,
    run: &StepRun,
    spec: &WaitSpec,
    timezone: &str,
    calendar: Option<&str>,
    owner: Option<&ModelRef>,
) -> Result<Vec<WorkflowWait>> {
    let now = crate::time::now();
    let mut waits = Vec::new();
    if let Some(until) = spec.until {
        waits.push(
            row(
                instance,
                run,
                WaitKind::Timer,
                Row {
                    due_at: Some(until),
                    ..Row::default()
                },
            )
            .await?,
        );
    }
    if let Some(event) = &spec.event {
        let matching = if spec.matching.is_empty() {
            json!({"subject": true})
        } else {
            Value::Object(spec.matching.clone())
        };
        let fields = Row {
            event_key: Some(event.clone()),
            matching: Some(crate::failure::php_value(matching)),
            ..Row::default()
        };
        waits.push(row(instance, run, WaitKind::Event, fields).await?);
    }
    if let Some(condition) = &spec.condition {
        let poll = match &spec.poll {
            Some(poll) => add_duration(poll, now, timezone, calendar, owner).await?,
            None => now
                .checked_add(laravel::time::SignedDuration::from_mins(15))
                .unwrap_or(now),
        };
        let seconds = (poll.as_second() - now.as_second()).abs().max(60);
        let fields = Row {
            condition: Some(crate::failure::php_value(Value::Object(condition.clone()))),
            due_at: Some(poll),
            payload: Some(json!({"poll_seconds": seconds})),
            ..Row::default()
        };
        waits.push(row(instance, run, WaitKind::Condition, fields).await?);
    }
    let timeout = match (spec.timeout_at, &spec.timeout) {
        (Some(at), _) => Some(at),
        (None, Some(after)) => Some(add_duration(after, now, timezone, calendar, owner).await?),
        (None, None) => None,
    };
    if let Some(timeout) = timeout {
        let fields = Row {
            due_at: Some(timeout),
            outcome: Some(spec.timeout_outcome.clone()),
            ..Row::default()
        };
        waits.push(row(instance, run, WaitKind::Timeout, fields).await?);
    }
    for timer in &spec.timers {
        waits.push(
            row(
                instance,
                run,
                WaitKind::Timer,
                Row {
                    due_at: Some(*timer),
                    ..Row::default()
                },
            )
            .await?,
        );
    }
    Ok(waits)
}

/// The retry timer of a re-queued attempt.
pub(crate) async fn retry(instance: &WorkflowInstance, run: &StepRun, due: Timestamp) -> Result<WorkflowWait> {
    row(
        instance,
        run,
        WaitKind::Retry,
        Row {
            due_at: Some(due),
            ..Row::default()
        },
    )
    .await
}

/// Opens the first escalation level of a waiting node visit (once per visit).
pub(crate) async fn escalate(
    instance: &WorkflowInstance,
    run: &StepRun,
    node: &Node,
    timezone: &str,
    calendar: Option<&str>,
    owner: Option<&ModelRef>,
) -> Result<Option<WorkflowEscalation>> {
    if node.escalations.is_empty() {
        return Ok(None);
    }
    let visit_runs = StepRun::query()
        .filter(StepRun::instance_id.eq(instance.id))
        .filter(StepRun::node_id.eq(run.node_id.clone()))
        .filter(StepRun::visit.eq(run.visit))
        .order_by(StepRun::id.asc())
        .get()
        .await?;
    let first = visit_runs
        .iter()
        .find(|candidate| candidate.attempt == 1)
        .cloned()
        .unwrap_or_else(|| run.clone());
    let ids: Vec<WorkflowId> = visit_runs.iter().map(|candidate| candidate.id).collect();
    let latest = WorkflowEscalation::query()
        .filter(WorkflowEscalation::step_run_id.is_in(ids))
        .order_by(WorkflowEscalation::id.desc())
        .first()
        .await?;
    match latest {
        None => {
            let from = first.started_at.unwrap_or_else(crate::time::now);
            level(instance, &first, node, 1, from, timezone, calendar, owner).await
        }
        Some(latest) if latest.status == EscalationStatus::Cancelled => {
            let from = run.started_at.unwrap_or_else(crate::time::now);
            level(instance, run, node, 1, from, timezone, calendar, owner).await
        }
        Some(_) => Ok(None),
    }
}

/// Opens escalation `level` of a node, due `after` from `from`.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn level(
    instance: &WorkflowInstance,
    run: &StepRun,
    node: &Node,
    level: i64,
    from: Timestamp,
    timezone: &str,
    calendar: Option<&str>,
    owner: Option<&ModelRef>,
) -> Result<Option<WorkflowEscalation>> {
    if level > WorkflowsConfig::current().escalations_max_levels.get() {
        return Ok(None);
    }
    let Some(config) = usize::try_from(level - 1)
        .ok()
        .and_then(|index| node.escalations.get(index))
    else {
        return Ok(None);
    };
    let actions: Vec<Value> = crate::php::list(config.get("actions"))
        .into_iter()
        .filter_map(|action| crate::graph::php_object(&action).map(Value::Object))
        .collect();
    let Some(after) = config.get("after").and_then(Duration::parse) else {
        return Ok(None);
    };
    let due = add_duration(&after, from, timezone, calendar, owner).await?;
    Ok(Some(
        create!(WorkflowEscalation {
            instance_id: instance.id,
            step_run_id: run.id,
            level: level,
            due_at: due,
            actions: crate::failure::php_value(Value::Array(actions)),
            status: EscalationStatus::Pending,
            attempts: 0_i64,
        })
        .await?,
    ))
}

/// The open waits of an attempt.
pub(crate) async fn pending(run: WorkflowId) -> Result<Vec<WorkflowWait>> {
    Ok(WorkflowWait::query()
        .filter(WorkflowWait::step_run_id.eq(run))
        .filter(WorkflowWait::status.is_in([WaitStatus::Pending, WaitStatus::Claimed]))
        .order_by(WorkflowWait::id.asc())
        .get()
        .await?)
}

/// The signal a wait kind resumes with.
pub(crate) const fn signal_kind(kind: WaitKind) -> SignalKind {
    match kind {
        WaitKind::Event => SignalKind::Event,
        WaitKind::Condition => SignalKind::Condition,
        WaitKind::Timeout => SignalKind::Timeout,
        _ => SignalKind::Timer,
    }
}

/// The graph's default calendar.
pub(crate) fn for_graph(graph: &Graph) -> Option<String> {
    graph.setting("calendar").and_then(Value::as_str).map(str::to_owned)
}

/// The `{key: value}` map of a matched-wait payload.
pub(crate) fn payload_of(wait: &WorkflowWait) -> Map<String, Value> {
    crate::php::map(wait.payload.as_ref())
}

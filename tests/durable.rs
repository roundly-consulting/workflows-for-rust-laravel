//! Durability, as the PHP twin's `Feature/DurableTest`: long waits, effects kept once across
//! retries, versions pinned per instance, delays, condition polls, sibling waits, reclaims,
//! retries, cancellation cascades and payload-filtered events.

// The fixtures key users, companies and documents by integers: the string-key builds run
// `string_keys.rs` instead.
#![cfg(not(any(
    feature = "uuid-keys",
    feature = "ulid-keys",
    feature = "uuid-owner-keys",
    feature = "ulid-owner-keys",
    feature = "uuid-subject-keys",
    feature = "ulid-subject-keys"
)))]
#![allow(clippy::too_many_lines)]

mod common;

use laravel::model::update;
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use serde_json::{Map, Value, json};
use workflows_for_rust_laravel::enums::{InstanceStatus, StepRunStatus, WaitKind, WaitStatus};
use workflows_for_rust_laravel::models::{
    StepRun, WorkflowIdempotencyKey, WorkflowInstance, WorkflowVersion, WorkflowWait,
};
use workflows_for_rust_laravel::subjects::host;
use workflows_for_rust_laravel::testing::{
    assert_completed_via, assert_failed_with, assert_waiting_at, travel_and_wake,
};
use workflows_for_rust_laravel::{WorkflowsError, workflows};

use common::steps::Task;
use common::{Document, document, graph, node, node_with, published};

fn at(app: &Application, instant: &str) {
    app.travel_to(instant.parse::<Timestamp>().expect("instant"));
}

/// Moves to `instant` and runs wake.
async fn wake_at(app: &Application, instant: &str) -> laravel::Result<workflows_for_rust_laravel::data::WakeReport> {
    at(app, instant);
    Ok(workflows().await.wake(None).await?)
}

fn flow(nodes: Vec<Value>, edges: &[(&str, &str, Option<&str>)], settings: Value) -> Value {
    let mut all = vec![node("start", "trigger", json!({"trigger": "manual"}))];
    all.extend(nodes);
    graph(all, edges, settings)
}

async fn start(key: &str) -> laravel::Result<WorkflowInstance> {
    workflows()
        .await
        .definition(key, None)
        .start(None)
        .dispatch()
        .await?
        .instance
        .ok_or_else(|| laravel::Error::msg("not started"))
}

async fn fresh(instance: &WorkflowInstance) -> laravel::Result<WorkflowInstance> {
    WorkflowInstance::query()
        .filter(WorkflowInstance::id.eq(instance.id))
        .first()
        .await?
        .ok_or_else(|| laravel::Error::msg("gone"))
}

async fn waits_of(instance: &WorkflowInstance) -> laravel::Result<Vec<WorkflowWait>> {
    WorkflowWait::query()
        .filter(WorkflowWait::instance_id.eq(instance.id))
        .order_by(WorkflowWait::id.asc())
        .get()
        .await
}

async fn runs_of(instance: &WorkflowInstance, node_id: &str) -> laravel::Result<Vec<StepRun>> {
    StepRun::query()
        .filter(StepRun::instance_id.eq(instance.id))
        .filter(StepRun::node_id.eq(node_id.to_owned()))
        .order_by(StepRun::attempt.asc())
        .get()
        .await
}

fn format_at(stamp: Option<Timestamp>, format: &str) -> String {
    stamp.map_or_default(|stamp| stamp.strftime(format).to_string())
}

#[laravel::test(app = common::create)]
async fn keeps_a_thirty_day_wait_until_it_is_due(app: Application) -> laravel::Result<()> {
    at(&app, "2026-11-02T09:00:00Z");
    published(
        "flow",
        flow(
            vec![
                node("wait", "delay", json!({"for": "P30D"})),
                node("spy", "acme.spy", json!([])),
                node("done", "end", json!([])),
            ],
            &[("start", "wait", None), ("wait", "spy", None), ("spy", "done", None)],
            Value::Null,
        ),
        None,
        None,
    )
    .await?;
    let instance = start("flow").await?;
    assert_waiting_at(&instance, "wait").await;
    wake_at(&app, "2026-12-02T08:59:00Z").await?;
    assert_waiting_at(&instance, "wait").await;
    assert!(runs_of(&instance, "spy").await?.is_empty());
    wake_at(&app, "2026-12-02T09:00:00Z").await?;
    assert_completed_via(&instance, &["start", "wait", "spy", "done"]).await;
    Ok(())
}

#[laravel::test(app = common::create)]
async fn does_not_duplicate_the_effect_of_a_retried_side_effect_step(app: Application) -> laravel::Result<()> {
    at(&app, "2026-11-02T09:00:00Z");
    published(
        "flow",
        flow(
            vec![
                node(
                    "task",
                    "acme.create_task",
                    json!({"title": "Review", "crash_after_effect": true}),
                ),
                node("done", "end", json!([])),
            ],
            &[("start", "task", None), ("task", "done", None)],
            Value::Null,
        ),
        None,
        Some("document"),
    )
    .await?;
    let instance = common::start("flow", &document(None).await?).await?;
    assert_eq!(fresh(&instance).await?.status, InstanceStatus::Running);
    assert_eq!(Task::query().count().await?, 1);
    travel_and_wake(&app, 1.minute()).await?;
    assert_completed_via(&instance, &["start", "task", "done"]).await;
    assert_eq!(Task::query().count().await?, 1);
    let attempts = runs_of(&instance, "task").await?;
    assert_eq!(
        attempts.iter().map(|run| run.status).collect::<Vec<_>>(),
        [StepRunStatus::Failed, StepRunStatus::Completed]
    );
    assert_eq!(attempts[0].idempotency_key, attempts[1].idempotency_key);
    let task = Task::query().first().await?.expect("task");
    assert_eq!(
        attempts[1].output.clone().unwrap_or_default()["task_id"],
        json!(task.id)
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn keeps_effect_keys_past_the_trigger_key_ttl_and_retries_without_a_second_effect(
    app: Application,
) -> laravel::Result<()> {
    at(&app, "2026-11-02T09:00:00Z");
    published(
        "flow",
        flow(
            vec![
                node(
                    "task",
                    "acme.create_task",
                    json!({"title": "Review", "fail_for_good": true}),
                ),
                node("done", "end", json!([])),
            ],
            &[("start", "task", None), ("task", "done", None)],
            Value::Null,
        ),
        None,
        Some("document"),
    )
    .await?;
    let instance = workflows()
        .await
        .definition("flow", None)
        .start(Some(host(document(None).await?)))
        .idempotency_key(Some("start:1".to_owned()))
        .dispatch()
        .await?
        .instance
        .ok_or_else(|| laravel::Error::msg("not started"))?;
    assert_failed_with(&instance, "downstream_refused", None).await;
    assert_eq!(Task::query().count().await?, 1);
    at(&app, "2027-01-15T09:00:00Z");
    workflows().await.prune().await?;
    let scopes: Vec<String> = WorkflowIdempotencyKey::query()
        .get()
        .await?
        .into_iter()
        .map(|key| key.scope)
        .collect();
    assert!(!scopes.iter().any(|scope| scope == "start"), "{scopes:?}");
    assert_eq!(scopes.iter().filter(|scope| *scope == "effect").count(), 1);
    workflows().await.instances().retry(fresh(&instance).await?).await?;
    // The retried attempt reads the kept effect: still one task.
    assert_eq!(Task::query().count().await?, 1);
    assert_eq!(runs_of(&instance, "task").await?.len(), 2);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn leaves_running_v1_instances_on_v1_when_v2_is_published(app: Application) -> laravel::Result<()> {
    at(&app, "2026-11-02T09:00:00Z");
    let v1 = flow(
        vec![
            node("wait", "wait", json!({"event": "doc.go"})),
            node("old", "acme.spy", json!({"mode": "ok"})),
            node("done", "end", json!([])),
        ],
        &[
            ("start", "wait", None),
            ("wait", "old", Some("received")),
            ("old", "done", None),
        ],
        Value::Null,
    );
    let v2 = flow(
        vec![
            node("wait", "wait", json!({"event": "doc.go"})),
            node("new", "acme.spy", json!({"mode": "ok", "v": 2})),
            node("done", "end", json!([])),
        ],
        &[
            ("start", "wait", None),
            ("wait", "new", Some("received")),
            ("new", "done", None),
        ],
        Value::Null,
    );
    published("flow", v1, None, None).await?;
    let old = start("flow").await?;
    let workflows = workflows().await;
    workflows.definition("flow", None).edit(v2, None).await?;
    workflows.definition("flow", None).publish(None).await?;
    let new = start("flow").await?;
    workflows.emit("doc.go", Map::new()).await?;
    assert_completed_via(&old, &["start", "wait", "old", "done"]).await;
    assert_completed_via(&new, &["start", "wait", "new", "done"]).await;
    let number = |instance: WorkflowInstance| async move {
        WorkflowVersion::query()
            .filter(WorkflowVersion::id.eq(instance.version_id))
            .first()
            .await
            .ok()
            .flatten()
            .map(|version| version.number)
    };
    assert_eq!(number(old).await, Some(1));
    assert_eq!(number(new).await, Some(2));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn proceeds_at_once_from_a_delay_already_due_and_fails_on_an_empty_date_field(
    app: Application,
) -> laravel::Result<()> {
    at(&app, "2026-11-02T09:00:00Z");
    published(
        "past",
        flow(
            vec![
                node("wait", "delay", json!({"until": "2026-01-01T00:00:00Z"})),
                node("done", "end", json!([])),
            ],
            &[("start", "wait", None), ("wait", "done", None)],
            Value::Null,
        ),
        None,
        None,
    )
    .await?;
    published(
        "field",
        flow(
            vec![
                node(
                    "wait",
                    "delay",
                    json!({"until_field": "subject.due_on", "offset": "-P1D"}),
                ),
                node("done", "end", json!([])),
            ],
            &[("start", "wait", None), ("wait", "done", None)],
            Value::Null,
        ),
        None,
        Some("document"),
    )
    .await?;
    assert_eq!(start("past").await?.status, InstanceStatus::Completed);
    let empty = common::start("field", &document(None).await?).await?;
    assert_failed_with(&empty, "delay_field_empty", None).await;
    let mut doc = document(None).await?;
    update!(doc {
        due_on: Some("2026-11-10T12:00:00Z".parse::<Timestamp>().expect("instant"))
    })
    .await?;
    let instance = common::start("field", &doc).await?;
    assert_waiting_at(&instance, "wait").await;
    let waits = waits_of(&instance).await?;
    assert_eq!(format_at(waits[0].due_at, "%Y-%m-%d %H:%M"), "2026-11-09 12:00");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn delays_by_business_days_on_the_weekdays_calendar(app: Application) -> laravel::Result<()> {
    at(&app, "2026-11-06T15:00:00Z");
    published(
        "flow",
        flow(
            vec![
                node("wait", "delay", json!({"for": {"amount": 2, "unit": "business_days"}})),
                node("done", "end", json!([])),
            ],
            &[("start", "wait", None), ("wait", "done", None)],
            json!({"calendar": "weekdays"}),
        ),
        None,
        None,
    )
    .await?;
    let instance = start("flow").await?;
    assert_eq!(format_at(waits_of(&instance).await?[0].due_at, "%a %H:%M"), "Tue 15:00");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn proceeds_at_once_from_a_condition_wait_already_true_else_waits_and_polls(
    app: Application,
) -> laravel::Result<()> {
    at(&app, "2026-11-02T09:00:00Z");
    published(
        "flow",
        flow(
            vec![
                node(
                    "wait",
                    "wait",
                    json!({"condition": {"field": "subject.priority", "op": "equals", "value": "high"}, "poll": "PT30M"}),
                ),
                node("done", "end", json!([])),
            ],
            &[("start", "wait", None), ("wait", "done", Some("met"))],
            Value::Null,
        ),
        None,
        Some("document"),
    )
    .await?;
    let mut high = document(None).await?;
    update!(high {
        priority: Some("high".to_owned())
    })
    .await?;
    assert_eq!(common::start("flow", &high).await?.status, InstanceStatus::Completed);
    let mut doc = document(None).await?;
    update!(doc {
        priority: Some("low".to_owned())
    })
    .await?;
    let instance = common::start("flow", &doc).await?;
    let poll = waits_of(&instance).await?.remove(0);
    assert_eq!(poll.kind, WaitKind::Condition);
    assert_eq!(format_at(poll.due_at, "%H:%M"), "09:30");
    wake_at(&app, "2026-11-02T09:30:00Z").await?;
    assert_eq!(fresh(&instance).await?.status, InstanceStatus::Waiting);
    let repolled = waits_of(&instance)
        .await?
        .into_iter()
        .find(|wait| wait.status == WaitStatus::Pending)
        .expect("pending poll");
    assert_eq!(format_at(repolled.due_at, "%H:%M"), "10:00");
    // Changed quietly (no model event): the next poll sees it.
    Document::query()
        .filter(Document::id.eq(doc.id))
        .update_values(laravel::db::Values::new().set("priority", "high"))
        .await?;
    wake_at(&app, "2026-11-02T10:00:00Z").await?;
    assert_eq!(fresh(&instance).await?.status, InstanceStatus::Completed);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn cancels_sibling_waits_when_one_fires(app: Application) -> laravel::Result<()> {
    at(&app, "2026-11-02T09:00:00Z");
    published(
        "flow",
        flow(
            vec![
                node("wait", "wait", json!({"event": "doc.go", "timeout": "PT1H"})),
                node("ok", "end", json!([])),
                node("late", "end", json!([])),
            ],
            &[
                ("start", "wait", None),
                ("wait", "ok", Some("received")),
                ("wait", "late", Some("timed_out")),
            ],
            Value::Null,
        ),
        None,
        None,
    )
    .await?;
    let first = start("flow").await?;
    workflows().await.emit("doc.go", Map::new()).await?;
    assert_completed_via(&first, &["start", "wait", "ok"]).await;
    let statuses = |waits: Vec<WorkflowWait>| {
        waits
            .into_iter()
            .map(|wait| (wait.kind, wait.status))
            .collect::<Vec<_>>()
    };
    let fired = statuses(waits_of(&first).await?);
    assert!(fired.contains(&(WaitKind::Event, WaitStatus::Fired)));
    assert!(fired.contains(&(WaitKind::Timeout, WaitStatus::Cancelled)));

    let second = start("flow").await?;
    travel_and_wake(&app, 1.hour()).await?;
    assert_completed_via(&second, &["start", "wait", "late"]).await;
    let timed = statuses(waits_of(&second).await?);
    assert!(timed.contains(&(WaitKind::Event, WaitStatus::Cancelled)));
    assert!(timed.contains(&(WaitKind::Timeout, WaitStatus::Fired)));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn cancels_a_wait_whose_step_has_moved_on(app: Application) -> laravel::Result<()> {
    at(&app, "2026-11-02T09:00:00Z");
    published(
        "flow",
        flow(
            vec![
                node("wait", "wait", json!({"event": "doc.go"})),
                node("done", "end", json!([])),
            ],
            &[("start", "wait", None), ("wait", "done", Some("received"))],
            Value::Null,
        ),
        None,
        None,
    )
    .await?;
    let instance = start("flow").await?;
    let wait = waits_of(&instance).await?.remove(0);
    let mut run = StepRun::query()
        .filter(StepRun::id.eq(wait.step_run_id))
        .first()
        .await?
        .expect("run");
    update!(run {
        status: StepRunStatus::Completed
    })
    .await?;
    workflows_for_rust_laravel::jobs::ResumeStepJob {
        step_run_id: wait.step_run_id,
        wait_id: Some(wait.id),
        kind: "event".to_owned(),
    }
    .dispatch()
    .await?;
    let wait = waits_of(&instance).await?.remove(0);
    assert_eq!(wait.status, WaitStatus::Cancelled);
    Ok(())
}

fn queued() -> Application {
    common::create_with(&[("WORKFLOWS_QUEUE_ENABLED", "on")])
}

fn spy_flow() -> Value {
    flow(
        vec![node("spy", "acme.spy", json!([])), node("done", "end", json!([]))],
        &[("start", "spy", None), ("spy", "done", None)],
        Value::Null,
    )
}

#[laravel::test(app = queued)]
async fn retries_an_attempt_whose_lease_expired(app: Application) -> laravel::Result<()> {
    at(&app, "2026-11-02T09:00:00Z");
    published("flow", spy_flow(), None, None).await?;
    let queue = laravel::queue::fake();
    let instance = start("flow").await?;
    let mut run = runs_of(&instance, "spy").await?.remove(0);
    let now = workflows_for_rust_laravel::time::now();
    update!(run {
        status: StepRunStatus::Running,
        claim_token: Some("CRASHED".to_owned()),
        lease_until: Some(now + 10.minutes()),
        started_at: Some(now)
    })
    .await?;
    let report = wake_at(&app, "2026-11-02T09:11:00Z").await?;
    assert_eq!(report.reclaimed, 1);
    let attempts = runs_of(&instance, "spy").await?;
    assert_eq!(attempts[0].status, StepRunStatus::Failed);
    assert_eq!(attempts[0].error_code.as_deref(), Some("lease_expired"));
    assert_eq!(attempts[1].status, StepRunStatus::Queued);
    drop(queue);
    Ok(())
}

#[laravel::test(app = queued)]
async fn requeues_a_queued_step_whose_job_was_lost(app: Application) -> laravel::Result<()> {
    at(&app, "2026-11-02T09:00:00Z");
    published("flow", spy_flow(), None, None).await?;
    let queue = laravel::queue::fake();
    start("flow").await?;
    queue.assert_pushed_times::<workflows_for_rust_laravel::jobs::RunStepJob>(1);
    assert_eq!(wake_at(&app, "2026-11-02T09:01:00Z").await?.requeued, 0);
    assert_eq!(wake_at(&app, "2026-11-02T09:06:00Z").await?.requeued, 1);
    queue.assert_pushed_times::<workflows_for_rust_laravel::jobs::RunStepJob>(2);
    assert_eq!(wake_at(&app, "2026-11-02T09:07:00Z").await?.requeued, 0);
    Ok(())
}

fn two_attempts() -> Application {
    common::create_with(&[
        ("WORKFLOWS_RETRY_MAX_ATTEMPTS", "2"),
        ("WORKFLOWS_RETRY_BACKOFF", "60"),
        ("WORKFLOWS_RETRY_JITTER", "0"),
    ])
}

#[laravel::test(app = two_attempts)]
async fn retries_at_the_backoff_and_gives_up_after_the_last_attempt(app: Application) -> laravel::Result<()> {
    at(&app, "2026-11-02T09:00:00Z");
    published(
        "flow",
        flow(
            vec![
                node("spy", "acme.spy", json!({"mode": "retryable"})),
                node("done", "end", json!([])),
            ],
            &[("start", "spy", None), ("spy", "done", None)],
            Value::Null,
        ),
        None,
        None,
    )
    .await?;
    let instance = start("flow").await?;
    let retry = waits_of(&instance)
        .await?
        .into_iter()
        .find(|wait| wait.kind == WaitKind::Retry)
        .expect("retry wait");
    assert_eq!(format_at(retry.due_at, "%H:%M"), "09:01");
    // The handler ran once: the second attempt is queued for 09:01.
    let ran = |runs: Vec<StepRun>| runs.iter().filter(|run| run.status != StepRunStatus::Queued).count();
    travel_and_wake(&app, 59.seconds()).await?;
    assert_eq!(ran(runs_of(&instance, "spy").await?), 1);
    travel_and_wake(&app, 1.second()).await?;
    assert_eq!(ran(runs_of(&instance, "spy").await?), 2);
    assert_failed_with(&instance, "busy", None).await;
    Ok(())
}

fn one_a_minute() -> Application {
    common::create_with(&[("WORKFLOWS_MAX_STARTS_PER_MINUTE", "1")])
}

#[laravel::test(app = one_a_minute)]
async fn retries_only_failed_instances(app: Application) -> laravel::Result<()> {
    at(&app, "2026-11-02T09:00:00Z");
    published(
        "flow",
        flow(
            vec![
                node("wait", "wait", json!({"event": "doc.go"})),
                node("done", "end", json!([])),
            ],
            &[("start", "wait", None), ("wait", "done", Some("received"))],
            Value::Null,
        ),
        None,
        None,
    )
    .await?;
    let waiting = start("flow").await?;
    let instances = workflows().await.instances();
    assert!(matches!(
        instances.retry(fresh(&waiting).await?).await,
        Err(WorkflowsError::InstanceNotRetryable { .. })
    ));
    let refused = start("flow").await?;
    assert_eq!(refused.failure_code.as_deref(), Some("start_rate_exceeded"));
    assert!(matches!(
        instances.retry(fresh(&refused).await?).await,
        Err(WorkflowsError::InstanceNotRetryable { .. })
    ));
    Ok(())
}

async fn child_flows(stop_on_cancel: bool) -> laravel::Result<()> {
    published(
        "child",
        flow(
            vec![
                node("wait", "wait", json!({"event": "never"})),
                node("done", "end", json!([])),
            ],
            &[("start", "wait", None), ("wait", "done", Some("received"))],
            Value::Null,
        ),
        None,
        None,
    )
    .await?;
    let cancelled_to = if stop_on_cancel { "stop" } else { "done" };
    published(
        "parent",
        flow(
            {
                let mut nodes = vec![
                    node("kick", "start_workflow", json!({"definition": "child", "wait": true})),
                    node("done", "end", json!([])),
                ];
                if stop_on_cancel {
                    nodes.push(node("stop", "end", json!([])));
                }
                nodes
            },
            &[
                ("start", "kick", None),
                ("kick", "done", Some("completed")),
                ("kick", "done", Some("failed")),
                ("kick", cancelled_to, Some("cancelled")),
            ],
            Value::Null,
        ),
        None,
        None,
    )
    .await?;
    Ok(())
}

async fn child_of(parent: &WorkflowInstance) -> laravel::Result<WorkflowInstance> {
    WorkflowInstance::query()
        .filter(WorkflowInstance::parent_instance_id.eq(parent.id))
        .first()
        .await?
        .ok_or_else(|| laravel::Error::msg("no child"))
}

#[laravel::test(app = common::create)]
async fn cancels_an_instance_with_its_waits_escalations_and_waited_children(app: Application) -> laravel::Result<()> {
    at(&app, "2026-11-02T09:00:00Z");
    child_flows(false).await?;
    let parent = start("parent").await?;
    let child = child_of(&parent).await?;
    assert_waiting_at(&parent, "kick").await;
    assert_waiting_at(&child, "wait").await;
    let instances = workflows().await.instances();
    instances
        .cancel(fresh(&parent).await?, Some("not needed".to_owned()))
        .await?;
    assert_eq!(fresh(&parent).await?.status, InstanceStatus::Cancelled);
    assert_eq!(fresh(&child).await?.status, InstanceStatus::Cancelled);
    assert_eq!(
        WorkflowWait::query()
            .filter(WorkflowWait::status.eq(WaitStatus::Pending))
            .count()
            .await?,
        0
    );
    assert!(matches!(
        instances.cancel(fresh(&parent).await?, None).await,
        Err(WorkflowsError::InstanceNotCancellable { .. })
    ));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn resumes_a_parent_when_its_waited_child_is_cancelled(app: Application) -> laravel::Result<()> {
    at(&app, "2026-11-02T09:00:00Z");
    child_flows(true).await?;
    let parent = start("parent").await?;
    let child = child_of(&parent).await?;
    workflows().await.instances().cancel(child, None).await?;
    assert_completed_via(&parent, &["start", "kick", "stop"]).await;
    Ok(())
}

#[laravel::test(app = common::create)]
async fn cancels_every_running_instance_of_a_subject(app: Application) -> laravel::Result<()> {
    at(&app, "2026-11-02T09:00:00Z");
    published(
        "flow",
        flow(
            vec![
                node("wait", "wait", json!({"event": "never"})),
                node("done", "end", json!([])),
            ],
            &[("start", "wait", None), ("wait", "done", Some("received"))],
            Value::Null,
        ),
        None,
        Some("document"),
    )
    .await?;
    let doc = document(None).await?;
    common::start("flow", &doc).await?;
    common::start("flow", &doc).await?;
    let workflows = workflows().await;
    let handle = workflows.subject(&doc);
    assert_eq!(handle.running().await?.len(), 2);
    assert_eq!(handle.cancel_all(Some("done".to_owned())).await?, 2);
    assert!(handle.running().await?.is_empty());
    assert_eq!(handle.instances(15).await?.items().len(), 2);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn resumes_only_on_an_event_whose_payload_matches(app: Application) -> laravel::Result<()> {
    at(&app, "2026-11-02T09:00:00Z");
    published(
        "flow",
        flow(
            vec![
                node(
                    "wait",
                    "wait",
                    json!({"event": "doc.signed", "where": {"field": "trigger.role", "op": "equals", "value": "cfo"}}),
                ),
                node("done", "end", json!([])),
            ],
            &[("start", "wait", None), ("wait", "done", Some("received"))],
            Value::Null,
        ),
        None,
        Some("document"),
    )
    .await?;
    let doc = document(None).await?;
    let instance = common::start("flow", &doc).await?;
    let workflows = workflows().await;
    let payload = |role: &str| json!({"role": role}).as_object().cloned().unwrap_or_default();
    let handle = workflows.subject(&doc);
    assert_eq!(
        handle.emit("doc.signed", payload("clerk"), None, None).await?.resumed,
        0
    );
    assert_eq!(fresh(&instance).await?.status, InstanceStatus::Waiting);
    assert_eq!(handle.emit("doc.signed", payload("cfo"), None, None).await?.resumed, 1);
    assert_eq!(fresh(&instance).await?.status, InstanceStatus::Completed);

    let report = workflows
        .versions()
        .validate(
            flow(
                vec![
                    node(
                        "wait",
                        "wait",
                        json!({"condition": {"field": "subject.title", "op": "empty"}, "where": {"field": "trigger.role", "op": "equals", "value": "cfo"}}),
                    ),
                    node("done", "end", json!([])),
                ],
                &[("start", "wait", None), ("wait", "done", Some("met"))],
                Value::Null,
            ),
            Some("document".to_owned()),
            None,
        )
        .await?;
    assert!(
        report
            .errors_only()
            .iter()
            .any(|error| error.path.as_deref() == Some("/where"))
    );
    let _ = node_with;
    Ok(())
}

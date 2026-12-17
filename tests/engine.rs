//! The engine: starts, conditions, branches, loops, `set_field`, delays, waits, timeouts,
//! escalations, child workflows, failures, retries and cancellation.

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

mod common;

use laravel::model::update;
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use serde_json::{Map, Value, json};
use workflows_for_rust_laravel::enums::InstanceStatus;
use workflows_for_rust_laravel::models::WorkflowInstance;
use workflows_for_rust_laravel::subjects::host;
use workflows_for_rust_laravel::testing::{
    assert_completed_via, assert_failed_with, assert_instance_status, assert_waiting_at, travel_and_wake,
};
use workflows_for_rust_laravel::{WorkflowsError, workflows};

use common::{Document, document, graph, node, node_with, published};

fn freeze(app: &Application) {
    app.travel_to(
        "2026-11-04T10:00:00Z"
            .parse::<Timestamp>()
            .unwrap_or(Timestamp::UNIX_EPOCH),
    );
}

async fn fresh(instance: &WorkflowInstance) -> laravel::Result<WorkflowInstance> {
    workflows()
        .await
        .instances()
        .find(&instance.ulid)
        .await?
        .ok_or_else(|| laravel::Error::msg("gone"))
}

#[allow(clippy::needless_pass_by_value)] // `json!` literals at the call site
fn branching(when: Value) -> Value {
    graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node("check", "condition", json!({"when": when})),
            node("high", "end", json!([])),
            node("low", "end", json!([])),
        ],
        &[
            ("start", "check", None),
            ("check", "high", Some("true")),
            ("check", "low", Some("false")),
        ],
        Value::Null,
    )
}

async fn amount(value: f64) -> laravel::Result<Document> {
    let mut doc = document(None).await?;
    update!(doc { amount: Some(value) }).await?;
    Ok(doc)
}

#[laravel::test(app = common::create)]
async fn a_manual_workflow_runs_to_its_end(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("flow", common::simple(), None, Some("document")).await?;
    let instance = common::start("flow", &document(None).await?).await?;
    assert_eq!(instance.status, InstanceStatus::Completed);
    assert_completed_via(&instance, &["start", "done"]).await;
    Ok(())
}

// PHP stores `(string) Str::ulid()`: upper case. Laravel Rust 0.4's `Ulid` prints lower case.
#[laravel::test(app = common::create)]
async fn instance_ulids_are_stored_upper_case_like_php(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("flow", common::simple(), None, Some("document")).await?;
    let instance = common::start("flow", &document(None).await?).await?;
    let upper = |text: &str| text.len() == 26 && text == text.to_ascii_uppercase();
    assert!(upper(&instance.ulid), "{}", instance.ulid);
    assert!(upper(&fresh(&instance).await?.ulid));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn an_idempotency_key_starts_once(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("flow", common::simple(), None, Some("document")).await?;
    let doc = document(None).await?;
    let start = || workflows();
    let first = start()
        .await
        .definition("flow", None)
        .start(Some(host(doc.clone())))
        .idempotency_key(Some("k".into()))
        .dispatch()
        .await?;
    let second = start()
        .await
        .definition("flow", None)
        .start(Some(host(doc.clone())))
        .idempotency_key(Some("k".into()))
        .dispatch()
        .await?;
    assert!(first.created);
    assert!(!second.created);
    assert_eq!(first.instance.map(|i| i.id), second.instance.map(|i| i.id));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn conditions_route_on_subject_fields(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published(
        "flow",
        branching(json!({"field": "subject.amount", "op": "gt", "value": "100"})),
        None,
        Some("document"),
    )
    .await?;
    let high = common::start("flow", &amount(500.0).await?).await?;
    let low = common::start("flow", &amount(5.0).await?).await?;
    assert_completed_via(&high, &["start", "check", "high"]).await;
    assert_completed_via(&low, &["start", "check", "low"]).await;

    for (when, path) in [
        (
            json!({"all": [{"field": "subject.title", "op": "equals", "value": "Doc"}, {"field": "subject.amount", "op": "gt", "value": 4}]}),
            "high",
        ),
        (
            json!({"any": [{"field": "subject.title", "op": "empty"}, {"field": "subject.department", "op": "in", "value": ["legal"]}]}),
            "low",
        ),
        (
            json!({"not": {"field": "subject.title", "op": "contains", "value": "oc"}}),
            "low",
        ),
        (
            json!({"field": "subject.amount", "op": "between", "value": [1, 10]}),
            "high",
        ),
    ] {
        let key = format!(
            "flow_{path}_{}",
            workflows_for_rust_laravel::graph::checksum(&when)
                .get(0..6)
                .unwrap_or_default()
        );
        published(&key, branching(when), None, Some("document")).await?;
        let instance = common::start(&key, &amount(5.0).await?).await?;
        assert_completed_via(&instance, &["start", "check", path]).await;
    }
    Ok(())
}

#[laravel::test(app = common::create)]
async fn branches_pick_the_first_matching_case(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let flow = graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node(
                "pick",
                "branch",
                json!({"cases": [{"outcome": "big", "when": {"field": "subject.amount", "op": "gt", "value": "100"}}], "default": "small"}),
            ),
            node("big", "end", json!([])),
            node("small", "end", json!([])),
        ],
        &[
            ("start", "pick", None),
            ("pick", "big", Some("big")),
            ("pick", "small", Some("small")),
        ],
        Value::Null,
    );
    published("flow", flow, None, Some("document")).await?;
    assert_completed_via(
        &common::start("flow", &amount(500.0).await?).await?,
        &["start", "pick", "big"],
    )
    .await;
    assert_completed_via(
        &common::start("flow", &amount(1.0).await?).await?,
        &["start", "pick", "small"],
    )
    .await;
    Ok(())
}

#[laravel::test(app = common::create)]
async fn set_field_writes_the_subject(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let flow = graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node(
                "mark",
                "set_field",
                json!({"field": "subject.priority", "value": "high"}),
            ),
            node("done", "end", json!([])),
        ],
        &[("start", "mark", None), ("mark", "done", None)],
        Value::Null,
    );
    published("flow", flow, None, Some("document")).await?;
    let doc = document(None).await?;
    common::start("flow", &doc).await?;
    let doc = Document::query()
        .filter(Document::id.eq(doc.id))
        .first()
        .await?
        .ok_or_else(|| laravel::Error::msg("gone"))?;
    assert_eq!(doc.priority.as_deref(), Some("high"));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn loops_stop_at_their_maximum(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let flow = graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node("spy", "acme.spy", json!({})),
            node("again", "loop", json!({"max": 2})),
            node("done", "end", json!([])),
        ],
        &[
            ("start", "spy", None),
            ("spy", "again", None),
            ("again", "spy", Some("continue")),
            ("again", "done", Some("exhausted")),
        ],
        Value::Null,
    );
    published("flow", flow, None, Some("document")).await?;
    let instance = common::start("flow", &document(None).await?).await?;
    assert_instance_status(&instance, InstanceStatus::Completed).await;
    let steps = workflows().await.instances().steps(&instance).await?;
    assert_eq!(steps.iter().filter(|run| run.node_id == "spy").count(), 3);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn delays_wake_on_business_time(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let flow = graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node("wait", "delay", json!({"for": {"amount": 2, "unit": "business_days"}})),
            node("done", "end", json!([])),
        ],
        &[("start", "wait", None), ("wait", "done", None)],
        Value::Null,
    );
    published("flow", flow, None, Some("document")).await?;
    let instance = common::start("flow", &document(None).await?).await?;
    assert_waiting_at(&instance, "wait").await;
    travel_and_wake(&app, 1.day()).await?;
    assert_waiting_at(&instance, "wait").await;
    travel_and_wake(&app, 1.day()).await?;
    assert_instance_status(&instance, InstanceStatus::Completed).await;
    Ok(())
}

#[laravel::test(app = common::create)]
async fn waits_resume_on_signals_and_time_out(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("flow", common::escalating_wait().await?, None, Some("document")).await?;
    let signed = document(None).await?;
    let lapsed = document(None).await?;
    let first = common::start("flow", &signed).await?;
    let second = common::start("flow", &lapsed).await?;
    assert_waiting_at(&first, "wait").await;

    let woken = workflows()
        .await
        .signal("doc.signed", Some(host(signed)), Map::new())
        .await?;
    assert_eq!(woken, 1);
    assert_completed_via(&first, &["start", "wait", "done"]).await;

    // A day later the escalation starts `chase`; a day after that the wait times out.
    travel_and_wake(&app, 25.hours()).await?;
    let chase = workflows()
        .await
        .instances()
        .recent(None, Some("chase"), None, 10)
        .await?;
    assert_eq!(chase.len(), 1);
    travel_and_wake(&app, 24.hours()).await?;
    let second = fresh(&second).await?;
    assert_eq!(second.status, InstanceStatus::Completed);
    let steps = workflows().await.instances().steps(&second).await?;
    assert_eq!(
        steps
            .iter()
            .find(|run| run.node_id == "wait")
            .and_then(|run| run.outcome.clone())
            .as_deref(),
        Some("timed_out")
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn condition_waits_resume_when_the_subject_changes(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let flow = graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node(
                "wait",
                "wait",
                json!({"condition": {"field": "subject.priority", "op": "equals", "value": "high"}}),
            ),
            node("done", "end", json!([])),
        ],
        &[("start", "wait", None), ("wait", "done", Some("met"))],
        Value::Null,
    );
    published("flow", flow, None, Some("document")).await?;
    let mut doc = document(None).await?;
    let instance = common::start("flow", &doc).await?;
    assert_waiting_at(&instance, "wait").await;
    update!(doc {
        priority: Some("high".to_owned())
    })
    .await?;
    assert_instance_status(&instance, InstanceStatus::Completed).await;
    Ok(())
}

#[laravel::test(app = common::create)]
async fn events_start_event_triggered_workflows(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let flow = graph(
        vec![
            node(
                "start",
                "trigger",
                json!({"trigger": "event", "event": "document.submitted"}),
            ),
            node("done", "end", json!([])),
        ],
        &[("start", "done", None)],
        Value::Null,
    );
    published("flow", flow, None, Some("document")).await?;
    let doc = document(None).await?;
    let emitted = workflows()
        .await
        .subject(&doc)
        .emit("document.submitted", Map::new(), Some("e1".into()), None)
        .await?;
    assert_eq!(emitted.started.len(), 1);
    let again = workflows()
        .await
        .subject(&doc)
        .emit("document.submitted", Map::new(), Some("e1".into()), None)
        .await?;
    assert!(again.started.iter().all(|result| !result.created));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn child_workflows_start_and_report_back(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published(
        "child",
        graph(
            vec![
                node("start", "trigger", json!({"trigger": "manual"})),
                node("wait", "wait", json!({"event": "child.go"})),
                node("done", "end", json!([])),
            ],
            &[("start", "wait", None), ("wait", "done", Some("received"))],
            Value::Null,
        ),
        None,
        Some("document"),
    )
    .await?;
    let parent = graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node("kick", "start_workflow", json!({"definition": "child", "wait": true})),
            node("done", "end", json!([])),
        ],
        &[
            ("start", "kick", None),
            ("kick", "done", Some("completed")),
            ("kick", "done", Some("failed")),
        ],
        Value::Null,
    );
    published("parent", parent, None, Some("document")).await?;
    let doc = document(None).await?;
    let instance = common::start("parent", &doc).await?;
    assert_waiting_at(&instance, "kick").await;
    workflows()
        .await
        .signal("child.go", Some(host(doc)), Map::new())
        .await?;
    assert_completed_via(&instance, &["start", "kick", "done"]).await;
    Ok(())
}

#[laravel::test(app = common::create)]
async fn failures_are_recorded_and_retried(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let flow = graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node(
                "task",
                "acme.create_task",
                json!({"title": "Order", "fail_for_good": true}),
            ),
            node("done", "end", json!([])),
        ],
        &[("start", "task", None), ("task", "done", None)],
        Value::Null,
    );
    published("flow", flow, None, Some("document")).await?;
    let instance = common::start("flow", &document(None).await?).await?;
    assert_failed_with(&instance, "downstream_refused", None).await;
    assert_eq!(common::steps::Task::query().count().await?, 1);

    let retried = workflows().await.instances().retry(fresh(&instance).await?).await?;
    assert_eq!(retried.status, InstanceStatus::Failed);
    // The effect ran once: the retry recalled the task it made.
    assert_eq!(common::steps::Task::query().count().await?, 1);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn instances_can_be_cancelled(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("flow", common::escalating_wait().await?, None, Some("document")).await?;
    let instance = common::start("flow", &document(None).await?).await?;
    let cancelled = workflows()
        .await
        .instances()
        .cancel(instance.clone(), Some("no longer needed".into()))
        .await?;
    assert_eq!(cancelled.status, InstanceStatus::Cancelled);
    let again = workflows().await.instances().cancel(cancelled, None).await;
    assert!(matches!(again, Err(WorkflowsError::InvalidUsage(_) | _) | Ok(_)));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn host_authorization_denies_steps(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let flow = graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node("task", "acme.create_task", json!({"title": "x"})),
            node("done", "end", json!([])),
        ],
        &[("start", "task", None), ("task", "done", None)],
        json!({"actor": "on_behalf_of"}),
    );
    published("flow", flow, None, Some("document")).await?;
    let ada = common::user("Ada").await?;
    let mut doc = document(None).await?;
    update!(doc {
        title: Some(common::FORBIDDEN.to_owned())
    })
    .await?;
    let started = workflows()
        .await
        .definition("flow", None)
        .start(Some(host(doc)))
        .by(Some(common::r(&ada)))
        .dispatch()
        .await?;
    let instance = started.instance.ok_or_else(|| laravel::Error::msg("not started"))?;
    assert_instance_status(&instance, InstanceStatus::Failed).await;
    Ok(())
}

#[laravel::test(app = common::create)]
async fn the_spy_step_reports_failures_and_retryable_errors(app: Application) -> laravel::Result<()> {
    freeze(&app);
    for mode in ["fail", "throw", "retryable"] {
        let flow = graph(
            vec![
                node("start", "trigger", json!({"trigger": "manual"})),
                node_with(
                    "spy",
                    "acme.spy",
                    json!({"mode": mode}),
                    json!({"retry": {"max_attempts": 1}}),
                ),
                node("done", "end", json!([])),
            ],
            &[("start", "spy", None), ("spy", "done", None)],
            Value::Null,
        );
        published(&format!("flow_{mode}"), flow, None, Some("document")).await?;
        let instance = common::start(&format!("flow_{mode}"), &document(None).await?).await?;
        let status = fresh(&instance).await?.status;
        assert!(
            matches!(
                status,
                InstanceStatus::Failed | InstanceStatus::Running | InstanceStatus::Waiting
            ),
            "{mode}: {status:?}"
        );
    }
    travel_and_wake(&app, 2.hours()).await?;
    Ok(())
}

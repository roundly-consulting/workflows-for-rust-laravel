//! The rest of the PHP twin's `Feature/EngineTest`: the step log, events, trigger input, start
//! refusals, limits, authorization, output caps, retries, child workflows and step input.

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
// Fixture builders take `json!` literals by value, as they read best at the call site.
#![allow(clippy::needless_pass_by_value)]
// The test harness wants async test bodies, also where nothing is awaited.
#![allow(clippy::unused_async)]
#![allow(clippy::too_many_lines)]

mod common;

use laravel::event;
use laravel::model::update;
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use serde_json::{Map, Value, json};
use workflows_for_rust_laravel::enums::{InstanceStatus, StepRunStatus, ValidationCode};
use workflows_for_rust_laravel::events::{
    InstanceCompleted, InstanceFailed, InstanceStarted, StepCompleted, StepStarted,
};
use workflows_for_rust_laravel::failure::FailureCode;
use workflows_for_rust_laravel::models::{StepRun, WorkflowIdempotencyKey, WorkflowInstance};
use workflows_for_rust_laravel::subjects::host;
use workflows_for_rust_laravel::testing::{
    assert_completed_via, assert_failed_with, assert_waiting_at, travel_and_wake,
};
use workflows_for_rust_laravel::{WorkflowsError, workflows};

use common::{Document, company, document, graph, node, published, r, user};

fn freeze(app: &Application) {
    app.travel_to("2026-11-04T10:00:00Z".parse::<Timestamp>().expect("instant"));
}

/// A manual graph: `start` plus `nodes`.
fn manual(nodes: Vec<Value>, edges: &[(&str, &str, Option<&str>)], trigger: Value, settings: Value) -> Value {
    let mut config = json!({"trigger": "manual"});
    if let (Some(config), Value::Object(extra)) = (config.as_object_mut(), trigger) {
        config.extend(extra);
    }
    let mut all = vec![node("start", "trigger", config)];
    all.extend(nodes);
    graph(all, edges, settings)
}

fn spy_flow(config: Value, settings: Value) -> Value {
    manual(
        vec![node("spy", "acme.spy", config), node("done", "end", json!([]))],
        &[("start", "spy", None), ("spy", "done", None)],
        Value::Null,
        settings,
    )
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

async fn instance_of(result: workflows_for_rust_laravel::data::StartResult) -> laravel::Result<WorkflowInstance> {
    result.instance.ok_or_else(|| laravel::Error::msg("no instance"))
}

async fn start_plain(key: &str) -> laravel::Result<WorkflowInstance> {
    instance_of(workflows().await.definition(key, None).start(None).dispatch().await?).await
}

async fn steps(instance: &WorkflowInstance) -> laravel::Result<Vec<StepRun>> {
    Ok(workflows().await.instances().steps(instance).await?)
}

async fn fresh(instance: &WorkflowInstance) -> laravel::Result<WorkflowInstance> {
    workflows()
        .await
        .instances()
        .find(&instance.ulid)
        .await?
        .ok_or_else(|| laravel::Error::msg("gone"))
}

async fn all_instances() -> laravel::Result<Vec<WorkflowInstance>> {
    WorkflowInstance::query()
        .order_by(WorkflowInstance::id.asc())
        .get()
        .await
}

#[laravel::test(app = common::create)]
async fn runs_every_built_in_pure_step_and_records_the_path_and_step_log(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let acme = company("Acme").await?;
    let mut doc = document(Some(&acme)).await?;
    update!(doc {
        amount: Some(10.0),
        priority: Some("low".to_owned())
    })
    .await?;
    published(
        "flow",
        manual(
            vec![
                node(
                    "pick",
                    "branch",
                    json!({"cases": [{"outcome": "big", "when": {"field": "subject.amount", "op": "gt", "value": "100"}}], "default": "small"}),
                ),
                node("mark", "set_field", json!({"field": "subject.priority", "value": "high"})),
                node("again", "loop", json!({"max": 2})),
                node("done", "end", json!([])),
            ],
            &[
                ("start", "pick", None),
                ("pick", "done", Some("big")),
                ("pick", "mark", Some("small")),
                ("mark", "again", None),
                ("again", "mark", Some("continue")),
                ("again", "done", Some("exhausted")),
            ],
            Value::Null,
            Value::Null,
        ),
        Some(r(&acme)),
        Some("document"),
    )
    .await?;
    let instance = common::start_owned("flow", &doc, &acme).await?;
    assert_completed_via(
        &instance,
        &[
            "start", "pick", "mark", "again", "mark", "again", "mark", "again", "done",
        ],
    )
    .await;
    let reloaded = Document::query()
        .filter(Document::id.eq(doc.id))
        .first()
        .await?
        .expect("doc");
    assert_eq!(reloaded.priority.as_deref(), Some("high"));
    let log = steps(&instance).await?;
    let outcomes: Vec<_> = log.iter().map(|run| run.outcome.clone().unwrap_or_default()).collect();
    assert_eq!(
        outcomes,
        [
            "next",
            "small",
            "next",
            "continue",
            "next",
            "continue",
            "next",
            "exhausted",
            "end"
        ]
    );
    assert!(
        log[0]
            .idempotency_key
            .starts_with(&format!("wf:{}:start:1", instance.ulid.to_lowercase()))
    );
    assert_eq!(fresh(&instance).await?.steps_count, 9);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn dispatches_the_instance_and_step_events_naming_the_instance_as_actor(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let events = event::fake()
        .only::<InstanceStarted>()
        .only::<StepStarted>()
        .only::<StepCompleted>()
        .only::<InstanceCompleted>();
    published("flow", spy_flow(json!([]), Value::Null), None, None).await?;
    let instance = start_plain("flow").await?;
    events.assert_dispatched_where::<InstanceStarted>(|event| {
        event.actor.id == instance.id.into() && event.run_as.is_system()
    });
    events.assert_dispatched_where::<StepCompleted>(|event| event.step_run.node_id == "spy" && event.outcome == "next");
    events.assert_dispatched::<InstanceCompleted>();
    events.assert_dispatched::<StepStarted>();
    Ok(())
}

#[laravel::test(app = common::create)]
async fn names_the_instance_as_the_actor_of_a_failure(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let events = event::fake().only::<InstanceFailed>();
    published("flow", spy_flow(json!({"mode": "fail"}), Value::Null), None, None).await?;
    let instance = start_plain("flow").await?;
    events.assert_dispatched_where::<InstanceFailed>(|event| {
        event.actor.id == instance.id.into() && event.code == "refused"
    });
    Ok(())
}

#[laravel::test(app = common::create)]
async fn validates_manual_input(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published(
        "flow",
        manual(
            vec![node("done", "end", json!([]))],
            &[("start", "done", None)],
            json!({"inputs": [
                {"name": "reason", "type": "string", "required": true, "rules": ["max:10"]},
                {"name": "count", "type": "integer"},
                {"name": "level", "type": "enum", "options": ["a", "b"]},
            ]}),
            Value::Null,
        ),
        None,
        None,
    )
    .await?;
    let workflows = workflows().await;
    let refused = workflows
        .definition("flow", None)
        .start(None)
        .input(object(json!({"reason": "x".repeat(11), "count": "many", "level": "c"})))
        .dispatch()
        .await;
    let Err(WorkflowsError::InvalidTriggerInput { errors }) = refused else {
        panic!("expected invalid input, got {refused:?}");
    };
    let mut keys: Vec<_> = errors.keys().cloned().collect();
    keys.sort();
    assert_eq!(keys, ["count", "level", "reason"]);
    let instance = instance_of(
        workflows
            .definition("flow", None)
            .start(None)
            .input(object(
                json!({"reason": "ok", "count": 3, "level": "a", "extra": "dropped"}),
            ))
            .dispatch()
            .await?,
    )
    .await?;
    assert_eq!(
        instance.trigger_payload.unwrap_or_default()["input"],
        json!({"reason": "ok", "count": 3, "level": "a"})
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn starts_a_new_instance_once_a_trigger_key_has_expired(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("flow", spy_flow(json!([]), Value::Null), None, None).await?;
    let workflows = workflows().await;
    let keyed = || {
        workflows
            .definition("flow", None)
            .start(None)
            .idempotency_key(Some("k".to_owned()))
    };
    let first = keyed().dispatch().await?;
    let again = keyed().dispatch().await?;
    assert!(first.created);
    assert!(!again.created);
    app.travel_to("2026-12-05T10:00:00Z".parse::<Timestamp>().expect("instant"));
    let later = keyed().dispatch().await?;
    assert!(later.created);
    assert_ne!(later.instance.map(|i| i.id), first.instance.map(|i| i.id));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn refuses_a_start_through_the_wrong_trigger_path_or_subject(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published(
        "evented",
        graph(
            vec![
                node("start", "trigger", json!({"trigger": "event", "event": "doc.saved"})),
                node("done", "end", json!([])),
            ],
            &[("start", "done", None)],
            Value::Null,
        ),
        None,
        None,
    )
    .await?;
    published("flow", spy_flow(json!([]), Value::Null), None, Some("document")).await?;
    published("loose", spy_flow(json!([]), Value::Null), None, None).await?;
    let workflows = workflows().await;
    assert!(matches!(
        workflows.definition("evented", None).start(None).dispatch().await,
        Err(WorkflowsError::TriggerMismatch { .. })
    ));
    assert!(matches!(
        workflows.definition("flow", None).start(None).dispatch().await,
        Err(WorkflowsError::SubjectTypeMismatch { .. })
    ));
    let acme = company("Acme").await?;
    assert!(matches!(
        workflows
            .definition("flow", None)
            .start(Some(host(acme)))
            .dispatch()
            .await,
        Err(WorkflowsError::SubjectTypeMismatch { .. })
    ));
    assert!(matches!(
        workflows
            .definition("loose", None)
            .start(Some(host(document(None).await?)))
            .dispatch()
            .await,
        Err(WorkflowsError::SubjectTypeMismatch { .. })
    ));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn requires_a_triggering_user_for_on_behalf_of(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published(
        "flow",
        spy_flow(json!([]), json!({"actor": "on_behalf_of"})),
        None,
        None,
    )
    .await?;
    let workflows = workflows().await;
    assert!(matches!(
        workflows.definition("flow", None).start(None).dispatch().await,
        Err(WorkflowsError::MissingTriggeringUser { .. })
    ));
    let ada = user("Ada").await?;
    let instance = instance_of(
        workflows
            .definition("flow", None)
            .start(None)
            .by(Some(r(&ada)))
            .dispatch()
            .await?,
    )
    .await?;
    assert_eq!(instance.starter_id, Some(ada.id));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn starts_nothing_when_the_trigger_condition_is_false(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published(
        "flow",
        manual(
            vec![node("done", "end", json!([]))],
            &[("start", "done", None)],
            json!({
                "inputs": [{"name": "urgent", "type": "boolean"}],
                "condition": {"field": "input.urgent", "op": "equals", "value": true},
            }),
            Value::Null,
        ),
        None,
        None,
    )
    .await?;
    let workflows = workflows().await;
    let skipped = workflows
        .definition("flow", None)
        .start(None)
        .input(object(json!({"urgent": false})))
        .dispatch()
        .await?;
    assert_eq!(skipped.skipped.as_deref(), Some("condition_false"));
    assert!(skipped.instance.is_none());
    let started = workflows
        .definition("flow", None)
        .start(None)
        .input(object(json!({"urgent": true})))
        .dispatch()
        .await?;
    assert!(started.created);
    Ok(())
}

fn runaway(settings: Value) -> Value {
    manual(
        vec![
            node("spy", "acme.spy", json!([])),
            node("again", "loop", json!({"max": 1000})),
            node("done", "end", json!([])),
        ],
        &[
            ("start", "spy", None),
            ("spy", "again", None),
            ("again", "spy", Some("continue")),
            ("again", "done", Some("exhausted")),
        ],
        Value::Null,
        settings,
    )
}

#[laravel::test(app = common::create)]
async fn stops_a_runaway_loop_at_the_step_limit(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let events = event::fake().only::<InstanceFailed>();
    published("flow", runaway(Value::Null), None, None).await?;
    let instance = start_plain("flow").await?;
    assert_failed_with(&instance, "step_limit_exceeded", None).await;
    let instance = fresh(&instance).await?;
    assert_eq!(instance.steps_count, 200);
    assert_eq!(
        instance.failure_message.as_deref(),
        Some("The workflow ran more than 200 steps.")
    );
    events.assert_dispatched_where::<InstanceFailed>(|event| event.code == "step_limit_exceeded");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn lowers_the_step_limit_per_graph(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("flow", runaway(json!({"limits": {"max_steps": 10}})), None, None).await?;
    let instance = start_plain("flow").await?;
    assert_eq!(fresh(&instance).await?.steps_count, 10);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn stops_a_self_starting_workflow_at_the_nesting_depth(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published(
        "flow",
        manual(
            vec![
                node("again", "start_workflow", json!({"definition": "flow", "wait": false})),
                node("done", "end", json!([])),
            ],
            &[("start", "again", None), ("again", "done", Some("started"))],
            Value::Null,
            Value::Null,
        ),
        None,
        None,
    )
    .await?;
    start_plain("flow").await?;
    let all = all_instances().await?;
    assert_eq!(all.iter().map(|i| i.depth).collect::<Vec<_>>(), [0, 1, 2, 3]);
    assert_eq!(
        all.iter().map(|i| i.status).collect::<Vec<_>>(),
        [
            InstanceStatus::Completed,
            InstanceStatus::Completed,
            InstanceStatus::Completed,
            InstanceStatus::Failed
        ]
    );
    assert_eq!(all[3].failure_code.as_deref(), Some("nesting_depth_exceeded"));
    assert_eq!(all[3].root_instance_id, Some(all[0].id));
    Ok(())
}

fn two_a_minute() -> Application {
    common::create_with(&[("WORKFLOWS_MAX_STARTS_PER_MINUTE", "2")])
}

#[laravel::test(app = two_a_minute)]
async fn fails_the_instance_that_exceeds_the_start_rate(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("flow", spy_flow(json!([]), Value::Null), None, None).await?;
    let mut statuses = Vec::new();
    let mut last = None;
    for _ in 0..4 {
        let instance = start_plain("flow").await?;
        statuses.push(instance.status);
        last = Some(instance);
    }
    assert_eq!(
        statuses,
        [
            InstanceStatus::Completed,
            InstanceStatus::Completed,
            InstanceStatus::Failed,
            InstanceStatus::Failed
        ]
    );
    assert_eq!(
        last.and_then(|instance| instance.failure_code).as_deref(),
        Some("start_rate_exceeded")
    );
    app.travel_to("2026-11-04T10:01:01Z".parse::<Timestamp>().expect("instant"));
    assert_eq!(start_plain("flow").await?.status, InstanceStatus::Completed);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn never_reads_or_writes_a_subject_of_another_owner(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let acme = company("Acme").await?;
    let globex = company("Globex").await?;
    published(
        "flow",
        manual(
            vec![
                node("wait", "wait", json!({"event": "doc.go"})),
                node("spy", "acme.spy", json!([])),
                node("done", "end", json!([])),
            ],
            &[
                ("start", "wait", None),
                ("wait", "spy", Some("received")),
                ("spy", "done", None),
            ],
            Value::Null,
            Value::Null,
        ),
        Some(r(&acme)),
        Some("document"),
    )
    .await?;
    let workflows = workflows().await;
    let theirs = document(Some(&globex)).await?;
    assert!(matches!(
        workflows
            .definition("flow", Some(r(&acme)))
            .start(Some(host(theirs)))
            .idempotency_key(Some("x".to_owned()))
            .dispatch()
            .await,
        Err(WorkflowsError::SubjectOwnerMismatch)
    ));
    assert!(all_instances().await?.is_empty());
    assert_eq!(WorkflowIdempotencyKey::query().count().await?, 0);

    let mut doc = document(Some(&acme)).await?;
    let instance = common::start_owned("flow", &doc, &acme).await?;
    update!(doc {
        company_id: Some(globex.id)
    })
    .await?;
    let emitted = workflows.subject(&doc).emit("doc.go", Map::new(), None, None).await?;
    assert_eq!(emitted.resumed, 0);
    assert_waiting_at(&instance, "wait").await;
    Ok(())
}

#[laravel::test(app = common::create)]
async fn fails_a_denied_side_effect_step_cleanly_without_running_it(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published(
        "flow",
        manual(
            vec![
                node("task", "acme.create_task", json!({"title": "x"})),
                node("done", "end", json!([])),
            ],
            &[("start", "task", None), ("task", "done", None)],
            Value::Null,
            Value::Null,
        ),
        None,
        Some("document"),
    )
    .await?;
    let mut doc = document(None).await?;
    update!(doc {
        title: Some(common::FORBIDDEN.to_owned())
    })
    .await?;
    let instance = common::start("flow", &doc).await?;
    assert_failed_with(&instance, "authorization_denied", None).await;
    let run = steps(&instance).await?.pop().expect("run");
    assert_eq!(run.error_retryable, Some(false));
    assert_eq!(run.attempt, 1);
    assert_eq!(common::steps::Task::query().count().await?, 0);
    Ok(())
}

fn capped_output() -> Application {
    common::create_with(&[("WORKFLOWS_STEPS_OUTPUT_MAX_BYTES", "256")])
}

#[laravel::test(app = capped_output)]
async fn fails_an_attempt_whose_output_is_over_the_byte_cap(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published(
        "flow",
        manual(
            vec![
                node(
                    "mark",
                    "set_field",
                    json!({"field": "subject.title", "value": "y".repeat(240)}),
                ),
                node("done", "end", json!([])),
            ],
            &[("start", "mark", None), ("mark", "done", None)],
            Value::Null,
            Value::Null,
        ),
        None,
        Some("document"),
    )
    .await?;
    let instance = common::start("flow", &document(None).await?).await?;
    assert_failed_with(&instance, "invalid_output", None).await;
    Ok(())
}

#[laravel::test(app = common::create)]
async fn retries_an_unknown_exception_and_stores_its_message_for_operators_only(
    app: Application,
) -> laravel::Result<()> {
    freeze(&app);
    published("flow", spy_flow(json!({"mode": "throw"}), Value::Null), None, None).await?;
    let instance = start_plain("flow").await?;
    let log = steps(&instance).await?;
    let first = log.iter().find(|run| run.node_id == "spy").expect("spy");
    assert_eq!(first.error_code.as_deref(), Some("exception"));
    assert_eq!(first.error_retryable, Some(true));
    assert!(
        first
            .error_message
            .clone()
            .unwrap_or_default()
            .contains("App\\Models\\User")
    );
    assert_eq!(fresh(&instance).await?.status, InstanceStatus::Running);
    let second = log
        .iter()
        .find(|run| run.node_id == "spy" && run.attempt == 2)
        .expect("retry");
    assert_eq!(second.status, StepRunStatus::Queued);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn fails_for_good_on_a_handler_refusal(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("flow", spy_flow(json!({"mode": "fail"}), Value::Null), None, None).await?;
    assert_failed_with(&start_plain("flow").await?, "refused", None).await;
    Ok(())
}

#[laravel::test(app = common::create)]
async fn writes_a_referenced_input_into_a_writable_field(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published(
        "flow",
        manual(
            vec![
                node(
                    "mark",
                    "set_field",
                    json!({"field": "subject.title", "value": {"ref": "input.title"}}),
                ),
                node("done", "end", json!([])),
            ],
            &[("start", "mark", None), ("mark", "done", None)],
            json!({"inputs": [{"name": "title", "type": "string"}]}),
            Value::Null,
        ),
        None,
        Some("document"),
    )
    .await?;
    let doc = document(None).await?;
    workflows()
        .await
        .definition("flow", None)
        .start(Some(host(doc.clone())))
        .input(object(json!({"title": "Renamed"})))
        .dispatch()
        .await?;
    let reloaded = Document::query()
        .filter(Document::id.eq(doc.id))
        .first()
        .await?
        .expect("doc");
    assert_eq!(reloaded.title.as_deref(), Some("Renamed"));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn fails_the_instance_from_an_end_node(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published(
        "flow",
        manual(
            vec![node(
                "done",
                "end",
                json!({"status": "failed", "reason": "Nothing to do."}),
            )],
            &[("start", "done", None)],
            Value::Null,
            Value::Null,
        ),
        None,
        None,
    )
    .await?;
    let instance = start_plain("flow").await?;
    assert_failed_with(&instance, "ended_by_graph", None).await;
    assert_eq!(
        fresh(&instance).await?.failure_message.as_deref(),
        Some("Nothing to do.")
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn waits_for_a_child_and_takes_its_outcome(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published(
        "child",
        manual(
            vec![
                node("wait", "wait", json!({"event": "child.go"})),
                node("done", "end", json!([])),
            ],
            &[("start", "wait", None), ("wait", "done", Some("received"))],
            Value::Null,
            Value::Null,
        ),
        None,
        None,
    )
    .await?;
    published(
        "failing",
        manual(
            vec![node("done", "end", json!({"status": "failed"}))],
            &[("start", "done", None)],
            Value::Null,
            Value::Null,
        ),
        None,
        None,
    )
    .await?;
    let parent = |definition: &str| {
        manual(
            vec![
                node(
                    "kick",
                    "start_workflow",
                    json!({"definition": definition, "wait": true}),
                ),
                node("ok", "end", json!([])),
                node("bad", "end", json!([])),
            ],
            &[
                ("start", "kick", None),
                ("kick", "ok", Some("completed")),
                ("kick", "bad", Some("failed")),
            ],
            Value::Null,
            Value::Null,
        )
    };
    published("parent", parent("child"), None, None).await?;
    published("other", parent("failing"), None, None).await?;
    let instance = start_plain("parent").await?;
    assert_waiting_at(&instance, "kick").await;
    workflows().await.emit("child.go", Map::new()).await?;
    assert_completed_via(&instance, &["start", "kick", "ok"]).await;
    assert_completed_via(&start_plain("other").await?, &["start", "kick", "bad"]).await;
    Ok(())
}

#[laravel::test(app = common::create)]
async fn refuses_a_child_subject_or_a_child_definition_of_another_owner(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let acme = company("Acme").await?;
    let globex = company("Globex").await?;
    let requester = user("Rita").await?;
    let mut mine = document(Some(&acme)).await?;
    update!(mine {
        requester_id: Some(requester.id)
    })
    .await?;
    published(
        "child",
        spy_flow(json!([]), Value::Null),
        Some(r(&acme)),
        Some("document"),
    )
    .await?;
    published(
        "elsewhere",
        spy_flow(json!([]), Value::Null),
        Some(r(&globex)),
        Some("document"),
    )
    .await?;
    published(
        "parent",
        manual(
            vec![
                node(
                    "kick",
                    "start_workflow",
                    json!({"definition": "child", "subject": {"field": "subject.requester"}, "wait": false}),
                ),
                node("done", "end", json!([])),
            ],
            &[("start", "kick", None), ("kick", "done", Some("started"))],
            Value::Null,
            Value::Null,
        ),
        Some(r(&acme)),
        Some("document"),
    )
    .await?;
    let reach = manual(
        vec![
            node(
                "kick",
                "start_workflow",
                json!({"definition": "elsewhere", "wait": false}),
            ),
            node("done", "end", json!([])),
        ],
        &[("start", "kick", None), ("kick", "done", Some("started"))],
        Value::Null,
        Value::Null,
    );
    let workflows = workflows().await;
    let report = workflows
        .versions()
        .validate(reach.clone(), Some("document".to_owned()), None)
        .await?;
    assert!(report.has(ValidationCode::UnknownDefinition, Some("kick")));

    // The requester is no registered subject type in Rust (PHP loads any model and fails it on
    // the owner check): refused before any child exists either way.
    let instance = common::start_owned("parent", &mine, &acme).await?;
    let failed = fresh(&instance).await?;
    assert_eq!(failed.status, InstanceStatus::Failed);
    assert!(matches!(
        failed.failure_code.as_deref(),
        Some("owner_mismatch" | "subject_type_mismatch")
    ));
    assert!(all_instances().await?.iter().all(|i| i.parent_instance_id.is_none()));

    // An app-wide parent never reaches Globex's definition once the app-wide one is gone.
    published("elsewhere", spy_flow(json!([]), Value::Null), None, Some("document")).await?;
    published("reach", reach, None, Some("document")).await?;
    let app_wide = workflows
        .definitions()
        .find("elsewhere", None)
        .await?
        .expect("app-wide");
    let mut app_wide = app_wide;
    update!(app_wide {
        deleted_at: Some(workflows_for_rust_laravel::time::now())
    })
    .await?;
    let reaching = common::start("reach", &document(Some(&acme)).await?).await?;
    assert_failed_with(&reaching, "unknown_definition", None).await;
    Ok(())
}

fn keeping() -> Application {
    common::create_with(&[("WORKFLOWS_SUBJECTS_ON_DELETED", "keep")])
}

fn waiting() -> Value {
    manual(
        vec![
            node("wait", "wait", json!({"event": "doc.go"})),
            node("done", "end", json!([])),
        ],
        &[("start", "wait", None), ("wait", "done", Some("received"))],
        Value::Null,
        Value::Null,
    )
}

#[laravel::test(app = common::create)]
async fn cancels_the_instances_of_a_deleted_subject(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("flow", waiting(), None, Some("document")).await?;
    let gone = document(None).await?;
    let instance = common::start("flow", &gone).await?;
    gone.delete().await?;
    assert_eq!(fresh(&instance).await?.status, InstanceStatus::Cancelled);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn cancels_the_instances_of_a_soft_deleted_subject(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("flow", waiting(), None, Some("document")).await?;
    let mut gone = document(None).await?;
    let instance = common::start("flow", &gone).await?;
    update!(gone {
        deleted_at: Some(workflows_for_rust_laravel::time::now())
    })
    .await?;
    assert_eq!(fresh(&instance).await?.status, InstanceStatus::Cancelled);
    Ok(())
}

#[laravel::test(app = keeping)]
async fn keeps_the_instances_of_a_deleted_subject_when_configured(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("flow", waiting(), None, Some("document")).await?;
    let kept = document(None).await?;
    let instance = common::start("flow", &kept).await?;
    kept.delete().await?;
    assert_eq!(fresh(&instance).await?.status, InstanceStatus::Waiting);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn records_the_resolved_config_as_each_attempts_input(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let acme = company("Acme").await?;
    let ada = user("Ada").await?;
    let mut doc = document(Some(&acme)).await?;
    update!(doc {
        amount: Some(120.5),
        requester_id: Some(ada.id)
    })
    .await?;
    published(
        "flow",
        manual(
            vec![
                node(
                    "spy",
                    "acme.spy",
                    json!({
                        "mode": "ok",
                        "label": "Order",
                        "amount": {"ref": "subject.amount"},
                        "title": {"ref": "input.title"},
                        "who": [{"kind": "field", "field": "subject.requester"}, {"kind": "role", "role": "legal"}],
                    }),
                ),
                node("done", "end", json!([])),
            ],
            &[("start", "spy", None), ("spy", "done", None)],
            json!({"inputs": [{"name": "title", "type": "string"}]}),
            Value::Null,
        ),
        Some(r(&acme)),
        Some("document"),
    )
    .await?;
    let instance = instance_of(
        workflows()
            .await
            .definition("flow", Some(r(&acme)))
            .start(Some(host(doc.clone())))
            .input(object(json!({"title": "Laptops"})))
            .dispatch()
            .await?,
    )
    .await?;
    let log = steps(&instance).await?;
    let by = |id: &str| {
        log.iter()
            .find(|run| run.node_id == id)
            .and_then(|run| run.input.clone())
    };
    let spy = by("spy").expect("spy input");
    assert_eq!(spy["label"], json!("Order"));
    assert_eq!(spy["title"], json!("Laptops"));
    assert_eq!(spy["who"][0]["id"], json!(ada.id));
    assert_eq!(spy["who"][0]["type"], json!("user"));
    assert_eq!(spy["who"][1], json!({"kind": "role", "role": "legal"}));
    assert_eq!(by("start"), Some(json!({"input": {"title": "Laptops"}, "trigger": []})));
    assert_eq!(by("done"), Some(json!([])));
    assert!(log.iter().all(|run| run.input.is_some()));
    Ok(())
}

fn capped_input() -> Application {
    common::create_with(&[("WORKFLOWS_STEPS_INPUT_MAX_BYTES", "1024")])
}

#[laravel::test(app = capped_input)]
async fn truncates_an_oversized_step_input(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published(
        "flow",
        spy_flow(json!({"blob": "x".repeat(2000)}), Value::Null),
        None,
        None,
    )
    .await?;
    let instance = start_plain("flow").await?;
    let input = steps(&instance)
        .await?
        .into_iter()
        .find(|run| run.node_id == "spy")
        .and_then(|run| run.input)
        .expect("input");
    assert_eq!(input["truncated"], json!(true));
    assert!(input["bytes"].as_i64().unwrap_or_default() > 2000);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn re_resolves_input_on_a_retry_attempt(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published(
        "flow",
        spy_flow(
            json!({"mode": "throw", "amount": {"ref": "subject.amount"}}),
            Value::Null,
        ),
        None,
        Some("document"),
    )
    .await?;
    let mut doc = document(None).await?;
    update!(doc { amount: Some(10.0) }).await?;
    let instance = common::start("flow", &doc).await?;
    update!(doc { amount: Some(20.0) }).await?;
    travel_and_wake(&app, 1.hour()).await?;
    let attempts: Vec<_> = steps(&instance)
        .await?
        .into_iter()
        .filter(|run| run.node_id == "spy")
        .collect();
    assert!(attempts.len() >= 2);
    let amount = |run: &StepRun| run.input.clone().unwrap_or_default()["amount"].clone();
    assert_ne!(amount(&attempts[0]), amount(&attempts[1]));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn reads_a_prefixed_failure_code_as_its_enum_case_and_detail(app: Application) -> laravel::Result<()> {
    let _ = &app;
    assert_eq!(
        FailureCode::from_stored("transition_denied:guard_failed"),
        Some(FailureCode::TransitionDenied)
    );
    assert_eq!(
        FailureCode::detail("transition_denied:guard_failed"),
        Some("guard_failed")
    );
    assert_eq!(FailureCode::detail("lease_expired"), None);
    assert_eq!(FailureCode::from_stored("downstream_refused"), None);
    assert!(FailureCode::LeaseExpired.retryable());
    assert!(!FailureCode::EndedByGraph.retryable());
    assert!(
        FailureCode::NestingDepthExceeded
            .message(&[("limit", "3".to_owned())])
            .contains('3')
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn retries_a_failed_instance_from_its_failed_step(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("flow", spy_flow(json!({"mode": "fail"}), Value::Null), None, None).await?;
    let instance = start_plain("flow").await?;
    assert_failed_with(&instance, "refused", None).await;
    let workflows = workflows().await;
    let retried = workflows.instances().retry(fresh(&instance).await?).await?;
    assert_eq!(retried.id, instance.id);
    let cancelled = workflows.instances().cancel(fresh(&instance).await?, None).await;
    assert!(cancelled.is_ok() || matches!(cancelled, Err(WorkflowsError::InstanceNotCancellable { .. })));
    let _ = 1.day();
    Ok(())
}

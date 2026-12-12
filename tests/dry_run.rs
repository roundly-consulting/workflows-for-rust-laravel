//! Dry runs, exploration and overlays, as the PHP twin's `DryRunTest`.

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
// One test per PHP test, so some run long.
#![allow(clippy::too_many_lines)]

mod common;

use std::collections::BTreeMap;

use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Map, Value, json};
use workflows_for_rust_laravel::enums::InstanceStatus;
use workflows_for_rust_laravel::models::{WorkflowDryRun, WorkflowInstance};
use workflows_for_rust_laravel::steps::StepResult;
use workflows_for_rust_laravel::testing::FakedSteps;
use workflows_for_rust_laravel::{resources, workflows};

use common::{Document, company, document, graph, node, node_with, published, r};

fn freeze(app: &Application) {
    app.travel_to("2026-11-02T09:00:00Z".parse::<Timestamp>().expect("instant"));
}

fn map(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn dry_flow(trigger: Value) -> Value {
    let mut start = json!({"trigger": "manual"});
    if let (Some(start), Value::Object(extra)) = (start.as_object_mut(), trigger) {
        start.extend(extra);
    }
    graph(
        vec![
            node("start", "trigger", start),
            node(
                "pick",
                "branch",
                json!({"cases": [{"outcome": "big", "when": {"field": "subject.amount", "op": "gt", "value": "100"}}], "default": "small"}),
            ),
            node("mark", "set_field", json!({"field": "subject.title", "value": "Big"})),
            node("pause", "delay", json!({"for": "PT2H"})),
            node("task", "acme.spy", json!([])),
            node_with(
                "wait",
                "wait",
                json!({"event": "doc.go"}),
                json!({"escalations": [{"after": "PT1H", "actions": [{"type": "start_workflow", "definition": "child"}]}]}),
            ),
            node("done", "end", json!([])),
            node("skip", "end", json!([])),
        ],
        &[
            ("start", "pick", None),
            ("pick", "mark", Some("big")),
            ("pick", "skip", Some("small")),
            ("mark", "pause", None),
            ("pause", "task", None),
            ("task", "wait", None),
            ("wait", "done", Some("received")),
        ],
        Value::Null,
    )
}

async fn child(owner: Option<&common::Company>) -> laravel::Result<()> {
    published(
        "child",
        graph(
            vec![
                node("start", "trigger", json!({"trigger": "manual"})),
                node("done", "end", json!([])),
            ],
            &[("start", "done", None)],
            Value::Null,
        ),
        owner.map(r),
        None,
    )
    .await?;
    Ok(())
}

#[laravel::test(app = common::create)]
async fn walks_the_path_without_writing(app: Application) -> laravel::Result<()> {
    freeze(&app);
    child(None).await?;
    published("flow", dry_flow(json!({})), None, Some("document")).await?;
    let document = create!(Document {
        title: Some("Doc".to_owned()),
        amount: Some(500.0)
    })
    .await?;
    let requester = common::user("Ada").await?;
    let at: Timestamp = "2026-11-02T09:00:00Z".parse().expect("instant");

    let result = workflows()
        .await
        .definition("flow", None)
        .dry_run(None)
        .await?
        .subject(&document)
        .at(at)
        .by(Some(r(&requester)))
        .run()
        .await?;

    assert!(result.valid);
    assert!(result.started);
    assert_eq!(
        result.nodes(),
        ["start", "pick", "mark", "pause", "task", "wait", "done"]
    );
    assert_eq!(result.ended_at.as_deref(), Some("done"));
    assert_eq!(result.ended_by, "end");
    assert_eq!(result.path[2].at, "2026-11-02T09:00:00+00:00");
    assert_eq!(result.path[3].at, "2026-11-02T11:00:00+00:00");
    assert!(result.path[5].assumed);
    let actions: Vec<String> = result
        .actions
        .iter()
        .map(|action| format!("{}:{}:{}", action.node, action.kind, action.status))
        .collect();
    assert_eq!(
        actions,
        [
            "mark:set_field:simulated",
            "task:acme.spy:would_run",
            "wait:escalation:would_run"
        ]
    );
    assert_eq!(result.actions[2].details["due_at"], json!("2026-11-02T12:00:00+00:00"));
    let fresh = Document::query()
        .filter(Document::id.eq(document.id))
        .first()
        .await?
        .expect("doc");
    assert_eq!(fresh.title.as_deref(), Some("Doc"));
    assert!(WorkflowInstance::query().get().await?.is_empty());
    assert!(WorkflowDryRun::query().get().await?.is_empty());
    let rendered = resources::dry_run(&result);
    assert_eq!(rendered["valid"], json!(true));
    assert_eq!(rendered["ended_by"], json!("end"));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn walks_a_sample_subject_and_assumed_outcomes(app: Application) -> laravel::Result<()> {
    freeze(&app);
    child(None).await?;
    published("flow", dry_flow(json!({})), None, Some("document")).await?;
    let flow = workflows().await.definition("flow", None);
    let small = flow
        .dry_run(None)
        .await?
        .sample(map(json!({"amount": "5", "nope": 1})))
        .run()
        .await?;
    let assumed = flow
        .dry_run(None)
        .await?
        .sample(map(json!({"amount": "500"})))
        .assume(BTreeMap::from([("pick".to_owned(), "small".to_owned())]))
        .run()
        .await?;
    assert_eq!(small.nodes(), ["start", "pick", "skip"]);
    assert_eq!(assumed.nodes(), ["start", "pick", "skip"]);
    assert!(assumed.path[1].assumed);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn logs_a_dry_run_as_its_only_write(app: Application) -> laravel::Result<()> {
    freeze(&app);
    child(None).await?;
    published("flow", dry_flow(json!({})), None, Some("document")).await?;
    let requester = common::user("Ada").await?;
    let flow = workflows().await.definition("flow", None);
    flow.dry_run(None)
        .await?
        .sample(map(json!({"amount": "5"})))
        .log(true)
        .by(Some(r(&requester)))
        .run()
        .await?;
    let rows = WorkflowDryRun::query().get().await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].result["ended_by"], json!("end"));
    assert_eq!(rows[0].requester_id, Some(requester.id));
    flow.dry_run(None).await?.log(false).run().await?;
    assert_eq!(WorkflowDryRun::query().get().await?.len(), 1);
    Ok(())
}

fn logging() -> Application {
    common::create_with(&[("WORKFLOWS_DRY_RUN_LOG", "true")])
}

#[laravel::test(app = logging)]
async fn logs_every_dry_run_when_configured(app: Application) -> laravel::Result<()> {
    freeze(&app);
    child(None).await?;
    published("flow", dry_flow(json!({})), None, Some("document")).await?;
    let flow = workflows().await.definition("flow", None);
    flow.dry_run(None).await?.subject(&document(None).await?).run().await?;
    flow.dry_run(None).await?.log(false).run().await?;
    assert_eq!(WorkflowDryRun::query().get().await?.len(), 1);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn reports_why_a_dry_run_would_not_start(app: Application) -> laravel::Result<()> {
    freeze(&app);
    child(None).await?;
    let cases = [
        (
            json!({"inputs": [{"name": "reason", "type": "string", "required": true}]}),
            json!({}),
            "invalid_input",
        ),
        (
            json!({"inputs": [{"name": "go", "type": "boolean"}], "condition": {"field": "input.go", "op": "equals", "value": true}}),
            json!({"go": false}),
            "condition_false",
        ),
    ];
    for (index, (trigger, input, reason)) in cases.into_iter().enumerate() {
        let key = format!("flow-{index}");
        published(&key, dry_flow(trigger), None, Some("document")).await?;
        let result = workflows()
            .await
            .definition(key, None)
            .dry_run(None)
            .await?
            .sample(map(json!({"amount": "5"})))
            .input(map(input))
            .run()
            .await?;
        assert!(!result.started);
        assert_eq!(result.reason.as_deref(), Some(reason));
        assert_eq!(result.ended_by, "not_started");
    }
    Ok(())
}

#[laravel::test(app = common::create)]
async fn refuses_a_subject_of_another_owner(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let acme = company("Acme").await?;
    let globex = company("Globex").await?;
    child(Some(&acme)).await?;
    published("flow", dry_flow(json!({})), Some(r(&acme)), Some("document")).await?;
    let result = workflows()
        .await
        .definition("flow", Some(r(&acme)))
        .dry_run(None)
        .await?
        .subject(&document(Some(&globex)).await?)
        .run()
        .await?;
    assert_eq!(result.reason.as_deref(), Some("owner_mismatch"));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn dry_runs_a_draft_graph_an_invalid_graph_and_an_event_trigger(app: Application) -> laravel::Result<()> {
    freeze(&app);
    child(None).await?;
    published("flow", dry_flow(json!({})), None, Some("document")).await?;
    let workflows = workflows().await;
    let definition = workflows.definition("flow", None).model().await?;
    let invalid = workflows
        .versions()
        .dry_run_graph(
            graph(
                vec![node("start", "trigger", json!({"trigger": "manual"}))],
                &[],
                Value::Null,
            ),
            definition.clone(),
        )
        .run()
        .await?;
    let event = workflows
        .versions()
        .dry_run_graph(
            graph(
                vec![
                    node("start", "trigger", json!({"trigger": "event", "event": "doc.go"})),
                    node("done", "end", json!([])),
                ],
                &[("start", "done", None)],
                Value::Null,
            ),
            definition,
        )
        .event("doc.go", map(json!({"a": 1})))
        .run()
        .await?;
    let version = workflows.definition("flow", None).version(1).await?.expect("v1");
    let walked = workflows
        .versions()
        .dry_run(&version)
        .await?
        .sample(map(json!({"amount": "1"})))
        .run()
        .await?;
    assert!(!invalid.valid);
    assert_eq!(invalid.reason.as_deref(), Some("invalid_graph"));
    assert_eq!(event.nodes(), ["start", "done"]);
    assert_eq!(walked.nodes(), ["start", "pick", "skip"]);
    let numbered = workflows
        .definition("flow", None)
        .dry_run(Some(1))
        .await?
        .sample(map(json!({"amount": "1"})))
        .run()
        .await?;
    assert_eq!(numbered.nodes(), ["start", "pick", "skip"]);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn counts_the_in_flight_instances_per_node_and_status(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published(
        "flow",
        graph(
            vec![
                node("start", "trigger", json!({"trigger": "manual"})),
                node("wait", "wait", json!({"event": "doc.go"})),
                node("spy", "acme.spy", json!({"mode": "fail"})),
                node("done", "end", json!([])),
            ],
            &[
                ("start", "wait", None),
                ("wait", "spy", Some("received")),
                ("spy", "done", None),
            ],
            Value::Null,
        ),
        None,
        Some("document"),
    )
    .await?;
    let doc = document(None).await?;
    let first = common::start("flow", &doc).await?;
    common::start("flow", &doc).await?;
    common::start("flow", &doc).await?;
    let workflows = workflows().await;
    workflows.instances().cancel(first, None).await?;
    workflows.subject(&doc).emit("doc.go", Map::new(), None, None).await?;
    common::start("flow", &doc).await?;

    let definition = workflows.definition("flow", None).model().await?;
    let version = workflows.definition("flow", None).version(1).await?.expect("current");
    assert_eq!(definition.current_version_id, Some(version.id));
    let overlay = workflows.versions().overlay(version).await?;
    assert_eq!(overlay.total, 3);
    assert_eq!(
        overlay
            .node("wait")
            .map(workflows_for_rust_laravel::data::NodeOverlay::to_value),
        Some(json!({"node": "wait", "running": 0, "waiting": 1, "failed": 0}))
    );
    assert_eq!(overlay.node("spy").map(|node| node.failed), Some(2));
    assert!(overlay.node("done").is_none());
    assert_eq!(resources::overlay(&overlay), overlay.to_value());
    let cancelled = WorkflowInstance::query()
        .filter(WorkflowInstance::status.eq(InstanceStatus::Cancelled))
        .get()
        .await?;
    assert_eq!(cancelled.len(), 1);
    Ok(())
}

#[test]
fn collects_would_do_side_effects() {
    let result = StepResult::complete("next", Map::new())
        .would_do("Create task", map(json!({"title": "Order"})))
        .would_do("Notify", Map::new());
    assert_eq!(result.would_do.len(), 2);
    assert_eq!(
        Value::Object(result.would_do[0].details.clone()),
        json!({"title": "Order"})
    );
    assert_eq!(result.would_do[1].description, "Notify");
}

#[laravel::test(app = common::create)]
async fn shows_each_simulated_steps_input(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published(
        "flow",
        graph(
            vec![
                node(
                    "start",
                    "trigger",
                    json!({"trigger": "manual", "inputs": [{"name": "title", "type": "string"}]}),
                ),
                node("task", "acme.create_task", json!({"title": "Order"})),
                node(
                    "mark",
                    "set_field",
                    json!({"field": "subject.title", "value": {"ref": "input.title"}}),
                ),
                node("done", "end", json!([])),
            ],
            &[("start", "task", None), ("task", "mark", None), ("mark", "done", None)],
            Value::Null,
        ),
        None,
        Some("document"),
    )
    .await?;
    let path = workflows()
        .await
        .definition("flow", None)
        .dry_run(None)
        .await?
        .subject(&document(None).await?)
        .input(map(json!({"title": "Renamed"})))
        .run()
        .await?
        .path;
    assert_eq!(
        Value::Object(path[0].input.clone()),
        json!({"input": {"title": "Renamed"}, "trigger": []})
    );
    assert_eq!(Value::Object(path[1].input.clone()), json!({"title": "Order"}));
    assert_eq!(
        Value::Object(path[2].input.clone()),
        json!({"field": "subject.title", "value": "Renamed"})
    );
    assert_eq!(
        path[2].to_value()["input"],
        json!({"field": "subject.title", "value": "Renamed"})
    );
    Ok(())
}

fn approval_tree() -> Value {
    graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node(
                "approve",
                "approval",
                json!({"approvers": [{"kind": "triggered_by"}], "rule": "any"}),
            ),
            node("task", "acme.create_task", json!({"title": "Order"})),
            node("chase", "wait", json!({"event": "doc.signed", "timeout": "P1D"})),
            node("done", "end", json!([])),
            node("no", "end", json!({"status": "failed"})),
        ],
        &[
            ("start", "approve", None),
            ("approve", "task", Some("approved")),
            ("approve", "no", Some("rejected")),
            ("approve", "chase", Some("expired")),
            ("task", "done", None),
            ("chase", "done", Some("received")),
            ("chase", "no", Some("timed_out")),
        ],
        Value::Null,
    )
}

#[laravel::test(app = common::create)]
async fn explores_every_branch_of_an_approval(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let mut steps = FakedSteps::new();
    let outcomes = vec!["approved".to_owned(), "rejected".to_owned(), "expired".to_owned()];
    steps.fake("approval", "approved", Some(outcomes)).await?;
    published("flow", approval_tree(), None, Some("document")).await?;
    let tree = workflows()
        .await
        .definition("flow", None)
        .dry_run(None)
        .await?
        .explore()
        .await?;
    let mut paths: Vec<Vec<&str>> = tree.paths().into_iter().map(|result| result.nodes()).collect();
    assert_eq!(tree.branches_at.as_deref(), Some("approve"));
    let mut outcomes: Vec<&str> = tree.branches.iter().map(|(outcome, _)| outcome.as_str()).collect();
    // With the approvals bridge installed the real type also ends `cancelled` (unwired here).
    if cfg!(feature = "approvals") {
        assert_eq!(outcomes.pop(), Some("cancelled"));
        paths.pop();
    }
    assert_eq!(outcomes, ["approved", "rejected", "expired"]);
    assert_eq!(
        paths,
        [
            vec!["start", "approve", "task", "done"],
            vec!["start", "approve", "no"],
            vec!["start", "approve", "chase", "done"],
            vec!["start", "approve", "chase", "no"],
        ]
    );
    assert_eq!(tree.to_value()["branches"]["expired"]["branches_at"], json!("chase"));
    assert!(WorkflowDryRun::query().get().await?.is_empty());
    steps.restore();
    Ok(())
}

fn tight() -> Application {
    common::create_with(&[("WORKFLOWS_GRAPH_MAX_NODES", "5")])
}

#[laravel::test(app = tight)]
async fn stops_exploring_when_the_walk_budget_runs_out(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published(
        "flow",
        graph(
            vec![
                node("start", "trigger", json!({"trigger": "manual"})),
                node("first", "wait", json!({"event": "doc.signed", "timeout": "P1D"})),
                node("second", "wait", json!({"event": "doc.sealed", "timeout": "P1D"})),
                node("done", "end", json!([])),
                node("late", "end", json!([])),
            ],
            &[
                ("start", "first", None),
                ("first", "second", Some("received")),
                ("first", "second", Some("timed_out")),
                ("second", "done", Some("received")),
                ("second", "late", Some("timed_out")),
            ],
            Value::Null,
        ),
        None,
        None,
    )
    .await?;
    let tree = workflows()
        .await
        .definition("flow", None)
        .dry_run(None)
        .await?
        .explore()
        .await?;
    assert_eq!(tree.paths().len(), 3);
    let timed_out = tree
        .branches
        .iter()
        .find(|(outcome, _)| outcome == "timed_out")
        .map(|(_, branch)| branch)
        .expect("timed_out");
    assert_eq!(
        timed_out.branches,
        [] as [(std::string::String, workflows_for_rust_laravel::DryRunTree); 0]
    );
    Ok(())
}

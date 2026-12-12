//! The fake and the testing helpers, as the PHP twin's `FakeTest`.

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
// One test per PHP test, so some run long; scripted step types are async by trait.
#![allow(
    clippy::too_many_lines,
    clippy::unused_async,
    clippy::field_reassign_with_default,
    clippy::items_after_statements
)]

mod common;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::Arc;

use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use serde_json::{Map, Value, json};
use workflows_for_rust_laravel::data::{CreateDefinition, WebhookDelivery};
use workflows_for_rust_laravel::enums::{InstanceStatus, WorkflowOperation};
use workflows_for_rust_laravel::models::WorkflowInstance;
use workflows_for_rust_laravel::steps::{StepContext, StepResult};
use workflows_for_rust_laravel::testing::{self, FakedSteps, Scripted};
use workflows_for_rust_laravel::{WorkflowsApi, WorkflowsFake, workflows};

use common::{document, graph, node, published, r};

fn freeze(app: &Application) {
    app.travel_to(
        "2026-11-04T10:00:00Z"
            .parse::<Timestamp>()
            .unwrap_or(Timestamp::UNIX_EPOCH),
    );
}

/// The panic message `check` raises, or `None` when it passes.
fn failure(check: impl FnOnce()) -> Option<String> {
    catch_unwind(AssertUnwindSafe(check)).err().map(|panic| {
        panic
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| panic.downcast_ref::<&str>().map(|text| (*text).to_owned()))
            .unwrap_or_default()
    })
}

fn fake(app: &Application) -> Arc<WorkflowsFake> {
    let fake = Arc::new(WorkflowsFake::new());
    app.swap_as(fake.clone() as Arc<dyn WorkflowsApi>);
    fake
}

fn template() -> Value {
    json!({"schema": "roundly.workflows.template/v1", "definition": {"key": "tpl", "name": "Tpl"}, "graph": common::simple()})
}

const CASES: [&str; 20] = [
    "started",
    "emitted",
    "created",
    "edited",
    "published",
    "retired",
    "activated",
    "restored",
    "draft_discarded",
    "flag_resolved",
    "webhook_rotated",
    "imported",
    "webhook_received",
    "webhook_delivery_received",
    "retried",
    "cancelled",
    "woken",
    "pruned",
    "touched",
    "synced",
];

async fn call(case: &str, instance: &WorkflowInstance, doc: &common::Document) -> laravel::Result<()> {
    let workflows = workflows().await;
    let flow = workflows.definition("flow", None);
    match case {
        "started" => drop(workflows.start("flow").dispatch().await?),
        "emitted" => drop(workflows.emit("doc.signed", Map::new()).await?),
        "created" => drop(workflows.definitions().create("onboarding", "O", None, None).await?),
        "edited" => drop(flow.edit(common::simple(), None).await?),
        "published" => drop(flow.publish(None).await?),
        "retired" => drop(flow.retire().await?),
        "activated" => drop(flow.activate().await?),
        "restored" => drop(workflows.definitions().restore("flow", None).await?),
        "draft_discarded" => drop(flow.discard_draft().await?),
        "flag_resolved" => drop(flow.resolve_flag("notify", "/recipients").await?),
        "webhook_rotated" => drop(flow.rotate_webhook().await?),
        "imported" => drop(workflows.versions().import_value(&template(), None, None).await?),
        "webhook_received" => drop(workflows.triggers().webhook("wh_1", Map::new(), Vec::new()).await?),
        "webhook_delivery_received" => drop(
            workflows
                .triggers()
                .delivery(WebhookDelivery {
                    endpoint: "7".into(),
                    owner: None,
                    delivery_id: "evt_1".into(),
                    payload: Map::new(),
                })
                .await?,
        ),
        "retried" => drop(workflows.instances().retry(instance.clone()).await?),
        "cancelled" => drop(workflows.instances().cancel(instance.clone(), None).await?),
        "woken" => drop(workflows.wake(None).await?),
        "pruned" => drop(workflows.prune().await?),
        "touched" => drop(workflows.subject(doc).touch().await?),
        _ => drop(
            workflows
                .definitions()
                .sync(Some(PathBuf::from("/definitions")), None, false, false)
                .await?,
        ),
    }
    Ok(())
}

fn positive(case: &str, fake: &WorkflowsFake, instance: &WorkflowInstance, doc: &common::Document) {
    match case {
        "started" => fake.assert_started("flow", None),
        "emitted" => fake.assert_emitted("doc.signed", None),
        "created" => fake.assert_created("onboarding"),
        "edited" => fake.assert_edited(
            "flow",
            Some(&|graph: &Value| graph["nodes"].as_array().map(Vec::len) == Some(2)),
        ),
        "published" => fake.assert_published("flow"),
        "retired" => fake.assert_retired("flow"),
        "activated" => fake.assert_activated("flow"),
        "restored" => fake.assert_restored("flow"),
        "draft_discarded" => fake.assert_draft_discarded("flow"),
        "flag_resolved" => fake.assert_flag_resolved("flow", Some("notify"), Some("/recipients")),
        "webhook_rotated" => fake.assert_webhook_rotated("flow"),
        "imported" => fake.assert_imported(Some("tpl")),
        "webhook_received" => fake.assert_webhook_received("wh_1"),
        "webhook_delivery_received" => fake.assert_webhook_delivery_received("7"),
        "retried" => fake.assert_retried(instance),
        "cancelled" => fake.assert_cancelled(instance),
        "woken" => fake.assert_woken(Some(1)),
        "pruned" => fake.assert_pruned(),
        "touched" => fake.assert_touched(Some(&r(doc))),
        _ => fake.assert_synced(Some(&PathBuf::from("/definitions")), Some(false)),
    }
}

fn negative(case: &str, fake: &WorkflowsFake, instance: &WorkflowInstance, doc: &common::Document) {
    match case {
        "started" => fake.assert_not_started("flow"),
        "emitted" => fake.assert_nothing_emitted(),
        "created" => fake.assert_not_created("onboarding"),
        "edited" => fake.assert_not_edited("flow"),
        "published" => fake.assert_not_published("flow"),
        "retired" => fake.assert_not_retired("flow"),
        "activated" => fake.assert_not_activated("flow"),
        "restored" => fake.assert_not_restored("flow"),
        "draft_discarded" => fake.assert_draft_not_discarded("flow"),
        "flag_resolved" => fake.assert_no_flag_resolved("flow"),
        "webhook_rotated" => fake.assert_webhook_not_rotated("flow"),
        "imported" => fake.assert_nothing_imported(),
        "webhook_received" => fake.assert_webhook_not_received("wh_1"),
        "webhook_delivery_received" => fake.assert_webhook_delivery_not_received("7"),
        "retried" => fake.assert_not_retried(instance),
        "cancelled" => fake.assert_not_cancelled(instance),
        "woken" => fake.assert_not_woken(),
        "pruned" => fake.assert_not_pruned(),
        "touched" => fake.assert_not_touched(Some(&r(doc))),
        _ => fake.assert_not_synced(),
    }
}

#[laravel::test(app = common::create)]
async fn every_assertion_has_a_passing_and_a_failing_case(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let doc = document(None).await?;
    published("flow", common::simple(), None, Some("document")).await?;
    let instance = common::start("flow", &doc).await?;
    for case in CASES {
        let fake = fake(&app);
        assert!(
            failure(|| positive(case, &fake, &instance, &doc)).is_some(),
            "{case} passes on silence"
        );
        negative(case, &fake, &instance, &doc);
        fake.assert_nothing_recorded();

        call(case, &instance, &doc).await?;

        positive(case, &fake, &instance, &doc);
        assert!(
            failure(|| negative(case, &fake, &instance, &doc)).is_some(),
            "{case}: negative passes"
        );
        assert!(
            failure(|| fake.assert_nothing_recorded()).is_some(),
            "{case}: nothing recorded"
        );
    }
    Ok(())
}

#[laravel::test(app = common::create)]
async fn records_starts_and_asserts_them(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("flow", common::simple(), None, None).await?;
    let fake = fake(&app);
    assert!(failure(|| fake.assert_started("flow", None)).is_some());
    fake.assert_nothing_started();

    let mut input = Map::new();
    input.insert("a".into(), json!(1));
    let result = workflows().await.start("flow").input(input.clone()).dispatch().await?;
    assert!(result.instance.is_none());
    assert!(!result.created);
    assert_eq!(result.skipped.as_deref(), Some("faked"));
    assert!(WorkflowInstance::query().get().await?.is_empty());

    fake.assert_started("flow", None);
    fake.assert_started_times("flow", 1, Some(&|data| data.input == input));
    fake.assert_not_started("other");
    assert!(failure(|| fake.assert_started("flow", Some(&|data| data.input.is_empty()))).is_some());
    let message = failure(|| fake.assert_started_times("flow", 2, None)).unwrap_or_default();
    assert!(message.contains("started 1 time(s)"), "{message}");
    assert!(failure(|| fake.assert_not_started("flow")).is_some());
    assert!(failure(|| fake.assert_nothing_started()).is_some());
    Ok(())
}

#[laravel::test(app = common::create)]
async fn records_emits_and_asserts_them(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let fake = fake(&app);
    assert!(failure(|| fake.assert_emitted("doc.signed", None)).is_some());
    let mut payload = Map::new();
    payload.insert("by".into(), json!("x"));
    let doc = document(None).await?;
    let result = workflows()
        .await
        .subject(&doc)
        .emit("doc.signed", payload.clone(), None, None)
        .await?;
    assert!(result.started.is_empty());
    fake.assert_emitted("doc.signed", None);
    fake.assert_emitted("doc.signed", Some(&|data| data.payload == payload));
    fake.assert_not_emitted("doc.other");
    assert!(failure(|| fake.assert_not_emitted("doc.signed")).is_some());
    assert!(failure(|| fake.assert_emitted("doc.signed", Some(&|_| false))).is_some());
    Ok(())
}

#[laravel::test(app = common::create)]
async fn returns_unsaved_stand_ins_and_names_keys_in_failures(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let workflows = workflows().await;
    workflows.definitions().create("flow", "Flow", None, None).await?;
    workflows.definition("flow", None).edit(common::simple(), None).await?;
    let doc = document(None).await?;
    let instance = {
        published("other", common::simple(), None, Some("document")).await?;
        common::start("other", &doc).await?
    };
    let fake = fake(&app);
    let workflows = workflows_for_rust_laravel::workflows().await;

    let created = workflows
        .definitions()
        .create("onboarding", "Onboarding", None, None)
        .await?;
    assert_eq!(created.id, workflows_for_rust_laravel::WorkflowId::default());
    assert_eq!(created.key, "onboarding");
    let created = workflows
        .definitions()
        .create_with(CreateDefinition::new("second", "Second"))
        .await?;
    assert_eq!(created.key, "second");
    let flow = workflows.definition("flow", None);
    for definition in [
        workflows.definitions().restore("flow", None).await?,
        flow.discard_draft().await?,
        flow.retire().await?,
        flow.activate().await?,
        flow.rotate_webhook().await?,
    ] {
        assert_eq!(definition.key, "flow");
    }
    let _ = flow.edit(common::simple(), None).await?;
    let _ = flow.publish(None).await?;
    let _ = flow.resolve_flag("start", "/config").await?;
    let imported = workflows.versions().import_value(&template(), None, None).await?;
    assert_eq!(imported.definition.key, "tpl");
    assert_eq!(
        workflows.definition("flow", None).model().await?.current_version_id,
        None
    );
    assert_eq!(fake.recorded(Some(WorkflowOperation::Edit)).len(), 1);
    assert_eq!(fake.recorded(Some(WorkflowOperation::RotateWebhook)).len(), 1);

    assert_eq!(workflows.instances().retry(instance.clone()).await?.id, instance.id);
    assert_eq!(
        workflows
            .instances()
            .cancel(instance.clone(), Some("no".into()))
            .await?
            .id,
        instance.id
    );
    assert_eq!(
        workflows
            .triggers()
            .webhook("wh_1", Map::new(), Vec::new())
            .await?
            .skipped
            .as_deref(),
        Some("faked")
    );
    assert_eq!(workflows.subject(&doc).touch().await?, 0);
    assert_eq!(workflows.signal("x", None, Map::new()).await?, 0);
    assert_eq!(
        fake.recorded(Some(WorkflowOperation::Signal))[0].key.as_deref(),
        Some("x")
    );

    let fresh = fake_only(&app);
    let message = failure(|| fresh.assert_published("onboarding")).unwrap_or_default();
    assert!(message.contains("[onboarding]"), "{message}");
    let message = failure(|| fresh.assert_retried(&instance)).unwrap_or_default();
    assert!(message.contains(&instance.ulid), "{message}");
    let message = failure(|| fresh.assert_imported(None)).unwrap_or_default();
    assert!(message.contains("Expected a template to be imported"), "{message}");
    let message = failure(|| fresh.assert_imported(Some("x"))).unwrap_or_default();
    assert!(message.contains("[x]"), "{message}");
    let message = failure(|| fresh.assert_woken(Some(2))).unwrap_or_default();
    assert!(message.contains("woken 0 time(s)"), "{message}");
    assert!(failure(|| fresh.assert_woken(None)).is_some());
    let message = failure(|| fresh.assert_touched(None)).unwrap_or_default();
    assert!(message.contains("Expected a subject to be touched"), "{message}");
    assert!(failure(|| fresh.assert_synced(None, None)).is_some());
    workflows_for_rust_laravel::workflows()
        .await
        .subject(&doc)
        .touch()
        .await?;
    let message = failure(|| fresh.assert_not_touched(None)).unwrap_or_default();
    assert!(message.contains("Expected no subject"), "{message}");
    fresh.assert_touched(None);
    Ok(())
}

fn fake_only(app: &Application) -> Arc<WorkflowsFake> {
    fake(app)
}

#[laravel::test(app = common::create)]
async fn runs_the_real_action_under_passthrough(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let fake = fake(&app);
    fake.passthrough(true);
    let workflows = workflows().await;
    let definition = workflows.definitions().create("flow", "Flow", None, None).await?;
    assert_ne!(definition.id, workflows_for_rust_laravel::WorkflowId::default());
    assert_ne!(
        workflows
            .definition("flow", None)
            .edit(common::simple(), None)
            .await?
            .id,
        workflows_for_rust_laravel::WorkflowId::default()
    );
    assert_eq!(workflows.definition("flow", None).publish(None).await?.number, 1);
    let instance = workflows.start("flow").dispatch().await?.instance;
    assert!(instance.is_some());
    fake.assert_started_times("flow", 1, None);
    let version = workflows.definition("flow", None).version(1).await?.expect("version");
    let ran = workflows.versions().dry_run(&version).await?.run().await?;
    assert_eq!(ran.nodes(), ["start", "done"]);
    assert!(fake.recorded(Some(WorkflowOperation::DryRun)).is_empty());
    fake.passthrough(false);
    workflows.start("flow").dispatch().await?;
    assert_eq!(WorkflowInstance::query().get().await?.len(), 1);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn builds_graphs_under_the_fake(app: Application) -> laravel::Result<()> {
    let fake = fake(&app);
    let workflows = workflows().await;
    let graph = workflows
        .graph()
        .trigger("start", workflows_for_rust_laravel::graph::build::Trigger::manual([]))
        .end("done", None, None)
        .chain(&["start", "done"]);
    assert!(workflows.versions().validate_built(&graph, None, None).await?.valid());
    fake.assert_nothing_recorded();
    Ok(())
}

fn task_flow() -> Value {
    graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node("task", "acme.create_task", json!({"title": "Order"})),
            node("done", "end", json!([])),
        ],
        &[("start", "task", None), ("task", "done", None)],
        Value::Null,
    )
}

#[laravel::test(app = common::create)]
async fn scripts_an_outcome_for_a_registered_step_type(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let doc = document(None).await?;
    published("flow", task_flow(), None, Some("document")).await?;
    let mut steps = FakedSteps::new();
    let mut output = Map::new();
    output.insert("task_id".into(), json!(7));
    steps
        .fake(
            "acme.create_task",
            Scripted::With(Arc::new(move |_: &StepContext| {
                Ok(StepResult::complete("next", output.clone()))
            })),
            None,
        )
        .await?;
    let instance = common::start("flow", &doc).await?;
    testing::assert_instance_status(&instance, InstanceStatus::Completed).await;
    assert_eq!(common::steps::TASK_CALLS.load(std::sync::atomic::Ordering::SeqCst), 0);
    let steps_run = workflows().await.instances().steps(&instance).await?;
    let task = steps_run.iter().find(|run| run.node_id == "task").expect("task run");
    assert_eq!(task.output, Some(json!({"task_id": 7})));
    steps.assert_step_ran(
        "acme.create_task",
        Some(1),
        Some(&|context: &StepContext| context.config().get("title") == Some(&json!("Order"))),
    );
    steps.restore();
    Ok(())
}

#[laravel::test(app = common::create)]
async fn scripts_an_unregistered_bridged_type_with_declared_outcomes(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let doc = document(None).await?;
    let mut steps = FakedSteps::new();
    let outcomes = vec!["approved".to_owned(), "rejected".to_owned(), "expired".to_owned()];
    let previous = workflows_for_rust_laravel::steps::catalogue().await.find("approval");
    if previous.is_none() {
        assert!(steps.fake("approval", "rejected", None).await.is_err());
    }
    steps.fake("approval", "rejected", Some(outcomes)).await?;
    published(
        "flow",
        graph(
            vec![
                node("start", "trigger", json!({"trigger": "manual"})),
                node(
                    "approve",
                    "approval",
                    json!({"approvers": [{"kind": "triggered_by"}], "rule": "any"}),
                ),
                node("yes", "end", json!([])),
                node("no", "end", json!({"status": "failed", "reason": "Rejected"})),
            ],
            &[
                ("start", "approve", None),
                ("approve", "yes", Some("approved")),
                ("approve", "no", Some("rejected")),
                ("approve", "no", Some("expired")),
            ],
            Value::Null,
        ),
        None,
        Some("document"),
    )
    .await?;
    let instance = common::start("flow", &doc).await?;
    testing::assert_path(&instance, &["start", "approve", "no"]).await;
    testing::assert_failed_with(&instance, "ended_by_graph", None).await;
    steps.assert_step_ran("approval", Some(1), None);
    steps.restore();
    assert_eq!(
        workflows_for_rust_laravel::steps::catalogue()
            .await
            .find("approval")
            .is_some(),
        previous.is_some()
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn still_authorizes_a_scripted_side_effect_step(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let doc = laravel::model::create!(common::Document {
        title: Some(common::FORBIDDEN.to_owned())
    })
    .await?;
    let mut steps = FakedSteps::new();
    steps.fake("acme.create_task", "next", None).await?;
    published("flow", task_flow(), None, Some("document")).await?;
    let instance = common::start("flow", &doc).await?;
    testing::assert_failed_with(&instance, "authorization_denied", None).await;
    steps.assert_step_not_ran("acme.create_task");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn restores_the_real_step_type(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let catalogue = workflows_for_rust_laravel::steps::catalogue().await;
    let original = catalogue.find("acme.create_task").expect("registered");
    let mut steps = FakedSteps::new();
    steps.fake("acme.create_task", "next", None).await?;
    let scripted = steps.fake("acme.create_task", "next", None).await?;
    steps.fake("acme.unknown", "next", Some(vec!["next".into()])).await?;
    assert!(Arc::ptr_eq(&scripted.original().expect("original"), &original));
    assert!(!Arc::ptr_eq(
        &catalogue.find("acme.create_task").expect("faked"),
        &original
    ));
    let error = steps.fake("acme.nothing", "next", None).await.expect_err("outcomes");
    assert!(error.to_string().contains("pass the outcomes"), "{error}");
    assert!(format!("{steps:?}").contains("acme.create_task"));
    steps.restore();
    assert!(Arc::ptr_eq(
        &catalogue.find("acme.create_task").expect("restored"),
        &original
    ));
    assert!(catalogue.find("acme.unknown").is_none());
    Ok(())
}

#[laravel::test(app = common::create)]
async fn asserts_step_runs_with_a_where_clause(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let doc = document(None).await?;
    published("flow", task_flow(), None, Some("document")).await?;
    let mut steps = FakedSteps::new();
    let scripted = steps
        .fake("acme.create_task", StepResult::complete("next", Map::new()), None)
        .await?;
    steps.assert_step_not_ran("acme.create_task");
    assert!(failure(|| steps.assert_step_ran("acme.create_task", None, None)).is_some());

    common::start("flow", &doc).await?;

    steps.assert_step_ran("acme.create_task", None, None);
    assert!(
        failure(|| steps.assert_step_ran(
            "acme.create_task",
            None,
            Some(&|context: &StepContext| context.config().get("title") == Some(&json!("Other")))
        ))
        .is_some()
    );
    let message = failure(|| steps.assert_step_ran("acme.create_task", Some(2), None)).unwrap_or_default();
    assert!(message.contains("ran 1 time(s)"), "{message}");
    assert!(failure(|| steps.assert_step_not_ran("acme.create_task")).is_some());

    use workflows_for_rust_laravel::steps::StepType;
    assert_eq!(scripted.label(), "Create task");
    assert_eq!(scripted.category(), "custom");
    assert_eq!(scripted.description(), None);
    assert!(scripted.has_side_effects());
    assert_eq!(scripted.ability().as_deref(), Some("createTask"));
    assert!(!scripted.supports_escalations());
    assert_eq!(scripted.owner_specific_paths(), [] as [std::string::String; 0]);
    assert!(format!("{scripted:?}").contains("acme.create_task"));
    steps.restore();
    Ok(())
}

#[laravel::test(app = common::create)]
async fn travels_and_wakes_then_asserts_where_the_instance_stands(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let doc = document(None).await?;
    published(
        "flow",
        graph(
            vec![
                node("start", "trigger", json!({"trigger": "manual"})),
                node("pause", "delay", json!({"for": "PT2H"})),
                node("done", "end", json!([])),
            ],
            &[("start", "pause", None), ("pause", "done", None)],
            Value::Null,
        ),
        None,
        Some("document"),
    )
    .await?;
    let instance = common::start("flow", &doc).await?;
    testing::assert_instance_at(&instance, "pause").await;
    testing::assert_waiting_at(&instance, "pause").await;
    testing::assert_instance_status(&instance, InstanceStatus::Waiting).await;

    testing::travel_and_wake(&app, 3.hours()).await?;

    testing::assert_instance_status(&instance, InstanceStatus::Completed).await;
    testing::assert_path(&instance, &["start", "pause", "done"]).await;
    testing::assert_completed_via(&instance, &["start", "pause", "done"]).await;
    assert_eq!(testing::path(&instance).await, ["start", "pause", "done"]);
    Ok(())
}

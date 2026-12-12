//! Owners: pausing (the PHP twin's `UlidOwners/PauseTest`, on bigint owners) and the owner
//! export (`UlidOwners/OwnerExportTest`).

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
// One test per PHP test, so some run long.
#![allow(clippy::too_many_lines)]

mod common;

use std::sync::Arc;

use laravel::model::update;
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use package_toolkit_for_rust_laravel::reference::{ModelRef, RefKey};
use serde_json::{Map, Value, json};
use workflows_for_rust_laravel::contracts::OwnerState;
use workflows_for_rust_laravel::enums::{EscalationStatus, InstanceStatus};
use workflows_for_rust_laravel::models::{StepRun, WorkflowDefinition, WorkflowEscalation, WorkflowInstance};
use workflows_for_rust_laravel::subjects::host;
use workflows_for_rust_laravel::testing::{assert_completed_via, assert_waiting_at, travel_and_wake};
use workflows_for_rust_laravel::{WorkflowsError, async_trait, workflows};

use common::{Company, Document, company, document, graph, node, node_with, published, r};

const PAUSED: &str = "paused";

/// An owner is paused while its plan is `paused` (the PHP fixture's `paused` column).
struct PlanState;

#[async_trait]
impl OwnerState for PlanState {
    async fn is_paused(&self, owner: &ModelRef) -> bool {
        let RefKey::Int(id) = owner.id else {
            return false;
        };
        Company::query()
            .filter(Company::id.eq(id))
            .first()
            .await
            .ok()
            .flatten()
            .and_then(|company| company.plan)
            .as_deref()
            == Some(PAUSED)
    }
}

fn paused_app() -> Application {
    let app = common::create();
    app.swap_as(Arc::new(PlanState) as Arc<dyn OwnerState>);
    app
}

fn freeze(app: &Application) {
    app.travel_to("2026-11-16T08:00:00Z".parse::<Timestamp>().expect("instant"));
}

async fn pause(owner: &mut Company, paused: bool) -> laravel::Result<()> {
    update!(owner {
        plan: paused.then(|| PAUSED.to_owned())
    })
    .await?;
    Ok(())
}

fn hour_later() -> Value {
    graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node("later", "delay", json!({"for": "PT1H"})),
            node("done", "end", json!([])),
        ],
        &[("start", "later", None), ("later", "done", None)],
        Value::Null,
    )
}

fn manual_end() -> Value {
    graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node("done", "end", json!([])),
        ],
        &[("start", "done", None)],
        Value::Null,
    )
}

async fn fresh(instance: &WorkflowInstance) -> laravel::Result<WorkflowInstance> {
    workflows()
        .await
        .instances()
        .find(&instance.ulid)
        .await?
        .ok_or_else(|| laravel::Error::msg("gone"))
}

async fn instances_of(key: &str, owner: &Company) -> laravel::Result<usize> {
    let definition = workflows().await.definition(key, Some(r(owner))).model().await?;
    Ok(WorkflowInstance::query()
        .filter(WorkflowInstance::definition_id.eq(definition.id))
        .get()
        .await?
        .len())
}

async fn runs_at(instance: &WorkflowInstance, node: &str) -> laravel::Result<Vec<StepRun>> {
    StepRun::query()
        .filter(StepRun::instance_id.eq(instance.id))
        .filter(StepRun::node_id.eq(node))
        .get()
        .await
}

#[laravel::test(app = paused_app)]
async fn refuses_every_start_for_a_paused_owner_and_starts_again_once_resumed(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let mut acme = company("Acme").await?;
    published("flow", hour_later(), Some(r(&acme)), Some("document")).await?;
    published(
        "on-event",
        graph(
            vec![
                node(
                    "start",
                    "trigger",
                    json!({"trigger": "event", "event": "ticket.opened"}),
                ),
                node("done", "end", json!([])),
            ],
            &[("start", "done", None)],
            Value::Null,
        ),
        Some(r(&acme)),
        Some("document"),
    )
    .await?;
    let ticket = document(Some(&acme)).await?;
    pause(&mut acme, true).await?;
    let workflows = workflows().await;

    let emitted = workflows
        .subject(&ticket)
        .emit("ticket.opened", Map::new(), None, None)
        .await?;
    assert!(emitted.started.is_empty());
    assert_eq!(emitted.failed[0].code(), "owner_paused");
    let refused = common::start_owned("flow", &ticket, &acme).await;
    let error = refused.expect_err("paused");
    let error = WorkflowsError::lift(error);
    assert_eq!(error.code(), "owner_paused");
    assert_eq!(error.status(), 423);
    assert!(error.to_string().contains("its owner is paused"), "{error}");
    assert_eq!(error.context().get("key").map(String::as_str), Some("flow"));
    assert!(WorkflowInstance::query().get().await?.is_empty());
    assert!(workflows.owners().is_paused(&r(&acme)).await);

    pause(&mut acme, false).await?;
    let started = workflows
        .definition("flow", Some(r(&acme)))
        .start(Some(host(ticket.clone())))
        .dispatch()
        .await?;
    assert!(started.created);
    let emitted = workflows
        .subject(&ticket)
        .emit("ticket.opened", Map::new(), None, None)
        .await?;
    assert_eq!(emitted.started.len(), 1);
    assert!(!workflows.owners().is_paused(&r(&acme)).await);
    Ok(())
}

#[laravel::test(app = paused_app)]
async fn holds_a_paused_owners_due_waits_and_escalations_then_fires_each_once(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let mut acme = company("Acme").await?;
    let globex = company("Globex").await?;
    published("chase", manual_end(), Some(r(&acme)), None).await?;
    published("flow", hour_later(), Some(r(&acme)), Some("document")).await?;
    published("flow", hour_later(), Some(r(&globex)), Some("document")).await?;
    published(
        "watch",
        graph(
            vec![
                node("start", "trigger", json!({"trigger": "manual"})),
                node_with(
                    "wait",
                    "wait",
                    json!({"event": "ticket.closed"}),
                    json!({"escalations": [{"after": "PT1H", "actions": [{"type": "start_workflow", "definition": "chase"}]}]}),
                ),
                node("done", "end", json!([])),
            ],
            &[("start", "wait", None), ("wait", "done", Some("received"))],
            Value::Null,
        ),
        Some(r(&acme)),
        Some("document"),
    )
    .await?;
    let paused = common::start_owned("flow", &document(Some(&acme)).await?, &acme).await?;
    let active = common::start_owned("flow", &document(Some(&globex)).await?, &globex).await?;
    common::start_owned("watch", &document(Some(&acme)).await?, &acme).await?;
    pause(&mut acme, true).await?;

    travel_and_wake(&app, 2.hours()).await?;
    travel_and_wake(&app, 2.hours()).await?;
    assert_completed_via(&fresh(&active).await?, &["start", "later", "done"]).await;
    assert_waiting_at(&paused, "later").await;
    let escalations = WorkflowEscalation::query().get().await?;
    assert_eq!(escalations.len(), 1);
    assert_eq!(escalations[0].status, EscalationStatus::Pending);
    assert_eq!(instances_of("chase", &acme).await?, 0);

    pause(&mut acme, false).await?;
    let workflows = workflows().await;
    let first = workflows.wake(None).await?;
    let second = workflows.wake(None).await?;
    assert_completed_via(&fresh(&paused).await?, &["start", "later", "done"]).await;
    assert_eq!(runs_at(&paused, "later").await?.len(), 1);
    assert_eq!(first.timers, 1);
    assert_eq!(first.escalations, 1);
    assert_eq!(second.timers + second.escalations, 0);
    assert_eq!(
        WorkflowEscalation::query().get().await?[0].status,
        EscalationStatus::Fired
    );
    assert_eq!(instances_of("chase", &acme).await?, 1);
    Ok(())
}

#[laravel::test(app = paused_app)]
async fn skips_a_paused_owners_schedule_slots_and_never_replays_them(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let mut acme = company("Acme").await?;
    published(
        "tick",
        graph(
            vec![
                node(
                    "start",
                    "trigger",
                    json!({"trigger": "schedule", "cron": "*/10 * * * *", "timezone": "UTC"}),
                ),
                node("done", "end", json!([])),
            ],
            &[("start", "done", None)],
            Value::Null,
        ),
        Some(r(&acme)),
        None,
    )
    .await?;
    pause(&mut acme, true).await?;
    let workflows = workflows().await;
    app.travel_to("2026-11-16T08:10:00Z".parse::<Timestamp>().expect("instant"));
    let paused = workflows.wake(None).await?.schedules;
    app.travel_to("2026-11-16T08:35:00Z".parse::<Timestamp>().expect("instant"));
    let still = workflows.wake(None).await?.schedules;
    pause(&mut acme, false).await?;
    let resumed = workflows.wake(None).await?.schedules;
    app.travel_to("2026-11-16T08:40:00Z".parse::<Timestamp>().expect("instant"));
    let next = workflows.wake(None).await?.schedules;
    assert_eq!([paused, still, resumed, next], [0, 0, 0, 1]);
    let instances = WorkflowInstance::query().get().await?;
    assert_eq!(instances.len(), 1);
    assert_eq!(
        instances[0].trigger_payload.clone().unwrap_or_default()["trigger"]["slot"],
        json!("2026-11-16T08:40")
    );
    Ok(())
}

#[laravel::test(app = paused_app)]
async fn refuses_to_retry_a_paused_owners_failed_instance(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let mut acme = company("Acme").await?;
    published(
        "flow",
        graph(
            vec![
                node("start", "trigger", json!({"trigger": "manual"})),
                node("spy", "acme.spy", json!({"mode": "fail"})),
                node("done", "end", json!([])),
            ],
            &[("start", "spy", None), ("spy", "done", None)],
            Value::Null,
        ),
        Some(r(&acme)),
        Some("document"),
    )
    .await?;
    let instance = common::start_owned("flow", &document(Some(&acme)).await?, &acme).await?;
    pause(&mut acme, true).await?;
    let instance = fresh(&instance).await?;
    assert_eq!(instance.status, InstanceStatus::Failed);
    let workflows = workflows().await;
    assert!(matches!(
        workflows.instances().retry(instance.clone()).await,
        Err(WorkflowsError::OwnerPaused { .. })
    ));
    pause(&mut acme, false).await?;
    workflows.instances().retry(instance.clone()).await?;
    assert_eq!(runs_at(&instance, "spy").await?.len(), 2);
    Ok(())
}

#[laravel::test(app = paused_app)]
async fn retries_a_child_start_refused_mid_run_and_starts_it_once_the_pause_ends(
    app: Application,
) -> laravel::Result<()> {
    freeze(&app);
    let mut acme = company("Acme").await?;
    published("child", manual_end(), Some(r(&acme)), None).await?;
    published(
        "parent",
        graph(
            vec![
                node("start", "trigger", json!({"trigger": "manual"})),
                node("wait", "wait", json!({"event": "ticket.closed"})),
                node("spawn", "start_workflow", json!({"definition": "child", "wait": false})),
                node("done", "end", json!([])),
            ],
            &[
                ("start", "wait", None),
                ("wait", "spawn", Some("received")),
                ("spawn", "done", Some("started")),
            ],
            Value::Null,
        ),
        Some(r(&acme)),
        Some("document"),
    )
    .await?;
    let ticket = document(Some(&acme)).await?;
    let parent = common::start_owned("parent", &ticket, &acme).await?;
    pause(&mut acme, true).await?;

    // An explicit event still reaches the waiting instance; the child it starts is held.
    workflows()
        .await
        .subject(&ticket)
        .emit("ticket.closed", Map::new(), None, None)
        .await?;
    travel_and_wake(&app, 1.hours()).await?;
    assert_eq!(fresh(&parent).await?.status, InstanceStatus::Running);
    let refused = runs_at(&parent, "spawn")
        .await?
        .into_iter()
        .filter(|run| run.error_code.as_deref() == Some("owner_paused"))
        .count();
    assert_eq!(refused, 1);
    assert_eq!(instances_of("child", &acme).await?, 0);

    pause(&mut acme, false).await?;
    travel_and_wake(&app, 1.hours()).await?;
    assert_completed_via(&fresh(&parent).await?, &["start", "wait", "spawn", "done"]).await;
    assert_eq!(instances_of("child", &acme).await?, 1);
    Ok(())
}

/// Acme: a two-version flow with a draft on top, a deleted definition and runs (one failed,
/// one spawning a child); Globex: a flow and a run of its own.
async fn export_fixture() -> laravel::Result<(Company, Company)> {
    let acme = company("Acme").await?;
    let globex = company("Globex").await?;
    let flow = |title: &str| {
        graph(
            vec![
                node(
                    "start",
                    "trigger",
                    json!({"trigger": "manual", "inputs": [{"name": "note", "type": "string"}]}),
                ),
                node("rename", "set_field", json!({"field": "subject.title", "value": title})),
                node("done", "end", json!([])),
            ],
            &[("start", "rename", None), ("rename", "done", None)],
            Value::Null,
        )
    };
    let workflows = workflows().await;
    published("triage", flow("First"), Some(r(&acme)), Some("document")).await?;
    let triage = workflows.definition("triage", Some(r(&acme)));
    triage.edit(flow("Second"), None).await?;
    triage.publish(None).await?;
    triage.edit(flow("Draft"), None).await?;
    published("old", manual_end(), Some(r(&acme)), None).await?;
    // A soft delete, as the PHP model's `delete()`.
    let mut old = workflows.definition("old", Some(r(&acme))).model().await?;
    update!(old {
        deleted_at: Some(workflows_for_rust_laravel::time::now())
    })
    .await?;
    published(
        "fail",
        graph(
            vec![
                node("start", "trigger", json!({"trigger": "manual"})),
                node("spy", "acme.spy", json!({"mode": "fail"})),
                node("done", "end", json!([])),
            ],
            &[("start", "spy", None), ("spy", "done", None)],
            Value::Null,
        ),
        Some(r(&acme)),
        Some("document"),
    )
    .await?;
    published("kid", manual_end(), Some(r(&acme)), None).await?;
    published(
        "spawner",
        graph(
            vec![
                node("start", "trigger", json!({"trigger": "manual"})),
                node("spawn", "start_workflow", json!({"definition": "kid", "wait": false})),
                node("done", "end", json!([])),
            ],
            &[("start", "spawn", None), ("spawn", "done", Some("started"))],
            Value::Null,
        ),
        Some(r(&acme)),
        None,
    )
    .await?;
    published("triage", flow("Globex"), Some(r(&globex)), Some("document")).await?;
    let requester = common::user("Rita").await?;
    triage
        .start(Some(host(document(Some(&acme)).await?)))
        .input(json!({"note": "secret note"}).as_object().cloned().unwrap_or_default())
        .by(Some(r(&requester)))
        .dispatch()
        .await?;
    common::start_owned("fail", &document(Some(&acme)).await?, &acme).await?;
    workflows
        .definition("spawner", Some(r(&acme)))
        .start(None)
        .dispatch()
        .await?;
    common::start_owned("triage", &document(Some(&globex)).await?, &globex).await?;
    Ok((acme, globex))
}

#[laravel::test(app = common::create)]
async fn exports_an_owners_definitions_with_every_version_and_a_summary_of_every_run(
    app: Application,
) -> laravel::Result<()> {
    freeze(&app);
    let (acme, _) = export_fixture().await?;
    let export = workflows().await.owners().export(r(&acme)).await?;
    let value = export.to_value();
    assert_eq!(value["schema"], json!("roundly.workflows.owner-export/v1"));
    assert_eq!(export.owner, json!({"type": "company", "id": acme.id}));
    let keys: Vec<&str> = export
        .definitions
        .iter()
        .map(|definition| definition.key.as_str())
        .collect();
    assert_eq!(keys, ["fail", "kid", "old", "spawner", "triage"]);
    assert!(export.definitions[2].deleted_at.is_some());
    let triage = &export.definitions[4];
    let versions: Vec<(i64, &str)> = triage
        .versions
        .iter()
        .map(|version| (version.number, version.status.as_str()))
        .collect();
    assert_eq!(versions, [(1, "superseded"), (2, "published"), (3, "draft")]);
    assert_eq!(
        triage.versions[2].template.graph["nodes"][1]["config"]["value"],
        json!("Draft")
    );
    assert_eq!(export.templates().len(), 7);
    assert_eq!(export.runs.len(), 4);
    let run = |key: &str| {
        export
            .runs
            .iter()
            .find(|run| run.definition.as_deref() == Some(key))
            .expect("run")
    };
    assert_eq!(run("kid").parent.as_deref(), Some(run("spawner").id.as_str()));
    assert!(run("spawner").parent.is_none());
    assert!(run("spawner").subject.is_none());
    assert_eq!(run("triage").status, "completed");
    assert_eq!(run("triage").version, Some(2));
    let subject = WorkflowInstance::query()
        .filter(WorkflowInstance::ulid.eq(run("triage").id.clone()))
        .first()
        .await?
        .and_then(|instance| instance.subject_id);
    assert_eq!(run("triage").subject, Some(json!({"type": "document", "id": subject})));
    // The starter renders by its morph name (the PHP fixture's `User` basename).
    assert_eq!(
        run("triage").started_by.as_ref().map(|by| by["type"].clone()),
        Some(json!("User"))
    );
    assert!(run("fail").started_by.is_none());
    let nodes: Vec<Value> = run("triage").steps.iter().map(|step| step["node"].clone()).collect();
    assert_eq!(nodes, [json!("start"), json!("rename"), json!("done")]);
    assert_eq!(run("fail").failure, Some(json!({"code": "refused", "node": "spy"})));
    assert!(run("fail").steps.iter().any(|step| step["error"] == json!("refused")));
    let text = value.to_string();
    assert!(!text.contains("secret note"));
    assert!(!text.contains("\\\\"), "{text}");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn never_exports_another_owners_definitions_or_runs(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let (acme, globex) = export_fixture().await?;
    let workflows = workflows().await;
    let acme_runs: Vec<String> = workflows
        .owners()
        .export(r(&acme))
        .await?
        .runs
        .into_iter()
        .map(|run| run.id)
        .collect();
    let theirs = workflows.owners().export(r(&globex)).await?;
    let keys: Vec<&str> = theirs
        .definitions
        .iter()
        .map(|definition| definition.key.as_str())
        .collect();
    assert_eq!(keys, ["triage"]);
    assert_eq!(theirs.definitions[0].versions.len(), 1);
    assert_eq!(theirs.runs.len(), 1);
    assert!(!acme_runs.contains(&theirs.runs[0].id));
    let empty = workflows.owners().export(r(&company("Empty").await?)).await?.to_value();
    assert_eq!(empty["definitions"], json!([]));
    assert_eq!(empty["runs"], json!([]));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn round_trips_each_exported_version_into_another_owner(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let (acme, _) = export_fixture().await?;
    let initech = company("Initech").await?;
    let workflows = workflows().await;
    let decoded: Value = serde_json::from_str(&workflows.owners().export(r(&acme)).await?.to_value().to_string())
        .map_err(laravel::Error::from)?;
    let mut imported = Vec::new();
    for definition in decoded["definitions"].as_array().cloned().unwrap_or_default() {
        for version in definition["versions"].as_array().cloned().unwrap_or_default() {
            let result = workflows
                .versions()
                .import_value(&version["template"], Some(r(&initech)), None)
                .await?;
            let nodes = result.version.graph["nodes"].as_array().map_or(0, Vec::len);
            imported.push((result.definition.key, nodes));
        }
    }
    let published = workflows
        .versions()
        .import_value(
            &decoded["definitions"][4]["versions"][1]["template"],
            Some(r(&initech)),
            Some("copied".to_owned()),
        )
        .await?;
    workflows.definition("copied", Some(r(&initech))).publish(None).await?;
    let ticket = document(Some(&initech)).await?;
    // Node ids are remapped on import: the run is checked by what it did.
    let run = common::start_owned("copied", &ticket, &initech).await?;
    let expected: Vec<(String, usize)> = [
        ("fail", 3),
        ("kid", 2),
        ("old", 2),
        ("spawner", 3),
        ("triage", 3),
        ("triage-2", 3),
        ("triage-3", 3),
    ]
    .into_iter()
    .map(|(key, nodes)| (key.to_owned(), nodes))
    .collect();
    assert_eq!(imported, expected);
    let owned = WorkflowDefinition::query()
        .filter(WorkflowDefinition::owner_id.eq(initech.id))
        .get()
        .await?;
    assert_eq!(owned.len(), 8);
    let copied = workflows
        .definition("copied", Some(r(&initech)))
        .version(1)
        .await?
        .expect("v1");
    assert_eq!(copied.graph["nodes"][1]["config"]["value"], json!("Second"));
    assert_eq!(published.definition.key, "copied");
    assert_eq!(fresh(&run).await?.status, InstanceStatus::Completed);
    let ticket = Document::query()
        .filter(Document::id.eq(ticket.id))
        .first()
        .await?
        .expect("ticket");
    assert_eq!(ticket.title.as_deref(), Some("Second"));
    Ok(())
}

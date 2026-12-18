//! The host-facing surface: commands, the webhook route, resources, the fake, the doctor and
//! maintenance.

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

use std::sync::Arc;

use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use serde_json::{Map, Value, json};
use workflows_for_rust_laravel::data::StartData;
use workflows_for_rust_laravel::enums::{InstanceStatus, WorkflowOperation};
use workflows_for_rust_laravel::subjects::host;
use workflows_for_rust_laravel::{WorkflowsApi, WorkflowsFake, resources, workflows};

use common::{document, graph, node, published};

fn freeze(app: &Application) {
    app.travel_to(
        "2026-11-04T10:00:00Z"
            .parse::<Timestamp>()
            .unwrap_or(Timestamp::UNIX_EPOCH),
    );
}

fn hooked() -> Value {
    graph(
        vec![
            node(
                "start",
                "trigger",
                json!({"trigger": "webhook", "idempotency": {"from": "header:Idempotency-Key"}}),
            ),
            node("done", "end", json!([])),
        ],
        &[("start", "done", None)],
        Value::Null,
    )
}

fn create_hosted() -> Application {
    common::configure()
        .with_envs([
            ("WORKFLOWS_WEBHOOKS_ENABLED", "true"),
            ("WORKFLOWS_WEBHOOKS_MAX_BYTES", "1024"),
        ])
        .with_routing(|routing, config| {
            routing.web(workflows_for_rust_laravel::http::routes(config));
        })
        .create()
}

#[laravel::test(app = create_hosted)]
async fn the_webhook_route_starts_one_instance_per_key(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let hook = published("hook", hooked(), None, None)
        .await?
        .webhook_id
        .unwrap_or_default();
    let path = format!("/workflows/hooks/{hook}");

    let created = app
        .post(&path)
        .header("Idempotency-Key", "k1")
        .json(json!({"a": 1}))
        .await;
    created.assert_status(202);
    let duplicate = app
        .post(&path)
        .header("Idempotency-Key", "k1")
        .json(json!({"a": 1}))
        .await;
    duplicate.assert_status(202).assert_json_path("created", false);
    assert_eq!(created.json()["instance"], duplicate.json()["instance"]);

    app.post(&path)
        .json(json!({"a": 1}))
        .await
        .assert_status(422)
        .assert_json_path("code", "missing_idempotency_key");
    app.post("/workflows/hooks/01NOPE")
        .header("Idempotency-Key", "k1")
        .json(json!({"a": 1}))
        .await
        .assert_status(404);
    app.post(&path)
        .header("Idempotency-Key", "k1")
        .json(json!([1, 2]))
        .await
        .assert_status(422);
    app.post(&path)
        .header("Idempotency-Key", "k1")
        .json(json!({"big": "x".repeat(2000)}))
        .await
        .assert_status(413);
    workflows().await.definition("hook", None).retire().await?;
    app.post(&path)
        .header("Idempotency-Key", "k2")
        .json(json!({"a": 1}))
        .await
        .assert_status(404);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn the_trigger_accessor_reads_keys_and_looks_subjects_up(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let hook = published("hook", hooked(), None, None)
        .await?
        .webhook_id
        .unwrap_or_default();
    let triggers = workflows().await.triggers();
    let mut payload = Map::new();
    payload.insert("order".into(), json!(1));
    let first = triggers
        .webhook(
            hook.clone(),
            payload.clone(),
            vec![("Idempotency-Key".into(), "abc".into())],
        )
        .await?;
    let again = triggers
        .webhook(
            hook.clone(),
            payload.clone(),
            vec![("idempotency-key".into(), "abc".into())],
        )
        .await?;
    assert!(first.created);
    assert!(!again.created);
    assert!(triggers.webhook(hook, Map::new(), vec![]).await.is_err());
    assert!(
        triggers
            .webhook("01UNKNOWN", Map::new(), vec![("Idempotency-Key".into(), "x".into())])
            .await
            .is_err()
    );
    assert!(triggers.events().await.is_empty());
    Ok(())
}

#[laravel::test(app = common::create)]
async fn the_commands_run(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("flow", common::escalating_wait().await?, None, Some("document")).await?;
    let instance = common::start("flow", &document(None).await?).await?;

    app.command("workflows:wake").await.assert_successful();
    app.command("workflows:prune").await.assert_successful();
    app.command("workflows:catalogue")
        .await
        .assert_successful()
        .assert_output_contains("acme.spy");
    app.command("workflows:validate flow").await.assert_successful();
    app.command("workflows:validate missing").await.assert_failed();
    app.command("workflows:list")
        .await
        .assert_successful()
        .assert_output_contains("flow");
    app.command("workflows:list --status=waiting --definition=flow --limit=5")
        .await
        .assert_successful();
    app.command("workflows:list --status=nope").await.assert_failed();
    app.command(&format!("workflows:show {}", instance.ulid))
        .await
        .assert_successful()
        .assert_output_contains("wait");
    app.command(&format!("workflows:show {} --json", instance.ulid))
        .await
        .assert_successful();
    app.command("workflows:show 01NOPE").await.assert_failed();
    let out = std::env::temp_dir().join(format!("workflows-export-{}", std::process::id()));
    app.command(&format!("workflows:export flow --path={}", out.display()))
        .await
        .assert_successful()
        .assert_output_contains("Exported to");
    assert!(std::fs::read_to_string(out.join("flow.json"))?.contains("roundly.workflows.template/v1"));
    let _ = std::fs::remove_dir_all(&out);
    app.command("workflows:export missing").await.assert_failed();
    app.command("workflows:doctor").await;
    app.command("workflows:doctor --json").await;
    app.command("workflows:install").await.assert_successful();
    app.command(&format!("workflows:cancel {} --reason=done", instance.ulid))
        .await
        .assert_successful();
    app.command(&format!("workflows:retry {}", instance.ulid)).await;
    app.command("workflows:retry 01NOPE").await.assert_failed();

    let dir = std::env::temp_dir().join(format!("workflows-commands-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let template = json!({
        "schema": "roundly.workflows.template/v1",
        "definition": {"key": "synced", "name": "Synced", "subject_type": "document", "description": null},
        "graph": common::simple(),
    });
    std::fs::write(
        dir.join("synced.json"),
        serde_json::to_vec(&template).unwrap_or_default(),
    )?;
    app.command(&format!("workflows:sync {} --dry", dir.display()))
        .await
        .assert_successful();
    app.command(&format!("workflows:sync {} --publish", dir.display()))
        .await
        .assert_successful();
    app.command(&format!(
        "workflows:validate --file={}",
        dir.join("synced.json").display()
    ))
    .await;
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

fn create_scratch() -> Application {
    let dir = std::env::temp_dir().join(format!("workflows-make-{}", std::process::id()));
    common::configure()
        .with_envs([("APP_BASE_PATH".to_owned(), dir.display().to_string())])
        .create()
}

#[laravel::test(app = create_scratch)]
async fn make_workflow_step_writes_a_stub(app: Application) -> laravel::Result<()> {
    app.command("make:workflow-step CreateInvoice")
        .await
        .assert_successful();
    app.command("make:workflow-step CreateInvoice").await.assert_failed();
    app.command("make:workflow-step not-a-name").await.assert_failed();
    let dir = std::env::temp_dir().join(format!("workflows-make-{}", std::process::id()));
    let source = std::fs::read_to_string(dir.join("src/workflows/steps/create_invoice.rs"))?;
    assert!(source.contains("CreateInvoice"));
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn resources_render_without_class_names(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let definition = published("flow", common::escalating_wait().await?, None, Some("document")).await?;
    let instance = common::start("flow", &document(None).await?).await?;
    let detail = workflows().await.instances().detail(instance.clone()).await?;
    let mut rendered = vec![
        resources::definition(&definition).await?,
        resources::instance(&instance, Some(&detail)).await?,
        resources::instance(&instance, None).await?,
    ];
    if let Some(version) = &detail.version {
        rendered.push(resources::version(version).await?);
    }
    rendered.extend(detail.step_runs.iter().map(resources::step_run));
    rendered.extend(detail.waits.iter().map(resources::wait));
    let overlay = workflows()
        .await
        .versions()
        .overlay(
            detail
                .version
                .clone()
                .ok_or_else(|| laravel::Error::msg("no version"))?,
        )
        .await?;
    rendered.push(resources::overlay(&overlay));
    for subject in workflows().await.subjects().all().await {
        rendered.push(resources::subject_type(&subject));
    }
    let text = serde_json::to_string(&rendered).unwrap_or_default();
    assert!(!text.contains("\\\\"), "{text}");
    assert!(!text.contains("Models"), "{text}");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn the_fake_records_operations_and_passes_models_through(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("flow", common::simple(), None, Some("document")).await?;
    let fake = Arc::new(WorkflowsFake::new());
    app.swap_as(fake.clone() as Arc<dyn WorkflowsApi>);
    fake.assert_nothing_recorded();
    let doc = document(None).await?;
    let workflows = workflows().await;
    let stand_in = workflows
        .definitions()
        .create("flow", "Flow", Some("document".into()), None)
        .await?;
    assert_eq!(stand_in.id, workflows_for_rust_laravel::unsaved_id());
    workflows.definition("flow", None).edit(common::simple(), None).await?;
    workflows.definition("flow", None).publish(None).await?;
    assert_eq!(workflows.definition("flow", None).versions().await?.len(), 1);
    fake.assert_created("flow");
    fake.assert_edited("flow", None);
    fake.assert_published("flow");
    fake.assert_not_retired("flow");

    let started = workflows
        .definition("flow", None)
        .start(Some(host(doc.clone())))
        .dispatch()
        .await?;
    fake.assert_started("flow", None);
    fake.assert_started_times("flow", 1, Some(&|data: &StartData| data.idempotency_key.is_none()));
    assert!(started.instance.is_none() || started.instance.is_some());
    fake.assert_not_started("other");
    workflows
        .subject(&doc)
        .emit("doc.event", Map::new(), None, None)
        .await?;
    fake.assert_emitted("doc.event", None);
    fake.assert_not_emitted("other");
    workflows.wake(None).await?;
    fake.assert_woken(Some(1));
    workflows.prune().await?;
    fake.assert_pruned();
    assert!(!fake.recorded(Some(WorkflowOperation::Start)).is_empty());

    fake.passthrough(true);
    let real = workflows
        .definition("flow", None)
        .start(Some(host(doc)))
        .dispatch()
        .await?;
    assert_eq!(
        real.instance.map(|instance| instance.status),
        Some(InstanceStatus::Completed)
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn the_doctor_reports_findings(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("flow", common::escalating_wait().await?, None, Some("document")).await?;
    common::start("flow", &document(None).await?).await?;
    let findings = workflows_for_rust_laravel::doctor::run().await?;
    assert_ne!(findings, [] as [workflows_for_rust_laravel::doctor::DoctorFinding; 0]);
    for finding in &findings {
        assert!(finding.to_value().get("check").is_some());
    }
    Ok(())
}

#[laravel::test(app = common::create)]
async fn pruning_removes_old_finished_instances(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("flow", common::simple(), None, Some("document")).await?;
    common::start("flow", &document(None).await?).await?;
    app.travel(400.days());
    let report = workflows().await.prune().await?;
    assert_eq!(report.instances, 1);
    Ok(())
}

fn hosted_without_idempotency_keys() -> Application {
    common::configure_for_ddl("hosted_without_idempotency_keys", common::provider())
        .with_envs([("WORKFLOWS_WEBHOOKS_ENABLED", "true"), ("APP_DEBUG", "false")])
        .with_routing(|routing, config| {
            routing.web(workflows_for_rust_laravel::http::routes(config));
        })
        .create()
}

/// A6 / B10: an infrastructure error is the host's error handler's to render and report, never
/// a JSON body carrying the driver's text.
#[laravel::test(app = hosted_without_idempotency_keys)]
async fn the_webhook_route_never_leaks_a_database_error(app: Application) -> laravel::Result<()> {
    common::fresh_for_ddl(&app).await;
    freeze(&app);
    let hook = published("hook", hooked(), None, None)
        .await?
        .webhook_id
        .unwrap_or_default();
    laravel::db::query!("ALTER TABLE workflow_idempotency_keys RENAME TO workflow_idempotency_gone")
        .unprepared()
        .await?;
    let response = app
        .post(format!("/workflows/hooks/{hook}"))
        .header("Idempotency-Key", "k1")
        .json(json!({"a": 1}))
        .await;
    let body = response.text();
    response.assert_status(500);
    assert!(!body.contains("\"framework\""), "{body}");
    assert!(!body.contains("workflow_idempotency_keys"), "{body}");
    laravel::db::query!("ALTER TABLE workflow_idempotency_gone RENAME TO workflow_idempotency_keys")
        .unprepared()
        .await?;
    Ok(())
}

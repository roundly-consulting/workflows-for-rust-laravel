//! The console commands and the doctor, as the PHP twin's `Feature/CommandsTest`.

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

use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use serde_json::{Value, json};
use workflows_for_rust_laravel::doctor;
use workflows_for_rust_laravel::enums::{InstanceStatus, StepRunStatus, WaitKind, WaitStatus};
use workflows_for_rust_laravel::models::{StepRun, WorkflowInstance, WorkflowWait};
use workflows_for_rust_laravel::workflows;

use common::{company, document, graph, node, published, r};

fn freeze(app: &Application) {
    app.travel_to("2026-11-04T10:00:00Z".parse::<Timestamp>().expect("instant"));
}

fn waiting_flow() -> Value {
    graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node("wait", "wait", json!({"event": "go.on"})),
            node("done", "end", json!([])),
        ],
        &[("start", "wait", None), ("wait", "done", Some("received"))],
        Value::Null,
    )
}

fn failing_flow() -> Value {
    graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node("spy", "acme.spy", json!({"mode": "fail"})),
            node("done", "end", json!([])),
        ],
        &[("start", "spy", None), ("spy", "done", None)],
        Value::Null,
    )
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

async fn checks() -> laravel::Result<Vec<String>> {
    Ok(doctor::run()
        .await?
        .into_iter()
        .map(|finding| format!("{} {}", finding.level.as_str(), finding.check))
        .collect())
}

#[laravel::test(app = common::create)]
async fn wakes_prunes_and_lists_the_catalogue(app: Application) -> laravel::Result<()> {
    freeze(&app);
    app.command("workflows:wake")
        .await
        .assert_successful()
        .assert_output_contains("requeued");
    app.command("workflows:prune")
        .await
        .assert_successful()
        .assert_output_contains("Pruned 0 instance(s), 0 idempotency key(s), 0 dry run(s).");
    app.command("workflows:catalogue")
        .await
        .assert_successful()
        .assert_output_contains("set_field")
        .assert_output_contains("acme.create_task");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn cancels_an_instance_or_explains_why_it_cannot(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("flow", waiting_flow(), None, None).await?;
    let instance = start("flow").await?;
    app.command("workflows:cancel nope")
        .await
        .assert_failed()
        .assert_error_output_contains("Instance not found.");
    app.command(&format!("workflows:cancel {} --reason=ops", instance.ulid))
        .await
        .assert_successful()
        .assert_output_contains("Cancelled.");
    let cancelled = workflows()
        .await
        .instances()
        .find(&instance.ulid)
        .await?
        .expect("instance");
    assert_eq!(cancelled.status, InstanceStatus::Cancelled);
    app.command(&format!("workflows:cancel {}", instance.ulid))
        .await
        .assert_failed();
    Ok(())
}

#[laravel::test(app = common::create)]
async fn retries_a_failed_instance_or_explains_why_it_cannot(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("flow", failing_flow(), None, None).await?;
    let failed = start("flow").await?;
    published("ok", common::simple(), None, None).await?;
    let completed = start("ok").await?;
    app.command("workflows:retry nope")
        .await
        .assert_failed()
        .assert_error_output_contains("Instance not found.");
    app.command(&format!("workflows:retry {}", failed.ulid))
        .await
        .assert_successful()
        .assert_output_contains("Retried.");
    app.command(&format!("workflows:retry {}", completed.ulid))
        .await
        .assert_failed();
    Ok(())
}

#[laravel::test(app = common::create)]
async fn validates_a_definition_its_draft_and_an_owner_scoped_one(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("flow", waiting_flow(), None, None).await?;
    let acme = company("Acme").await?;
    published("scoped", waiting_flow(), Some(r(&acme)), None).await?;
    app.command("workflows:validate flow")
        .await
        .assert_successful()
        .assert_output_contains("Valid.");
    app.command(&format!(
        "workflows:validate scoped --owner-type=company --owner-id={}",
        acme.id
    ))
    .await
    .assert_successful()
    .assert_output_contains("Valid.");
    app.command("workflows:validate scoped --owner-type=company --owner-id=999")
        .await
        .assert_failed()
        .assert_error_output_contains("Owner not found.");
    app.command("workflows:validate missing").await.assert_failed();
    workflows()
        .await
        .definition("flow", None)
        .edit(
            graph(
                vec![
                    node("start", "trigger", json!({"trigger": "manual"})),
                    node("done", "end", json!([])),
                    node("lost", "end", json!([])),
                ],
                &[("start", "done", None)],
                Value::Null,
            ),
            None,
        )
        .await?;
    app.command("workflows:validate flow --draft")
        .await
        .assert_failed()
        .assert_output_contains("unreachable");
    app.command("workflows:validate flow")
        .await
        .assert_successful()
        .assert_output_contains("Valid.");
    let workflows = workflows().await;
    workflows.definitions().create("fresh", "Fresh", None, None).await?;
    workflows.definition("fresh", None).edit(waiting_flow(), None).await?;
    app.command("workflows:validate fresh")
        .await
        .assert_successful()
        .assert_output_contains("Valid.");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn diagnoses_the_installation(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let found = checks().await?;
    for expected in ["warn queue", "warn wake", "ok key types", "ok step types"] {
        assert!(found.iter().any(|check| check == expected), "{expected} in {found:?}");
    }
    app.command("workflows:doctor")
        .await
        .assert_successful()
        .assert_output_contains("WARN");
    app.command("workflows:doctor --strict").await.assert_failed();
    app.command("workflows:doctor --json")
        .await
        .assert_successful()
        .assert_output_contains("\"check\"");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn warns_about_condition_waits_stuck_instances_a_wake_backlog_and_counts_failures(
    app: Application,
) -> laravel::Result<()> {
    freeze(&app);
    let wait = |field: &str| {
        graph(
            vec![
                node("start", "trigger", json!({"trigger": "manual"})),
                node(
                    "wait",
                    "wait",
                    json!({"condition": {"field": format!("subject.{field}"), "op": "empty"}, "poll": "PT1H"}),
                ),
                node("done", "end", json!([])),
            ],
            &[("start", "wait", None), ("wait", "done", Some("met"))],
            Value::Null,
        )
    };
    published("doc", wait("title"), None, Some("document")).await?;
    let before = checks().await?;
    assert!(!before.contains(&"warn stuck".to_owned()));
    assert!(!before.contains(&"warn wake backlog".to_owned()));

    published("flow", common::simple(), None, None).await?;
    let mut stuck = start("flow").await?;
    let an_hour_ago = workflows_for_rust_laravel::time::now() - 24.hours();
    laravel::model::update!(stuck {
        status: InstanceStatus::Running,
        updated_at: Some(an_hour_ago)
    })
    .await?;
    let runs = StepRun::query().filter(StepRun::instance_id.eq(stuck.id)).get().await?;
    for mut run in runs {
        laravel::model::update!(run {
            status: StepRunStatus::Completed
        })
        .await?;
    }
    let first = StepRun::query()
        .filter(StepRun::instance_id.eq(stuck.id))
        .first()
        .await?
        .expect("run");
    let mut failed = start("flow").await?;
    let failed_run = StepRun::query()
        .filter(StepRun::instance_id.eq(failed.id))
        .first()
        .await?
        .expect("run");
    let _ = first;
    create!(WorkflowWait {
        instance_id: failed.id,
        step_run_id: failed_run.id,
        kind: WaitKind::Timer,
        due_at: Some(workflows_for_rust_laravel::time::now() - 10.minutes()),
        status: WaitStatus::Pending
    })
    .await?;
    laravel::model::update!(failed {
        status: InstanceStatus::Failed,
        ended_at: Some(workflows_for_rust_laravel::time::now() - 1.hour())
    })
    .await?;
    let after = checks().await?;
    assert!(after.contains(&"warn stuck".to_owned()), "{after:?}");
    assert!(after.contains(&"warn wake backlog".to_owned()), "{after:?}");
    let failures = doctor::run()
        .await?
        .into_iter()
        .find(|finding| finding.check == "failures")
        .expect("failures");
    assert_eq!(failures.message, "1 instance(s) failed in the last 24 hours.");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn lists_failed_instances_of_a_definition(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("flow", failing_flow(), None, None).await?;
    published("other", common::simple(), None, None).await?;
    let failed = start("flow").await?;
    let completed = start("other").await?;
    let acme = company("Acme").await?;
    app.command("workflows:list --status=failed --definition=flow")
        .await
        .assert_successful()
        .assert_output_contains(&failed.ulid)
        .assert_output_contains("refused")
        .assert_output_missing(&completed.ulid);
    app.command("workflows:list --limit=1")
        .await
        .assert_successful()
        .assert_output_contains(&completed.ulid)
        .assert_output_missing(&failed.ulid);
    app.command(&format!("workflows:list --owner-type=company --owner-id={}", acme.id))
        .await
        .assert_successful()
        .assert_output_contains("No instances.");
    // Rust loads only registered types: an unregistered owner type is taken as given, so the
    // check runs on a registered type with no such row.
    app.command("workflows:list --owner-type=company --owner-id=999")
        .await
        .assert_failed()
        .assert_error_output_contains("Owner not found.");
    app.command("workflows:list --status=lost")
        .await
        .assert_failed()
        .assert_error_output_contains("Unknown status");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn shows_an_instance_with_its_step_log_waits_and_escalation(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let acme = company("Acme").await?;
    let doc = document(Some(&acme)).await?;
    published("flow", common::escalating_wait().await?, None, Some("document")).await?;
    let instance = common::start("flow", &doc).await?;
    app.command(&format!("workflows:show {}", instance.ulid))
        .await
        .assert_successful()
        .assert_output_contains("waiting")
        .assert_output_contains("Path: start → wait")
        .assert_output_contains("doc.signed")
        .assert_output_contains("timeout")
        .assert_output_contains("Next escalation: level 1");
    app.command("workflows:show 01JC9ZZZZZZZZZZZZZZZZZZZZZ")
        .await
        .assert_failed()
        .assert_error_output_contains("Instance not found.");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn exports_a_version_to_a_file_and_syncs_it_into_another_owner(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let dir = std::env::temp_dir().join(format!("workflows-export-owned-{}", std::process::id()));
    let acme = company("Acme").await?;
    published("flow", common::simple(), Some(r(&acme)), None).await?;
    app.command(&format!(
        "workflows:export flow --path={} --owner-type=company --owner-id={}",
        dir.display(),
        acme.id
    ))
    .await
    .assert_successful()
    .assert_output_contains("Exported to");
    let file: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("flow.json"))?)?;
    assert_eq!(file["schema"], json!("roundly.workflows.template/v1"));
    assert_eq!(file["definition"]["key"], json!("flow"));
    app.command(&format!(
        "workflows:export flow --number=9 --path={} --owner-type=company --owner-id={}",
        dir.display(),
        acme.id
    ))
    .await
    .assert_failed()
    .assert_error_output_contains("The workflow \"flow\" has no version 9.");
    app.command("workflows:export flow --owner-type=company --owner-id=999")
        .await
        .assert_failed()
        .assert_error_output_contains("Owner not found.");
    let globex = company("Globex").await?;
    app.command(&format!(
        "workflows:sync {} --owner-type=company --owner-id={} --publish",
        dir.display(),
        globex.id
    ))
    .await
    .assert_successful();
    app.command(&format!(
        "workflows:sync {} --owner-type=company --owner-id={} --publish --dry",
        dir.display(),
        globex.id
    ))
    .await
    .assert_successful()
    .assert_output_contains("Dry run");
    let current = workflows()
        .await
        .definition("flow", Some(r(&globex)))
        .version(1)
        .await?;
    assert!(current.is_some());
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn validates_a_file_without_a_definition(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let file = std::env::temp_dir().join(format!("workflows-validate-{}.json", std::process::id()));
    let mut template = json!({
        "schema": "roundly.workflows.template/v1",
        "definition": {"key": "x", "name": "X"},
        "graph": common::simple(),
    });
    std::fs::write(&file, serde_json::to_vec(&template)?)?;
    app.command(&format!("workflows:validate --file={}", file.display()))
        .await
        .assert_successful()
        .assert_output_contains("Valid.");
    template["graph"]["edges"] = json!([]);
    std::fs::write(&file, serde_json::to_vec(&template)?)?;
    app.command(&format!("workflows:validate --file={}", file.display()))
        .await
        .assert_failed();
    std::fs::write(&file, b"not json")?;
    app.command(&format!("workflows:validate --file={}", file.display()))
        .await
        .assert_failed();
    let _ = std::fs::remove_file(&file);
    Ok(())
}

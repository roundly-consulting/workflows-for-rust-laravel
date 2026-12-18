//! Wave 6c dual bug hunt: each test pins one confirmed finding (A = opus, B = fable) and fails
//! on the code before its fix.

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

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use laravel::event::Event;
use laravel::model::update;
use laravel::queue::Job;
use laravel::testing::prelude::*;
use laravel::time::tz::TimeZone;
use laravel::time::{Timestamp, ToSpan};
use serde_json::{Map, Value, json};
use workflows_for_rust_laravel::enums::{InstanceStatus, StepRunStatus, WaitStatus};
use workflows_for_rust_laravel::jobs::{RunStepJob, attempt_timeout};
use workflows_for_rust_laravel::models::{StepRun, WorkflowInstance, WorkflowWait};
use workflows_for_rust_laravel::steps::{StepContext, StepOutcome, StepResult, StepType, WaitSpec};
use workflows_for_rust_laravel::subjects::host;
use workflows_for_rust_laravel::testing::{assert_instance_status, assert_waiting_at, travel_and_wake};
use workflows_for_rust_laravel::time::{Duration, IsoDuration};
use workflows_for_rust_laravel::{StepFailure, async_trait, workflows};

use common::{company, document, graph, node, published, r};

fn freeze(app: &Application) {
    app.travel_to("2026-11-04T10:00:00Z".parse::<Timestamp>().expect("instant"));
}

fn manual(nodes: Vec<Value>, edges: &[(&str, &str, Option<&str>)]) -> Value {
    let mut all = vec![node("start", "trigger", json!({"trigger": "manual"}))];
    all.extend(nodes);
    graph(all, edges, Value::Null)
}

fn waiting_on(event: &str, extra: Value) -> Value {
    let mut config = json!({"event": event});
    if let (Some(config), Value::Object(extra)) = (config.as_object_mut(), extra) {
        config.extend(extra);
    }
    let timed = config.get("timeout").is_some();
    let mut edges = vec![("start", "wait", None), ("wait", "done", Some("received"))];
    if timed {
        edges.push(("wait", "done", Some("timed_out")));
    }
    manual(
        vec![node("wait", "wait", config), node("done", "end", json!([]))],
        &edges,
    )
}

async fn fresh(instance: &WorkflowInstance) -> laravel::Result<WorkflowInstance> {
    Ok(WorkflowInstance::query()
        .filter(WorkflowInstance::id.eq(instance.id))
        .first()
        .await?
        .expect("instance"))
}

async fn run_of(instance: &WorkflowInstance, node: &str) -> laravel::Result<StepRun> {
    Ok(StepRun::query()
        .filter(StepRun::instance_id.eq(instance.id))
        .filter(StepRun::node_id.eq(node.to_owned()))
        .order_by(StepRun::id.desc())
        .first()
        .await?
        .expect("run"))
}

// A1 / B6 / A2 / B12 -------------------------------------------------------------------------

#[test]
fn a_huge_graph_duration_neither_panics_nor_collapses_to_now() {
    let from = "2026-01-01T00:00:00Z".parse::<Timestamp>().expect("instant");
    let zone = TimeZone::UTC;
    let far = from.checked_add((36_000_i64 * 24).hours()).expect("far");
    for raw in [
        json!("P20000Y"),
        json!({"amount": 100_000, "unit": "months"}),
        json!({"amount": 99_999, "unit": "weeks"}),
    ] {
        let duration = Duration::parse(&raw).expect("parses");
        assert!(duration.add_calendar(from, &zone) > far, "{raw}");
    }
    assert!(IsoDuration::parse("P100001D").is_none());
    assert!(Duration::parse(&json!({"amount": 100_001, "unit": "days"})).is_none());
}

#[laravel::test(app = common::create)]
async fn publishing_refuses_an_out_of_range_duration(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let report = workflows()
        .await
        .versions()
        .validate(
            manual(
                vec![
                    node("wait", "delay", json!({"for": "P200000Y"})),
                    node("done", "end", json!([])),
                ],
                &[("start", "wait", None), ("wait", "done", None)],
            ),
            None,
            None,
        )
        .await?;
    assert!(!report.valid());
    Ok(())
}

#[laravel::test(app = common::create)]
async fn an_overflowing_delay_still_waits(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published(
        "flow",
        manual(
            vec![
                node("wait", "delay", json!({"for": {"amount": 100_000, "unit": "months"}})),
                node("done", "end", json!([])),
            ],
            &[("start", "wait", None), ("wait", "done", None)],
        ),
        None,
        Some("document"),
    )
    .await?;
    let instance = common::start("flow", &document(None).await?).await?;
    travel_and_wake(&app, 1.day()).await?;
    assert_waiting_at(&instance, "wait").await;
    Ok(())
}

// A3 / B2 ------------------------------------------------------------------------------------

#[laravel::test(app = common::create)]
async fn once_rolls_its_effect_back_when_the_ledger_insert_fails(app: Application) -> laravel::Result<()> {
    if !common::on_sqlite() {
        return Ok(());
    }
    freeze(&app);
    published(
        "flow",
        manual(
            vec![
                node("task", "acme.create_task", json!({"title": "Once"})),
                node("done", "end", json!([])),
            ],
            &[("start", "task", None), ("task", "done", None)],
        ),
        None,
        Some("document"),
    )
    .await?;
    laravel::db::query!(
        "CREATE TRIGGER ledger_down BEFORE INSERT ON workflow_idempotency_keys BEGIN SELECT RAISE(ABORT, 'ledger down'); END"
    )
    .unprepared()
    .await?;
    let instance = common::start("flow", &document(None).await?).await?;
    assert_eq!(common::steps::Task::query().count().await?, 0);
    laravel::db::query!("DROP TRIGGER ledger_down").unprepared().await?;
    travel_and_wake(&app, 1.hour()).await?;
    assert_instance_status(&instance, InstanceStatus::Completed).await;
    assert_eq!(common::steps::Task::query().count().await?, 1);
    Ok(())
}

// A4 / B3 ------------------------------------------------------------------------------------

#[test]
fn the_queue_never_times_a_step_out_before_its_lease_bound() {
    let timeout = std::time::Duration::from(RunStepJob::options().timeout.expect("timeout"));
    assert!(timeout.as_secs() > 86_400);
}

fn short_lease() -> Application {
    common::create_with(&[("WORKFLOWS_ENGINE_LEASE", "PT1M")])
}

#[laravel::test(app = short_lease)]
#[allow(clippy::unused_async)] // the test harness wants an async test
async fn the_attempt_bound_follows_the_lease(_app: Application) -> laravel::Result<()> {
    assert_eq!(attempt_timeout().as_secs(), 30);
    Ok(())
}

// A5 / B4 ------------------------------------------------------------------------------------

// The raw insert leaves the ids to the database: integer ids only.
#[cfg(not(any(feature = "uuid-ids", feature = "ulid-ids")))]
#[laravel::test(app = common::create)]
async fn wake_survives_a_backlog_larger_than_the_bind_limit(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("flow", waiting_on("go.on", json!({})), None, Some("document")).await?;
    let instance = common::start("flow", &document(None).await?).await?;
    let run = run_of(&instance, "wait").await?;
    let (instance_id, run_id) = (instance.id, run.id);
    // 200 × 200 rows: MySQL stops a recursive CTE at 1,000 levels.
    laravel::db::query!(
        "INSERT INTO workflow_waits (instance_id, step_run_id, kind, status, due_at, created_at, updated_at) \
         WITH RECURSIVE d(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM d WHERE i < 200) \
         SELECT {instance_id}, {run_id}, 'retry', 'pending', '2099-01-01 00:00:00', '2026-11-04 10:00:00', '2026-11-04 10:00:00' \
         FROM d AS a CROSS JOIN d AS b"
    )
    .statement()
    .await?;
    workflows().await.wake(None).await?;
    Ok(())
}

// A11 / B31 ----------------------------------------------------------------------------------

#[laravel::test(app = common::create)]
async fn a_signal_reaches_an_owned_instance_but_never_an_internal_key(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let acme = company("Acme").await?;
    published(
        "flow",
        waiting_on("doc.signed", json!({})),
        Some(r(&acme)),
        Some("document"),
    )
    .await?;
    let doc = document(Some(&acme)).await?;
    let instance = common::start_owned("flow", &doc, &acme).await?;
    assert_waiting_at(&instance, "wait").await;
    let workflows = workflows().await;
    assert_eq!(
        workflows
            .signal("@approvals.request.1", Some(host(doc.clone())), Map::new())
            .await?,
        0
    );
    assert_eq!(workflows.signal("doc.signed", Some(host(doc)), Map::new()).await?, 1);
    assert_instance_status(&instance, InstanceStatus::Completed).await;
    Ok(())
}

// A14 ----------------------------------------------------------------------------------------

fn long_claims() -> Application {
    common::create_with(&[("WORKFLOWS_WAKE_CLAIM_TTL", "P1D")])
}

#[laravel::test(app = long_claims)]
async fn an_event_claimed_before_the_deadline_beats_the_timeout(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published(
        "flow",
        waiting_on("doc.signed", json!({"timeout": "PT1H"})),
        None,
        Some("document"),
    )
    .await?;
    let doc = document(None).await?;
    let instance = common::start("flow", &doc).await?;
    let mut run = run_of(&instance, "wait").await?;
    // The event claims its wait while an attempt holds the step, so its resume is left queued.
    update!(run {
        status: StepRunStatus::Running
    })
    .await?;
    assert_eq!(
        workflows()
            .await
            .signal("doc.signed", Some(host(doc)), Map::new())
            .await?,
        1
    );
    update!(run {
        status: StepRunStatus::Waiting
    })
    .await?;
    travel_and_wake(&app, 2.hours()).await?;
    assert_instance_status(&instance, InstanceStatus::Completed).await;
    assert_eq!(run_of(&instance, "wait").await?.outcome.as_deref(), Some("received"));
    Ok(())
}

// B32 ----------------------------------------------------------------------------------------

#[laravel::test(app = common::create)]
async fn a_claimed_event_survives_a_retryable_failure(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("flow", waiting_on("doc.signed", json!({})), None, Some("document")).await?;
    let doc = document(None).await?;
    let instance = common::start("flow", &doc).await?;
    let mut run = run_of(&instance, "wait").await?;
    // An attempt holds the step (a probe, say) and its worker dies: the lease lapses.
    let lapsed = "2026-11-04T09:59:00Z".parse::<Timestamp>().expect("instant");
    update!(run {
        status: StepRunStatus::Running,
        lease_until: Some(lapsed)
    })
    .await?;
    assert_eq!(
        workflows()
            .await
            .signal("doc.signed", Some(host(doc)), Map::new())
            .await?,
        1
    );
    for _ in 0..4 {
        travel_and_wake(&app, 15.minutes()).await?;
    }
    assert_instance_status(&instance, InstanceStatus::Completed).await;
    Ok(())
}

// A13 ----------------------------------------------------------------------------------------

struct FailingCleanup;

#[async_trait]
impl StepType for FailingCleanup {
    fn key(&self) -> String {
        "acme.failing_cleanup".to_owned()
    }

    fn label(&self) -> String {
        "Failing clean-up".to_owned()
    }

    fn config_schema(&self) -> Value {
        json!({"type": "object", "additionalProperties": false, "properties": {}})
    }

    fn has_side_effects(&self) -> bool {
        false
    }

    async fn handle(&self, _context: &StepContext) -> StepOutcome {
        Ok(StepResult::wait(WaitSpec::event("never", Map::new()), Map::new()))
    }

    async fn cancel(&self, _context: &StepContext) -> laravel::Result<()> {
        laravel::db::query!("SELECT missing FROM no_such_table")
            .statement()
            .await?;
        Ok(())
    }
}

fn with_failing_cleanup() -> Application {
    common::configure_with(common::provider().step(Arc::new(FailingCleanup))).create()
}

#[laravel::test(app = with_failing_cleanup)]
async fn a_failing_clean_up_never_blocks_the_cancel(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published(
        "flow",
        manual(
            vec![
                node("hold", "acme.failing_cleanup", json!({})),
                node("done", "end", json!([])),
            ],
            &[("start", "hold", None), ("hold", "done", None)],
        ),
        None,
        Some("document"),
    )
    .await?;
    let instance = common::start("flow", &document(None).await?).await?;
    let cancelled = workflows()
        .await
        .instances()
        .cancel(fresh(&instance).await?, None)
        .await?;
    assert_eq!(cancelled.status, InstanceStatus::Cancelled);
    Ok(())
}

// A15 ----------------------------------------------------------------------------------------

#[laravel::test(app = common::create)]
async fn publishing_refuses_a_huge_backoff(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let mut task = node("task", "acme.create_task", json!({"title": "T"}));
    task["retry"] = json!({"max_attempts": 3, "backoff": [i64::MAX]});
    let report = workflows()
        .await
        .versions()
        .validate(
            manual(
                vec![task, node("done", "end", json!([]))],
                &[("start", "task", None), ("task", "done", None)],
            ),
            None,
            None,
        )
        .await?;
    assert!(!report.valid());
    Ok(())
}

// A20 / B30 / B23 ----------------------------------------------------------------------------

#[laravel::test(app = common::create)]
async fn a_trashed_instance_is_neither_found_nor_woken(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published(
        "flow",
        manual(
            vec![
                node("wait", "delay", json!({"for": "PT1H"})),
                node("done", "end", json!([])),
            ],
            &[("start", "wait", None), ("wait", "done", None)],
        ),
        None,
        Some("document"),
    )
    .await?;
    let mut instance = common::start("flow", &document(None).await?).await?;
    let ulid = instance.ulid.clone();
    update!(instance {
        deleted_at: Some(Timestamp::now())
    })
    .await?;
    assert!(workflows().await.instances().find(&ulid).await?.is_none());
    travel_and_wake(&app, 2.hours()).await?;
    assert_eq!(fresh(&instance).await?.status, InstanceStatus::Waiting);
    Ok(())
}

// B7 -----------------------------------------------------------------------------------------

#[laravel::test(app = common::create)]
async fn a_for_each_schedule_skips_trashed_subjects(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let kept = document(None).await?;
    let mut trashed = document(None).await?;
    update!(trashed {
        deleted_at: Some(Timestamp::now())
    })
    .await?;
    published(
        "nightly",
        graph(
            vec![
                node(
                    "start",
                    "trigger",
                    json!({"trigger": "schedule", "cron": "0 * * * *", "for_each": {"limit": 10}}),
                ),
                node("done", "end", json!([])),
            ],
            &[("start", "done", None)],
            Value::Null,
        ),
        None,
        Some("document"),
    )
    .await?;
    travel_and_wake(&app, 1.hour()).await?;
    let started = WorkflowInstance::query().get().await?;
    assert_eq!(started.len(), 1);
    assert_eq!(started[0].subject_id, Some(kept.id));
    Ok(())
}

// A10 ----------------------------------------------------------------------------------------

#[laravel::test(app = common::create)]
async fn sync_with_an_owner_type_but_no_id_refuses(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let dir = std::env::temp_dir().join(format!("workflows-bug-hunt-sync-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    let body = json!({
        "schema": "roundly.workflows.template/v1",
        "definition": {"key": "flow", "name": "Flow", "subject_type": null, "description": null},
        "graph": manual(vec![node("done", "end", json!([]))], &[("start", "done", None)]),
    });
    std::fs::write(dir.join("flow.json"), serde_json::to_vec(&body)?)?;
    app.command(&format!(
        "workflows:sync {} --owner-type=company --publish",
        dir.display()
    ))
    .await
    .assert_failed()
    .assert_error_output_contains("Owner not found.");
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(
        workflows_for_rust_laravel::models::WorkflowDefinition::query()
            .count()
            .await?,
        0
    );
    Ok(())
}

// A16 / B18 ----------------------------------------------------------------------------------

static STARTED: AtomicUsize = AtomicUsize::new(0);

fn failing_listener() -> Application {
    common::configure()
        .with_services(|app| {
            app.events().listen(
                async |_: Event<workflows_for_rust_laravel::events::InstanceStarted>| -> laravel::Result<()> {
                    STARTED.fetch_add(1, Ordering::SeqCst);
                    Err(laravel::Error::msg("host listener down"))
                },
            );
        })
        .create()
}

#[laravel::test(app = failing_listener)]
async fn a_failing_after_commit_listener_never_fails_a_committed_start(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published(
        "flow",
        manual(vec![node("done", "end", json!([]))], &[("start", "done", None)]),
        None,
        Some("document"),
    )
    .await?;
    let instance = common::start("flow", &document(None).await?).await?;
    assert!(STARTED.load(Ordering::SeqCst) >= 1);
    assert_instance_status(&instance, InstanceStatus::Completed).await;
    Ok(())
}

// Docs: WorkflowInstance::path ----------------------------------------------------------------------------------------

#[laravel::test(app = common::create)]
async fn instance_path_lists_each_visit_once(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published(
        "flow",
        manual(
            vec![node("spy", "acme.spy", json!({})), node("done", "end", json!([]))],
            &[("start", "spy", None), ("spy", "done", None)],
        ),
        None,
        Some("document"),
    )
    .await?;
    let instance = common::start("flow", &document(None).await?).await?;
    assert_eq!(fresh(&instance).await?.path().await?, ["start", "spy", "done"]);
    Ok(())
}

// B21 ----------------------------------------------------------------------------------------

static MAPPED: AtomicUsize = AtomicUsize::new(0);

fn with_mapper() -> Application {
    common::configure_with(common::provider().map_exceptions(Arc::new(|_: &laravel::Error| {
        MAPPED.fetch_add(1, Ordering::SeqCst);
        None::<StepFailure>
    })))
    .create()
}

#[laravel::test(app = with_mapper)]
async fn exception_mappers_live_in_their_application(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let throwing = || {
        manual(
            vec![
                node("spy", "acme.spy", json!({"mode": "throw"})),
                node("done", "end", json!([])),
            ],
            &[("start", "spy", None), ("spy", "done", None)],
        )
    };
    published("one", throwing(), None, Some("document")).await?;
    published("two", throwing(), None, Some("document")).await?;
    let before = MAPPED.load(Ordering::SeqCst);
    common::start("one", &document(None).await?).await?;
    let first = MAPPED.load(Ordering::SeqCst) - before;
    assert!(first >= 1);
    // Another application registers its own mappers; they never run here.
    drop(with_mapper());
    let before = MAPPED.load(Ordering::SeqCst);
    common::start("two", &document(None).await?).await?;
    assert_eq!(MAPPED.load(Ordering::SeqCst) - before, first);
    Ok(())
}

// B28 ----------------------------------------------------------------------------------------

#[laravel::test(app = common::create)]
async fn a_failing_template_import_leaves_no_definition(app: Application) -> laravel::Result<()> {
    if !common::on_sqlite() {
        return Ok(());
    }
    freeze(&app);
    laravel::db::query!(
        "CREATE TRIGGER fill_down BEFORE UPDATE ON workflow_versions BEGIN SELECT RAISE(ABORT, 'fill down'); END"
    )
    .unprepared()
    .await?;
    let template = json!({
        "schema": "roundly.workflows.template/v1",
        "definition": {"key": "imported", "name": "Imported", "subject_type": null, "description": null},
        "graph": manual(vec![node("done", "end", json!([]))], &[("start", "done", None)]),
    });
    let imported = workflows().await.versions().import_value(&template, None, None).await;
    assert!(imported.is_err());
    assert_eq!(
        workflows_for_rust_laravel::models::WorkflowDefinition::query()
            .count()
            .await?,
        0
    );
    Ok(())
}

// B23 ----------------------------------------------------------------------------------------

#[laravel::test(app = common::create)]
async fn a_definition_trashed_meanwhile_is_never_published(app: Application) -> laravel::Result<()> {
    freeze(&app);
    workflows()
        .await
        .definitions()
        .create("flow", "Flow", None, None)
        .await?;
    let handle = workflows().await.definition("flow", None);
    handle
        .edit(
            manual(vec![node("done", "end", json!([]))], &[("start", "done", None)]),
            None,
        )
        .await?;
    // Read before the host trashed it, published after.
    let mut definition = handle.model().await?;
    let stale = definition.clone();
    update!(definition {
        deleted_at: Some(workflows_for_rust_laravel::time::now())
    })
    .await?;
    let published = workflows_for_rust_laravel::actions::definitions::PublishVersion::new()
        .execute(&stale, None)
        .await;
    assert!(published.is_err());
    Ok(())
}

// A16 ----------------------------------------------------------------------------------------

fn instances_gone() -> Application {
    common::create_for_ddl("instances_gone")
}

#[laravel::test(app = instances_gone)]
async fn a_failing_cancel_after_a_subject_delete_never_fails_the_delete(app: Application) -> laravel::Result<()> {
    common::fresh_for_ddl(&app).await;
    freeze(&app);
    let doc = document(None).await?;
    laravel::db::query!("ALTER TABLE workflow_instances RENAME TO workflow_instances_gone")
        .unprepared()
        .await?;
    let deleted = doc.delete().await;
    laravel::db::query!("ALTER TABLE workflow_instances_gone RENAME TO workflow_instances")
        .unprepared()
        .await?;
    assert!(deleted.is_ok(), "{deleted:?}");
    Ok(())
}

// Wait-status bookkeeping used above.
#[allow(dead_code)]
async fn waits_of(instance: &WorkflowInstance, status: WaitStatus) -> laravel::Result<usize> {
    Ok(WorkflowWait::query()
        .filter(WorkflowWait::instance_id.eq(instance.id))
        .filter(WorkflowWait::status.eq(status))
        .get()
        .await?
        .len())
}

//! The doctor's remaining checks: the queue and the route switched on, the wake heartbeat, and
//! published versions that name a step type or calendar that is gone.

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

use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use serde_json::json;
use workflows_for_rust_laravel::doctor;
use workflows_for_rust_laravel::enums::DoctorLevel;

use common::{graph, node, published};

fn freeze(app: &Application) {
    app.travel_to("2026-11-04T10:00:00Z".parse::<Timestamp>().expect("instant"));
}

async fn find(check: &str) -> laravel::Result<Vec<(DoctorLevel, String)>> {
    Ok(doctor::run()
        .await?
        .into_iter()
        .filter(|finding| finding.check == check)
        .map(|finding| (finding.level, finding.message))
        .collect())
}

fn switched_on() -> Application {
    common::configure()
        .with_envs([
            ("WORKFLOWS_QUEUE_ENABLED".to_owned(), "on".to_owned()),
            ("WORKFLOWS_WEBHOOKS_ENABLED".to_owned(), "on".to_owned()),
        ])
        .create()
}

#[laravel::test(app = switched_on)]
async fn reports_the_queue_and_the_route(app: Application) -> laravel::Result<()> {
    freeze(&app);
    assert_eq!(find("queue").await?, [(DoctorLevel::Ok, "default".to_owned())]);
    assert_eq!(find("webhooks").await?.len(), 1);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn reads_the_wake_heartbeat(app: Application) -> laravel::Result<()> {
    freeze(&app);
    app.command("workflows:wake").await.assert_successful();
    assert_eq!(find("wake").await?[0].0, DoctorLevel::Ok);
    app.travel_to("2026-11-04T10:10:00Z".parse::<Timestamp>().expect("instant"));
    let stale = find("wake").await?;
    assert_eq!(stale[0].0, DoctorLevel::Warn);
    assert!(stale[0].1.contains("check the scheduler"), "{stale:?}");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn fails_a_published_version_whose_step_type_or_calendar_is_gone(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let definition = published("flow", common::simple(), None, Some("document")).await?;
    let lost = graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node("gone", "acme.gone", json!([])),
            node("done", "end", json!([])),
        ],
        &[("start", "gone", None), ("gone", "done", None)],
        json!({"calendar": "nowhere"}),
    );
    laravel::db::table("workflow_versions")
        .filter(
            laravel::db::col("id").eq(definition
                .current_version_id
                .unwrap_or_else(workflows_for_rust_laravel::unsaved_id)),
        )
        .update(
            laravel::db::Values::new()
                .set("graph", lost.clone())
                .set("settings", lost["settings"].clone()),
        )
        .await?;
    let steps = find("step types").await?;
    assert!(
        steps
            .iter()
            .any(|(level, message)| *level == DoctorLevel::Fail && message.contains("acme.gone")),
        "{steps:?}"
    );
    let calendars = find("calendar").await?;
    assert!(
        calendars
            .iter()
            .any(|(level, message)| *level == DoctorLevel::Fail && message.contains("nowhere")),
        "{calendars:?}"
    );
    app.command("workflows:doctor --strict").await.assert_failed();
    Ok(())
}

/// B11: the doctor cannot see the host's verifying middleware, so it warns instead of passing.
#[laravel::test(app = switched_on)]
async fn warns_that_the_webhook_route_needs_a_verifier(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let found = find("webhooks").await?;
    assert_eq!(found[0].0, DoctorLevel::Warn, "{found:?}");
    assert!(found[0].1.contains("verifies the sender's signature"), "{found:?}");
    Ok(())
}

/// The PHP cache check: wake's heartbeat lives in the cache, which a memory store keeps per
/// process.
#[laravel::test(app = common::create)]
async fn warns_about_a_per_process_cache_store(app: Application) -> laravel::Result<()> {
    freeze(&app);
    assert_eq!(find("cache").await?.len(), 1);
    Ok(())
}

/// The PHP schema check: the failure-details columns.
fn failure_details_gone() -> Application {
    common::create_for_ddl("failure_details_gone")
}

#[laravel::test(app = failure_details_gone)]
async fn warns_about_a_missing_failure_details_column(app: Application) -> laravel::Result<()> {
    common::fresh_for_ddl(&app).await;
    freeze(&app);
    assert_eq!(find("schema").await?, Vec::new());
    laravel::db::query!("ALTER TABLE workflow_instances DROP COLUMN failure_details")
        .unprepared()
        .await?;
    let found = find("schema").await?;
    assert_eq!(found.len(), 1);
    assert!(found[0].1.contains("workflow_instances.failure_details"), "{found:?}");
    Ok(())
}

fn without_document_listeners() -> Application {
    common::configure_with(workflows_for_rust_laravel::WorkflowsServiceProvider::new().users::<common::User>()).create()
}

/// The PHP condition-wait check: a subject registered without the provider's listeners
/// re-checks its conditions on the poll only.
#[laravel::test(app = without_document_listeners)]
async fn warns_about_condition_waits_on_an_unobserved_subject(app: Application) -> laravel::Result<()> {
    freeze(&app);
    workflows_for_rust_laravel::subjects::subjects()
        .await
        .register::<common::Document>();
    published(
        "watch",
        graph(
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
            serde_json::Value::Null,
        ),
        None,
        Some("document"),
    )
    .await?;
    let found = find("condition waits").await?;
    assert_eq!(found.len(), 1, "{found:?}");
    Ok(())
}

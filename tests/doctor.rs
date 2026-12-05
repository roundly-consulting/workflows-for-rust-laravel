//! The doctor's remaining checks: the queue and the route switched on, the wake heartbeat, and
//! published versions that name a step type or calendar that is gone.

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
        .filter(laravel::db::col("id").eq(definition.current_version_id.unwrap_or_default()))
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

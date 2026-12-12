//! Concurrent workers never run a step twice: two wakes racing over the same due timers each
//! claim a disjoint set (row locks and claim tokens, proven on PostgreSQL in CI).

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
use laravel::time::{Timestamp, ToSpan};
use serde_json::{Value, json};
use workflows_for_rust_laravel::enums::InstanceStatus;
use workflows_for_rust_laravel::workflows;

use common::{document, graph, node, published};

#[laravel::test(app = common::create)]
async fn racing_wakes_run_each_due_step_once(app: Application) -> laravel::Result<()> {
    app.travel_to("2026-11-04T10:00:00Z".parse::<Timestamp>()?);
    let flow = graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node("later", "delay", json!({"for": "PT1H"})),
            node("task", "acme.create_task", json!({"title": "Once"})),
            node("done", "end", json!([])),
        ],
        &[
            ("start", "later", None),
            ("later", "task", None),
            ("task", "done", None),
        ],
        Value::Null,
    );
    published("flow", flow, None, Some("document")).await?;
    let mut instances = Vec::new();
    for _ in 0..6 {
        instances.push(common::start("flow", &document(None).await?).await?);
    }
    app.travel(2.hours());

    let api = workflows().await;
    let (first, second, third) = tokio::join!(api.wake(None), api.wake(None), api.wake(None));
    let timers = first?.timers + second?.timers + third?.timers;
    assert_eq!(timers, 6);

    assert_eq!(common::steps::Task::query().count().await?, 6);
    for instance in &instances {
        let steps = api.instances().steps(instance).await?;
        assert_eq!(steps.iter().filter(|run| run.node_id == "task").count(), 1);
        let fresh = api
            .instances()
            .find(&instance.ulid)
            .await?
            .ok_or_else(|| laravel::Error::msg("gone"))?;
        assert_eq!(fresh.status, InstanceStatus::Completed);
    }
    Ok(())
}

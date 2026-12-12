//! Regressions found while porting: each pins a PHP behaviour the Rust twin missed.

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
use serde_json::{Value, json};
use workflows_for_rust_laravel::enums::InstanceStatus;
use workflows_for_rust_laravel::testing::{assert_instance_status, assert_waiting_at};

use common::{document, graph, node, published};

fn freeze(app: &Application) {
    app.travel_to("2026-11-04T10:00:00Z".parse::<Timestamp>().expect("instant"));
}

/// PHP's `set_field` saves the model, so its `updated` hook re-checks the subject's condition
/// waits; the Rust write must do the same.
#[laravel::test(app = common::create)]
async fn a_set_field_write_resumes_the_subjects_condition_waits(app: Application) -> laravel::Result<()> {
    freeze(&app);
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
            Value::Null,
        ),
        None,
        Some("document"),
    )
    .await?;
    published(
        "raise",
        graph(
            vec![
                node("start", "trigger", json!({"trigger": "manual"})),
                node(
                    "set",
                    "set_field",
                    json!({"field": "subject.priority", "value": "high"}),
                ),
                node("done", "end", json!([])),
            ],
            &[("start", "set", None), ("set", "done", None)],
            Value::Null,
        ),
        None,
        Some("document"),
    )
    .await?;
    let doc = document(None).await?;
    let watching = common::start("watch", &doc).await?;
    assert_waiting_at(&watching, "wait").await;
    let raising = common::start("raise", &doc).await?;
    assert_instance_status(&raising, InstanceStatus::Completed).await;
    assert_instance_status(&watching, InstanceStatus::Completed).await;
    Ok(())
}

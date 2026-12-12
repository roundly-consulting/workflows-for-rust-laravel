//! The forms bridge, as the PHP twin's `Bridges/OpeningHoursAndFormsTest` (forms half): a
//! form-backed manual trigger validates through forms and can store a submission.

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
#![cfg(feature = "forms")]

mod common;

use forms_for_rust_laravel::forms;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Value, json};
use workflows_for_rust_laravel::enums::ValidationCode;
use workflows_for_rust_laravel::{WorkflowsError, workflows};

use common::{graph, node, published, r};

fn create() -> Application {
    common::configure()
        .with_providers(|providers| {
            providers.add(forms_for_rust_laravel::FormsServiceProvider::new());
            providers.add(
                media_library_for_rust_laravel::MediaLibraryServiceProvider::default()
                    .model::<forms_for_rust_laravel::Submission>(),
            );
        })
        .create()
}

fn map(value: Value) -> serde_json::Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

#[laravel::test(app = create)]
async fn validates_a_form_backed_manual_trigger_through_forms_storing_a_submission(
    app: Application,
) -> laravel::Result<()> {
    app.travel_to("2026-11-02T09:00:00Z".parse::<Timestamp>().expect("instant"));
    forms()
        .await?
        .define("purchase-form", "Purchase")
        .public(true)
        .group("details", "Details", |group| {
            group.field("reason", "Reason").required();
        })
        .create()
        .await?;
    published(
        "form",
        graph(
            vec![
                node(
                    "start",
                    "trigger",
                    json!({"trigger": "manual", "form": "purchase-form"}),
                ),
                node("done", "end", json!([])),
            ],
            &[("start", "done", None)],
            Value::Null,
        ),
        None,
        None,
    )
    .await?;
    let workflows = workflows().await;
    let flow = workflows.definition("form", None);
    let refused = flow.start(None).input(map(json!({}))).dispatch().await;
    assert!(
        matches!(refused, Err(WorkflowsError::InvalidTriggerInput { .. })),
        "{refused:?}"
    );

    let ada = common::user("Ada").await?;
    let instance = flow
        .start(None)
        .input(map(json!({"purchase-form": {"details": {"reason": "New laptops"}}})))
        .with_form(true)
        .by(Some(r(&ada)))
        .dispatch()
        .await?
        .instance
        .ok_or_else(|| laravel::Error::msg("not started"))?;
    let input = instance.trigger_payload.unwrap_or_default()["input"].clone();
    assert!(input["submission"].is_string(), "{input}");
    assert_eq!(input["purchase-form"]["details"]["reason"], json!("New laptops"));

    let plain = flow
        .start(None)
        .input(map(json!({"purchase-form": {"details": {"reason": "From an array"}}})))
        .dispatch()
        .await?;
    assert!(plain.created);
    Ok(())
}

#[laravel::test(app = create)]
async fn reports_an_unknown_form_at_publish(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let report = workflows()
        .await
        .versions()
        .validate(
            graph(
                vec![
                    node("start", "trigger", json!({"trigger": "manual", "form": "no-such-form"})),
                    node("done", "end", json!([])),
                ],
                &[("start", "done", None)],
                Value::Null,
            ),
            None,
            None,
        )
        .await?;
    assert!(report.has(ValidationCode::UnknownForm, Some("start")));
    Ok(())
}

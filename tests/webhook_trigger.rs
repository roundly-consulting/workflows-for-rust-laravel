//! The plain webhook trigger, as the rest of the PHP twin's `Feature/WebhooksTest` and
//! `Regressions/WebhookSubjectLookupTest`: keys from the payload, the subject looked up by a
//! registered field.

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

mod common;

use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Map, Value, json};
use workflows_for_rust_laravel::models::WorkflowDefinition;
use workflows_for_rust_laravel::{WorkflowsError, workflows};

use common::{company, graph, node, published};

fn freeze(app: &Application) {
    app.travel_to("2026-11-04T10:00:00Z".parse::<Timestamp>().expect("instant"));
}

async fn hooked(trigger: Value, owner: Option<&common::Company>) -> laravel::Result<WorkflowDefinition> {
    let mut config = json!({"trigger": "webhook", "idempotency": {"from": "payload:event.id"}});
    if let (Some(config), Some(extra)) = (config.as_object_mut(), trigger.as_object()) {
        config.extend(extra.clone());
    }
    published(
        "hook",
        graph(
            vec![node("start", "trigger", config), node("done", "end", json!([]))],
            &[("start", "done", None)],
            Value::Null,
        ),
        owner.map(common::r),
        Some("document"),
    )
    .await
}

fn payload(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

async fn titled(title: &str, company: Option<&common::Company>) -> laravel::Result<common::Document> {
    let mut doc = common::document(company).await?;
    laravel::model::update!(doc {
        title: Some(title.to_owned())
    })
    .await?;
    Ok(doc)
}

#[laravel::test(app = common::create)]
async fn reads_the_key_from_the_payload_and_looks_the_subject_up(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let doc = titled("INV-7", None).await?;
    let hook = hooked(
        json!({"subject": {"lookup": "title", "value": {"ref": "payload.invoice"}}}),
        None,
    )
    .await?
    .webhook_id
    .expect("hook");
    let triggers = workflows().await.triggers();
    let started = triggers
        .webhook(
            hook.clone(),
            payload(json!({"event": {"id": "evt_1"}, "invoice": "INV-7"})),
            Vec::new(),
        )
        .await?;
    assert_eq!(started.instance.and_then(|instance| instance.subject_id), Some(doc.id));
    // A numeric key reads too.
    let numeric = triggers
        .webhook(
            hook.clone(),
            payload(json!({"event": {"id": 42}, "invoice": "INV-7"})),
            Vec::new(),
        )
        .await?;
    assert!(numeric.created);
    for body in [
        json!({"event": {"id": "evt_2"}, "invoice": "INV-9"}),
        json!({"event": {"id": "evt_3"}}),
        json!({"event": {"id": "evt_4"}, "invoice": ["INV-7"]}),
    ] {
        assert!(matches!(
            triggers.webhook(hook.clone(), payload(body), Vec::new()).await,
            Err(WorkflowsError::SubjectOwnerMismatch)
        ));
    }
    assert!(matches!(
        triggers
            .webhook(hook, payload(json!({"event": {"id": ""}})), Vec::new())
            .await,
        Err(WorkflowsError::MissingIdempotencyKey)
    ));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn skips_a_deleted_subject_and_one_of_another_owner(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let acme = company("Acme").await?;
    let globex = company("Globex").await?;
    let mut gone = titled("INV-1", Some(&acme)).await?;
    laravel::model::update!(gone {
        deleted_at: Some(workflows_for_rust_laravel::time::now())
    })
    .await?;
    titled("INV-1", Some(&globex)).await?;
    let hook = hooked(
        json!({"subject": {"lookup": "title", "value": {"ref": "payload.invoice"}}}),
        Some(&acme),
    )
    .await?
    .webhook_id
    .expect("hook");
    let triggers = workflows().await.triggers();
    assert!(matches!(
        triggers
            .webhook(
                hook.clone(),
                payload(json!({"event": {"id": "e1"}, "invoice": "INV-1"})),
                Vec::new()
            )
            .await,
        Err(WorkflowsError::SubjectOwnerMismatch)
    ));
    let mine = titled("INV-1", Some(&acme)).await?;
    let started = triggers
        .webhook(
            hook,
            payload(json!({"event": {"id": "e2"}, "invoice": "INV-1"})),
            Vec::new(),
        )
        .await?;
    assert_eq!(started.instance.and_then(|instance| instance.subject_id), Some(mine.id));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn refuses_a_lookup_through_a_relation_path(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let hook = hooked(
        json!({"subject": {"lookup": "approver_manager", "value": {"ref": "payload.manager"}}}),
        None,
    )
    .await;
    // Publish validation already refuses it; a stored graph is refused at delivery too.
    if let Ok(definition) = hook {
        let refused = workflows()
            .await
            .triggers()
            .webhook(
                definition.webhook_id.expect("hook"),
                payload(json!({"event": {"id": "e1"}, "manager": 1})),
                Vec::new(),
            )
            .await;
        assert!(matches!(refused, Err(WorkflowsError::SubjectOwnerMismatch)));
    }
    Ok(())
}

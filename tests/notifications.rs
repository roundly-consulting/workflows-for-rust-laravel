//! The notifications bridge, as the PHP twin's `Bridges/NotificationsTest`: the `notify` step
//! and escalation action, recipient resolution, refusals and validation.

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
#![cfg(feature = "notifications")]

mod common;

use laravel::model::{create, update};
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use notifications_for_rust_laravel::models::InboxItem;
use notifications_for_rust_laravel::types::TypeBuilder;
use notifications_for_rust_laravel::{Channel, NotificationsServiceProvider};
use serde_json::{Value, json};
use workflows_for_rust_laravel::enums::{InstanceStatus, ValidationCode};
use workflows_for_rust_laravel::models::{StepRun, WorkflowInstance};
use workflows_for_rust_laravel::subjects::host;
use workflows_for_rust_laravel::testing::{assert_failed_with, travel_and_wake};
use workflows_for_rust_laravel::workflows;

use common::{Document, User, graph, node, node_with, published, r};

fn create() -> Application {
    common::configure()
        .with_providers(|providers| {
            providers.add(options_for_rust_laravel::OptionsServiceProvider::new());
            providers.add(
                NotificationsServiceProvider::new()
                    .model::<User>()
                    .model::<Document>()
                    .kind(
                        TypeBuilder::new("document.notice")
                            .category("documents")
                            .channels([Channel::Inbox])
                            .subject_morph("document", false)
                            .title(|_| "Notice".to_owned())
                            .access(|_, _| true)
                            .make(),
                    )
                    .kind(
                        TypeBuilder::new("document.unchecked")
                            .category("documents")
                            .channels([Channel::Inbox])
                            .subject_morph("document", false)
                            .title(|_| "Unchecked".to_owned())
                            .make(),
                    ),
            );
        })
        .create()
}

fn notify(config: Value) -> Value {
    graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node("tell", "notify", config),
            node("done", "end", json!([])),
        ],
        &[("start", "tell", None), ("tell", "done", None)],
        Value::Null,
    )
}

fn freeze(app: &Application) {
    app.travel_to("2026-11-02T09:00:00Z".parse::<Timestamp>().expect("instant"));
}

async fn tell_output(instance: &WorkflowInstance) -> laravel::Result<Value> {
    let runs = StepRun::query()
        .filter(StepRun::instance_id.eq(instance.id))
        .filter(StepRun::node_id.eq("tell"))
        .get()
        .await?;
    assert_eq!(runs.len(), 1);
    Ok(runs[0].output.clone().unwrap_or_default())
}

#[laravel::test(app = create)]
async fn completes_with_zero_recipients_when_there_is_nobody_to_notify(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published(
        "tell",
        notify(
            json!({"notification": "document.notice", "recipients": [{"kind": "field", "field": "subject.approver"}]}),
        ),
        None,
        Some("document"),
    )
    .await?;
    let instance = common::start("tell", &common::document(None).await?).await?;
    assert_eq!(instance.status, InstanceStatus::Completed);
    assert_eq!(tell_output(&instance).await?, json!({"recipients": 0}));
    assert!(InboxItem::query().get().await?.is_empty());
    Ok(())
}

#[laravel::test(app = create)]
async fn deduplicates_parties_and_skips_deleted_users(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let rita = common::user("Rita").await?;
    let mut gone = common::user("Gone").await?;
    update!(gone {
        deleted_at: Some(workflows_for_rust_laravel::time::now())
    })
    .await?;
    published(
        "tell",
        notify(json!({
            "notification": "document.notice",
            "recipients": [
                {"kind": "field", "field": "subject.requester"},
                {"kind": "user", "id": rita.id},
                {"kind": "user", "id": gone.id},
                {"kind": "user", "id": 999},
            ],
            "data": {"note": {"ref": "subject.title"}},
            "actor": "triggered_by",
        })),
        None,
        Some("document"),
    )
    .await?;
    let doc = create!(Document {
        title: Some("Hello".to_owned()),
        requester_id: Some(rita.id)
    })
    .await?;
    let boss = common::user("Boss").await?;
    // The starter is the notification's actor (never notified themself), Rita the one recipient.
    let instance = workflows()
        .await
        .definition("tell", None)
        .start(Some(host(doc)))
        .by(Some(r(&boss)))
        .dispatch()
        .await?
        .instance
        .ok_or_else(|| laravel::Error::msg("not started"))?;
    assert_eq!(tell_output(&instance).await?, json!({"recipients": 1}));
    let items = InboxItem::query().get().await?;
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].recipient_id, rita.id);
    assert_eq!(items[0].data["note"], json!("Hello"));
    assert_eq!(items[0].actor_id, Some(boss.id));
    Ok(())
}

#[laravel::test(app = create)]
async fn refuses_a_type_without_an_access_check_for_good(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published(
        "tell",
        notify(json!({"notification": "document.unchecked", "recipients": [{"kind": "triggered_by"}]})),
        None,
        Some("document"),
    )
    .await?;
    let starter = common::user("Ada").await?;
    let instance = workflows()
        .await
        .definition("tell", None)
        .start(Some(host(common::document(None).await?)))
        .by(Some(r(&starter)))
        .dispatch()
        .await?
        .instance
        .ok_or_else(|| laravel::Error::msg("not started"))?;
    assert_failed_with(&instance, "notification_refused:missing_access_check", None).await;
    let runs = StepRun::query()
        .filter(StepRun::instance_id.eq(instance.id))
        .filter(StepRun::node_id.eq("tell"))
        .get()
        .await?;
    assert_eq!(runs.len(), 1);
    Ok(())
}

#[laravel::test(app = create)]
async fn validates_the_notification_type_and_recipients(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let versions = workflows().await.versions();
    let report = versions
        .validate(
            notify(json!({"notification": "nope", "recipients": [{"kind": "field", "field": "subject.nope"}]})),
            Some("document".into()),
            None,
        )
        .await?;
    assert!(report.has(ValidationCode::UnknownNotificationType, Some("tell")));
    assert!(report.has(ValidationCode::UnknownField, Some("tell")));
    let mut cases = vec![
        (json!([]), ValidationCode::InvalidConfig),
        (
            json!([{"kind": "field", "field": "subject.title"}]),
            ValidationCode::InvalidValue,
        ),
        (json!(["x"]), ValidationCode::InvalidConfig),
    ];
    // The teams bridge resolves roles.
    if !cfg!(feature = "teams") {
        cases.push((
            json!([{"kind": "role", "role": "legal"}]),
            ValidationCode::RolesUnavailable,
        ));
    }
    for (recipients, code) in cases {
        let report = versions
            .validate(
                notify(json!({"notification": "document.notice", "recipients": recipients.clone()})),
                Some("document".into()),
                None,
            )
            .await?;
        assert!(report.has(code, Some("tell")), "{recipients}: {:?}", report.errors);
    }
    Ok(())
}

#[laravel::test(app = create)]
async fn notifies_as_an_escalation_action_once_per_key(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let rita = common::user("Rita").await?;
    published(
        "wait",
        graph(
            vec![
                node("start", "trigger", json!({"trigger": "manual"})),
                node_with(
                    "wait",
                    "wait",
                    json!({"event": "doc.signed"}),
                    json!({"escalations": [{"after": "PT1H", "actions": [{"type": "notify", "notification": "document.notice", "recipients": [{"kind": "field", "field": "subject.requester"}]}]}]}),
                ),
                node("done", "end", json!([])),
            ],
            &[("start", "wait", None), ("wait", "done", Some("received"))],
            Value::Null,
        ),
        None,
        Some("document"),
    )
    .await?;
    let doc = create!(Document {
        title: Some("Doc".to_owned()),
        requester_id: Some(rita.id)
    })
    .await?;
    common::start("wait", &doc).await?;
    travel_and_wake(&app, 1.hours()).await?;
    assert_eq!(InboxItem::query().get().await?.len(), 1);
    Ok(())
}

#[laravel::test(app = create)]
async fn simulates_a_notify_step_in_a_dry_run(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published(
        "tell",
        notify(json!({"notification": "document.notice", "recipients": [{"kind": "triggered_by"}]})),
        None,
        Some("document"),
    )
    .await?;
    let result = workflows()
        .await
        .definition("tell", None)
        .dry_run(None)
        .await?
        .subject(&common::document(None).await?)
        .run()
        .await?;
    assert_eq!(result.actions[0].description.as_deref(), Some("notify document.notice"));
    Ok(())
}

fn custom_without_resolver() -> Application {
    common::configure()
        .with_envs([("WORKFLOWS_NOTIFICATIONS_CONTEXT", "custom")])
        .with_providers(|providers| {
            providers.add(options_for_rust_laravel::OptionsServiceProvider::new());
            providers.add(
                NotificationsServiceProvider::new()
                    .model::<User>()
                    .model::<Document>()
                    .kind(
                        TypeBuilder::new("document.notice")
                            .category("documents")
                            .channels([Channel::Inbox])
                            .subject_morph("document", false)
                            .title(|_| "Notice".to_owned())
                            .access(|_, _| true)
                            .make(),
                    ),
            );
        })
        .create()
}

/// `custom` with no resolver bound never sends without the context the host asked for (PHP's
/// container fails on the context class).
#[laravel::test(app = custom_without_resolver)]
async fn a_custom_context_without_a_resolver_sends_nothing(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let rita = common::user("Rita").await?;
    published(
        "tell",
        notify(json!({"notification": "document.notice", "recipients": [{"kind": "user", "id": rita.id}]})),
        None,
        Some("document"),
    )
    .await?;
    let instance = common::start("tell", &common::document(None).await?).await?;
    assert_ne!(instance.status, InstanceStatus::Completed);
    assert!(InboxItem::query().get().await?.is_empty());
    Ok(())
}

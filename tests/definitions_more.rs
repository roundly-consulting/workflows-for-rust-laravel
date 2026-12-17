//! The rest of the PHP twin's `Feature/DefinitionsTest`: owner scopes, trashed keys, half drafts,
//! publishing, immutability, retiring, owner lookups, webhook addresses and missing versions.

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

use laravel::event;
use laravel::model::update;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Value, json};
use workflows_for_rust_laravel::enums::{DefinitionStatus, VersionStatus};
use workflows_for_rust_laravel::events::{DefinitionRetired, DraftSaved, VersionPublished};
use workflows_for_rust_laravel::models::{WorkflowDefinition, WorkflowVersion};
use workflows_for_rust_laravel::subjects::host;
use workflows_for_rust_laravel::{WorkflowsError, workflows};

use common::{company, document, graph, node, published, r, user};

fn freeze(app: &Application) {
    app.travel_to("2026-11-04T10:00:00Z".parse::<Timestamp>().expect("instant"));
}

fn simple(title: &str) -> Value {
    graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node("task", "acme.create_task", json!({"title": title})),
            node("done", "end", json!([])),
        ],
        &[("start", "task", None), ("task", "done", None)],
        Value::Null,
    )
}

#[laravel::test(app = common::create)]
async fn creates_a_draft_definition_with_a_minimal_version_1(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let acme = company("Acme").await?;
    let workflows = workflows().await;
    let definition = workflows
        .definitions()
        .create("flow", "Flow", Some("document".to_owned()), Some(r(&acme)))
        .await?;
    let handle = workflows.definition("flow", Some(r(&acme)));
    let draft = handle.draft().await?.expect("draft");
    assert_eq!(definition.status, DefinitionStatus::Draft);
    assert!(definition.owner_scope.starts_with("company:"));
    assert_eq!(draft.number, 1);
    assert_eq!(draft.status, VersionStatus::Draft);
    assert!(handle.validate().await?.valid());
    Ok(())
}

#[laravel::test(app = common::create)]
async fn keeps_definition_keys_unique_per_owner_and_valid(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let acme = company("Acme").await?;
    let globex = company("Globex").await?;
    let definitions = workflows().await.definitions();
    definitions.create("flow", "A", None, Some(r(&acme))).await?;
    definitions.create("flow", "B", None, Some(r(&globex))).await?;
    definitions.create("flow", "App-wide", None, None).await?;
    assert_eq!(definitions.all(Some(&r(&acme))).await?.len(), 1);
    assert!(definitions.exists("flow", None).await?);
    assert!(matches!(
        definitions.create("flow", "Again", None, Some(r(&acme))).await,
        Err(WorkflowsError::DefinitionKeyTaken { trashed: false, .. })
    ));
    assert!(matches!(
        definitions.create("Not Valid", "X", None, None).await,
        Err(WorkflowsError::InvalidDefinitionKey { .. })
    ));
    assert!(matches!(
        definitions.create("x", "X", Some("nope".to_owned()), None).await,
        Err(WorkflowsError::UnknownSubjectType { .. })
    ));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn refuses_a_trashed_key_with_a_clear_error_and_restores_it(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let definitions = workflows().await.definitions();
    let mut definition = definitions.create("flow", "Flow", None, None).await?;
    update!(definition {
        deleted_at: Some(workflows_for_rust_laravel::time::now())
    })
    .await?;
    let error = definitions
        .create("flow", "Again", None, None)
        .await
        .expect_err("trashed");
    assert_eq!(error.code(), "definition_key_trashed");
    assert_eq!(error.status(), 409);
    assert!(definitions.find("flow", None).await?.is_none());
    let restored = definitions.restore("flow", None).await?;
    assert!(restored.deleted_at.is_none());
    assert!(definitions.find("flow", None).await?.is_some());
    Ok(())
}

#[laravel::test(app = common::create)]
async fn saves_half_finished_drafts_and_validates_fully_only_on_publish(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let events = event::fake().only::<DraftSaved>();
    let workflows = workflows().await;
    workflows
        .definitions()
        .create("flow", "Flow", Some("document".to_owned()), None)
        .await?;
    let half = graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            // PHP's `[]` config: an empty map is stored as the empty list.
            node("task", "acme.create_task", json!([])),
        ],
        &[("start", "task", None)],
        Value::Null,
    );
    let handle = workflows.definition("flow", None);
    let draft = handle.edit(half.clone(), None).await?;
    assert_eq!(draft.graph, half);
    assert!(!handle.validate().await?.valid());
    events.assert_dispatched::<DraftSaved>();
    let refused = handle.publish(None).await.expect_err("invalid");
    assert_eq!(refused.status(), 422);
    assert!(matches!(refused, WorkflowsError::InvalidGraph { .. }));
    assert!(matches!(
        handle.edit(json!({"schema": "nope"}), None).await,
        Err(WorkflowsError::InvalidGraph { .. })
    ));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn publishes_the_draft_and_supersedes_the_previous_version(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let events = event::fake().only::<VersionPublished>();
    let admin = user("Admin").await?;
    let workflows = workflows().await;
    workflows
        .definitions()
        .create("flow", "Flow", Some("document".to_owned()), None)
        .await?;
    let handle = workflows.definition("flow", None);
    handle.edit(simple("one"), None).await?;
    let v1 = handle.publish(Some(r(&admin))).await?;
    handle.edit(simple("two"), None).await?;
    let v2 = handle.publish(Some(r(&admin))).await?;
    let definition = handle.model().await?;
    assert_eq!((v1.number, v2.number), (1, 2));
    let v1 = handle.version(1).await?.expect("v1");
    assert_eq!(v1.status, VersionStatus::Superseded);
    assert_eq!(v2.status, VersionStatus::Published);
    assert_eq!(v2.publisher_id, Some(admin.id));
    assert_eq!(definition.status, DefinitionStatus::Active);
    assert_eq!(definition.current_version_id, Some(v2.id));
    assert_eq!(
        handle
            .versions()
            .await?
            .iter()
            .map(|version| version.number)
            .collect::<Vec<_>>(),
        [1, 2]
    );
    assert!(handle.version(9).await?.is_none());
    events.assert_dispatched_times::<VersionPublished>(2);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn throws_when_there_is_no_draft_to_publish(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("flow", simple("x"), None, Some("document")).await?;
    assert!(matches!(
        workflows().await.definition("flow", None).publish(None).await,
        Err(WorkflowsError::NothingToPublish { .. })
    ));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn keeps_a_published_version_immutable(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let definition = published("flow", simple("x"), None, Some("document")).await?;
    let mut version = WorkflowVersion::query()
        .filter(
            WorkflowVersion::id.eq(definition
                .current_version_id
                .unwrap_or_else(workflows_for_rust_laravel::unsaved_id)),
        )
        .first()
        .await?
        .expect("version");
    update!(version {
        schedule_cursor_at: Some(workflows_for_rust_laravel::time::now())
    })
    .await?;
    let changed = update!(version {
        graph: simple("changed")
    })
    .await;
    let error = changed.expect_err("immutable");
    assert!(error.to_string().contains("graph"), "{error}");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn keeps_at_most_one_draft_per_definition(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("flow", simple("x"), None, Some("document")).await?;
    let handle = workflows().await.definition("flow", None);
    handle.edit(simple("a"), None).await?;
    handle.edit(simple("b"), None).await?;
    assert_eq!(
        WorkflowVersion::query()
            .filter(WorkflowVersion::status.eq(VersionStatus::Draft))
            .count()
            .await?,
        1
    );
    assert_eq!(handle.draft().await?.map(|draft| draft.number), Some(2));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn discards_a_draft_and_resets_a_never_published_one(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("flow", simple("x"), None, Some("document")).await?;
    let workflows = workflows().await;
    let flow = workflows.definition("flow", None);
    flow.edit(simple("b"), None).await?;
    flow.discard_draft().await?;
    workflows
        .definitions()
        .create("fresh", "Fresh", Some("document".to_owned()), None)
        .await?;
    let fresh = workflows.definition("fresh", None);
    fresh.edit(simple("b"), None).await?;
    fresh.discard_draft().await?;
    assert!(flow.draft().await?.is_none());
    assert_eq!(
        fresh.draft().await?.expect("reset draft").graph["nodes"][1]["type"],
        json!("end")
    );
    assert!(matches!(
        flow.discard_draft().await,
        Err(WorkflowsError::NothingToPublish { .. })
    ));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn refuses_new_starts_on_a_retired_definition_and_re_activates_it(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let events = event::fake().only::<DefinitionRetired>();
    let acme = company("Acme").await?;
    published("flow", simple("x"), Some(r(&acme)), Some("document")).await?;
    let workflows = workflows().await;
    let handle = workflows.definition("flow", Some(r(&acme)));
    handle.retire().await?;
    events.assert_dispatched::<DefinitionRetired>();
    assert!(matches!(
        handle.start(Some(host(document(Some(&acme)).await?))).dispatch().await,
        Err(WorkflowsError::DefinitionNotActive { .. })
    ));
    handle.activate().await?;
    assert!(
        handle
            .start(Some(host(document(Some(&acme)).await?)))
            .dispatch()
            .await?
            .created
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn cannot_activate_a_definition_that_was_never_published(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let workflows = workflows().await;
    workflows.definitions().create("flow", "Flow", None, None).await?;
    assert!(matches!(
        workflows.definition("flow", None).activate().await,
        Err(WorkflowsError::NothingToPublish { .. })
    ));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn never_finds_a_definition_of_another_owner(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let acme = company("Acme").await?;
    let globex = company("Globex").await?;
    published("flow", simple("x"), Some(r(&acme)), Some("document")).await?;
    let workflows = workflows().await;
    assert!(matches!(
        workflows.definition("flow", Some(r(&globex))).model().await,
        Err(WorkflowsError::UnknownDefinition { .. })
    ));
    assert!(matches!(
        workflows.definition("flow", None).model().await,
        Err(WorkflowsError::UnknownDefinition { .. })
    ));
    assert!(workflows.definitions().find("flow", Some(&r(&acme))).await?.is_some());
    Ok(())
}

#[laravel::test(app = common::create)]
async fn copies_the_current_version_into_a_new_draft(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("flow", simple("one"), None, Some("document")).await?;
    let handle = workflows().await.definition("flow", None);
    // Editing nothing new: the draft starts as a copy of the current version.
    let draft = handle.edit(simple("one"), None).await?;
    assert_eq!(draft.number, 2);
    assert_eq!(draft.graph, simple("one"));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn rotates_the_webhook_address(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published(
        "hook",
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
        ),
        None,
        None,
    )
    .await?;
    let handle = workflows().await.definition("hook", None);
    let before = handle.model().await?.webhook_id;
    let after = handle.rotate_webhook().await?.webhook_id;
    assert!(before.is_some());
    assert!(after.is_some());
    assert_ne!(before, after);
    // PHP's `(string) Str::ulid()`: upper case.
    assert!(
        after
            .as_deref()
            .is_some_and(|id| id.len() == 26 && id == id.to_ascii_uppercase()),
        "{after:?}"
    );
    Ok(())
}

fn trivial() -> Value {
    graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node("done", "end", json!([])),
        ],
        &[("start", "done", None)],
        Value::Null,
    )
}

#[laravel::test(app = common::create)]
async fn starts_an_app_wide_definition_through_an_owned_subjects_handle(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("flow", trivial(), None, Some("document")).await?;
    let acme = company("Acme").await?;
    let doc = document(Some(&acme)).await?;
    let instance = workflows()
        .await
        .subject(&doc)
        .start("flow", None)
        .await?
        .dispatch()
        .await?
        .instance
        .expect("instance");
    let definition = WorkflowDefinition::query()
        .filter(WorkflowDefinition::id.eq(instance.definition_id))
        .first()
        .await?
        .expect("definition");
    assert_eq!(definition.owner_scope, "*");
    assert_eq!(instance.owner_id, Some(acme.id));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn prefers_the_owners_definition_over_an_app_wide_one(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("flow", trivial(), None, Some("document")).await?;
    let acme = company("Acme").await?;
    let owned = published("flow", trivial(), Some(r(&acme)), Some("document")).await?;
    let instance = workflows()
        .await
        .subject(&document(Some(&acme)).await?)
        .start("flow", None)
        .await?
        .dispatch()
        .await?
        .instance
        .expect("instance");
    assert_eq!(instance.definition_id, owned.id);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn names_the_missing_version_when_exporting_or_dry_running(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let workflows = workflows().await;
    workflows.definitions().create("flow", "Flow", None, None).await?;
    let handle = workflows.definition("flow", None);
    let none = handle.export(None).await.expect_err("no version");
    assert_eq!(none.to_string(), "The workflow \"flow\" has no version yet.");
    assert_eq!(none.code(), "no_version");
    assert_eq!(none.status(), 404);
    let seven = handle.export(Some(7)).await.expect_err("no version 7");
    assert_eq!(seven.to_string(), "The workflow \"flow\" has no version 7.");
    assert!(
        handle
            .dry_run(Some(7))
            .await
            .err()
            .is_some_and(|error| error.to_string().contains("has no version 7."))
    );
    Ok(())
}

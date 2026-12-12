//! Emitting workflow events, as the PHP twin's `EmitTest`: starts per definition, owner
//! isolation, conditions, key checks, mapped host events after commit, and wait signals.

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
// One test per PHP test, so some run long.
#![allow(clippy::too_many_lines)]

mod common;

use laravel::db;
use laravel::event;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value, json};
use workflows_for_rust_laravel::data::EmitData;
use workflows_for_rust_laravel::enums::InstanceStatus;
use workflows_for_rust_laravel::models::{StepRun, WorkflowInstance};
use workflows_for_rust_laravel::subjects::host;
use workflows_for_rust_laravel::testing::assert_waiting_at;
use workflows_for_rust_laravel::{MappedEvent, WorkflowEvent, WorkflowsError, workflows};

use common::{Document, company, document, graph, node, published, r};

fn freeze(app: &Application) {
    app.travel_to("2026-11-02T09:00:00Z".parse::<Timestamp>().expect("instant"));
}

fn map(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn on_event(key: &str, extra: Value) -> Value {
    let mut trigger = json!({"trigger": "event", "event": key});
    if let (Some(trigger), Value::Object(extra)) = (trigger.as_object_mut(), extra) {
        trigger.extend(extra);
    }
    graph(
        vec![node("start", "trigger", trigger), node("done", "end", json!([]))],
        &[("start", "done", None)],
        Value::Null,
    )
}

async fn count() -> laravel::Result<usize> {
    Ok(WorkflowInstance::query().get().await?.len())
}

async fn first() -> laravel::Result<WorkflowInstance> {
    WorkflowInstance::query()
        .order_by(WorkflowInstance::id.asc())
        .first()
        .await?
        .ok_or_else(|| laravel::Error::msg("none"))
}

async fn fresh(instance: &WorkflowInstance) -> laravel::Result<WorkflowInstance> {
    workflows()
        .await
        .instances()
        .find(&instance.ulid)
        .await?
        .ok_or_else(|| laravel::Error::msg("gone"))
}

#[laravel::test(app = common::create)]
async fn starts_one_instance_per_matching_definition_and_dedupes_a_repeated_key(
    app: Application,
) -> laravel::Result<()> {
    freeze(&app);
    let acme = company("Acme").await?;
    let doc = document(Some(&acme)).await?;
    published(
        "a",
        on_event("document.submitted", json!({})),
        Some(r(&acme)),
        Some("document"),
    )
    .await?;
    published(
        "b",
        on_event("document.submitted", json!({})),
        Some(r(&acme)),
        Some("document"),
    )
    .await?;
    published(
        "global",
        on_event("document.submitted", json!({})),
        None,
        Some("document"),
    )
    .await?;
    published(
        "other",
        on_event("document.other", json!({})),
        Some(r(&acme)),
        Some("document"),
    )
    .await?;

    let subject = workflows().await.subject(&doc);
    let once = subject
        .emit(
            "document.submitted",
            map(json!({"amount": 5})),
            Some("submit:1".to_owned()),
            None,
        )
        .await?;
    let again = subject
        .emit(
            "document.submitted",
            map(json!({"amount": 5})),
            Some("submit:1".to_owned()),
            None,
        )
        .await?;
    let keys: Vec<Option<&str>> = once.started.iter().map(|result| result.definition.as_deref()).collect();
    assert_eq!(keys, [Some("a"), Some("b"), Some("global")]);
    assert!(again.started.iter().all(|result| !result.created));
    assert_eq!(count().await?, 3);
    assert_eq!(
        first().await?.trigger_payload.unwrap_or_default()["trigger"],
        json!({"event": "document.submitted", "payload": {"amount": 5}})
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn never_starts_another_owners_definition(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let acme = company("Acme").await?;
    let globex = company("Globex").await?;
    published(
        "flow",
        on_event("document.submitted", json!({})),
        Some(r(&globex)),
        Some("document"),
    )
    .await?;
    let doc = document(Some(&acme)).await?;
    let workflows = workflows().await;
    let result = workflows
        .subject(&doc)
        .emit("document.submitted", Map::new(), None, None)
        .await?;
    assert!(result.started.is_empty());
    let mut data = EmitData::new("document.submitted").subject(&doc);
    data.owner = Some(r(&globex));
    assert!(matches!(
        workflows.emit_with(data).await,
        Err(WorkflowsError::SubjectOwnerMismatch)
    ));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn skips_a_definition_whose_trigger_condition_is_false(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published(
        "flow",
        on_event(
            "document.submitted",
            json!({"condition": {"field": "subject.amount", "op": "gt", "value": "100"}}),
        ),
        None,
        Some("document"),
    )
    .await?;
    let doc = laravel::model::create!(Document {
        title: Some("Doc".to_owned()),
        amount: Some(5.0)
    })
    .await?;
    let result = workflows()
        .await
        .subject(&doc)
        .emit("document.submitted", Map::new(), None, None)
        .await?;
    assert_eq!(result.skipped().len(), 1);
    assert_eq!(result.skipped()[0].skipped.as_deref(), Some("condition_false"));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn refuses_internal_and_malformed_keys(app: Application) {
    let _ = &app;
    for key in ["@approvals.request.1", "Bad Key", ""] {
        assert!(
            matches!(
                workflows().await.emit(key, Map::new()).await,
                Err(WorkflowsError::InvalidEventKey { .. })
            ),
            "{key}"
        );
    }
}

#[laravel::test(app = common::create)]
async fn signals_only_waits_of_the_same_owner_and_only_after_they_started(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let acme = company("Acme").await?;
    let globex = company("Globex").await?;
    let flow = graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node("wait", "wait", json!({"event": "stock.arrived", "match": "any"})),
            node("done", "end", json!([])),
        ],
        &[("start", "wait", None), ("wait", "done", Some("received"))],
        Value::Null,
    );
    published("flow", flow.clone(), Some(r(&acme)), Some("document")).await?;
    published("flow", flow, Some(r(&globex)), Some("document")).await?;
    let workflows = workflows().await;

    workflows
        .subject(&document(Some(&acme)).await?)
        .emit("stock.arrived", Map::new(), None, None)
        .await?;
    let mine = common::start_owned("flow", &document(Some(&acme)).await?, &acme).await?;
    let theirs = common::start_owned("flow", &document(Some(&globex)).await?, &globex).await?;
    assert_waiting_at(&mine, "wait").await;

    let result = workflows
        .subject(&document(Some(&acme)).await?)
        .emit("stock.arrived", Map::new(), None, None)
        .await?;
    assert_eq!(result.resumed, 1);
    assert_eq!(fresh(&mine).await?.status, InstanceStatus::Completed);
    assert_eq!(fresh(&theirs).await?.status, InstanceStatus::Waiting);
    assert_eq!(workflows.emit("stock.arrived", Map::new()).await?.resumed, 0);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn matches_a_waiting_step_to_its_own_subject_by_default(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published(
        "flow",
        graph(
            vec![
                node("start", "trigger", json!({"trigger": "manual"})),
                node("wait", "wait", json!({"event": "doc.signed"})),
                node("done", "end", json!([])),
            ],
            &[("start", "wait", None), ("wait", "done", Some("received"))],
            Value::Null,
        ),
        None,
        Some("document"),
    )
    .await?;
    let mine = document(None).await?;
    let instance = common::start("flow", &mine).await?;
    let workflows = workflows().await;
    let other = workflows
        .subject(&document(None).await?)
        .emit("doc.signed", Map::new(), None, None)
        .await?;
    assert_eq!(other.resumed, 0);
    let result = workflows
        .subject(&mine)
        .emit("doc.signed", map(json!({"by": "x"})), None, None)
        .await?;
    assert_eq!(result.resumed, 1);
    assert_eq!(fresh(&instance).await?.status, InstanceStatus::Completed);
    let wait = StepRun::query()
        .filter(StepRun::instance_id.eq(instance.id))
        .filter(StepRun::node_id.eq("wait"))
        .order_by(StepRun::id.desc())
        .first()
        .await?
        .ok_or_else(|| laravel::Error::msg("no run"))?;
    assert_eq!(wait.output.unwrap_or_default()["payload"], json!({"by": "x"}));
    Ok(())
}

/// A host event mapped by the provider (`DocumentSubmitted`, the PHP fixture).
#[derive(Debug, Clone, laravel::event::Event)]
struct DocumentSubmitted {
    document: Document,
    user: Option<ModelRef>,
}

/// An unmapped host event.
#[allow(dead_code)] // dispatched, never mapped
#[derive(Debug, Clone, laravel::event::Event)]
struct DocumentArchived {
    document: Document,
}

/// A self-describing host event.
#[derive(Debug, Clone, laravel::event::Event)]
struct SelfMapped {
    document: Document,
}

impl WorkflowEvent for SelfMapped {
    fn workflow_key(&self) -> String {
        "document.self".to_owned()
    }

    fn workflow_subject(&self) -> Option<workflows_for_rust_laravel::subjects::HostModel> {
        Some(host(self.document.clone()))
    }

    fn workflow_payload(&self) -> Map<String, Value> {
        map(json!({"via": "contract"}))
    }

    fn workflow_idempotency_key(&self) -> Option<String> {
        Some(format!("self:{}", self.document.id))
    }
}

/// A host event mapped in code with payload, user and idempotency (`DocumentPriced`).
#[derive(Debug, Clone, laravel::event::Event)]
struct DocumentPriced {
    document: Document,
    by: Option<ModelRef>,
    amount: String,
    currency: String,
    submission: String,
}

fn priced(document: &Document, by: Option<ModelRef>, submission: &str) -> DocumentPriced {
    DocumentPriced {
        document: document.clone(),
        by,
        amount: "120".to_owned(),
        currency: "EUR".to_owned(),
        submission: submission.to_owned(),
    }
}

fn mapped() -> Application {
    common::configure_with(
        common::provider()
            .map_event::<DocumentSubmitted, _>("document.submitted", |event| {
                MappedEvent::new().subject(&event.document).user(event.user.clone())
            })
            .listen_event::<SelfMapped>()
            .map_event::<DocumentPriced, _>("document.old", |event| MappedEvent::new().subject(&event.document))
            .map_event::<DocumentPriced, _>("document.priced", |event| {
                let by = event
                    .by
                    .as_ref()
                    .map_or(Value::Null, |by| json!({"id": by.id, "type": "User"}));
                MappedEvent::new()
                    .subject(&event.document)
                    .user(event.by.clone())
                    .payload(map(
                        json!({"amount": event.amount, "currency": event.currency, "by": by}),
                    ))
                    .idempotency(&event.submission)
            }),
    )
    .create()
}

#[laravel::test(app = mapped)]
async fn emits_mapped_host_events_after_the_host_transaction_commits(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published(
        "flow",
        on_event("document.submitted", json!({})),
        None,
        Some("document"),
    )
    .await?;
    published("self", on_event("document.self", json!({})), None, Some("document")).await?;
    let doc = document(None).await?;

    let inside = {
        let doc = doc.clone();
        db::transaction(async move |_| {
            event::dispatch(DocumentSubmitted {
                document: doc,
                user: None,
            })
            .await?;
            count().await
        })
        .await?
    };
    assert_eq!(inside, 0);
    assert_eq!(count().await?, 1);

    let rolled: laravel::Result<()> = {
        let doc = doc.clone();
        db::transaction(async move |_| {
            event::dispatch(DocumentSubmitted {
                document: doc,
                user: None,
            })
            .await?;
            Err(laravel::Error::msg("rolled back"))
        })
        .await
    };
    assert!(rolled.is_err());

    event::dispatch(DocumentArchived { document: doc.clone() }).await?;
    event::dispatch(SelfMapped { document: doc.clone() }).await?;
    event::dispatch(SelfMapped { document: doc.clone() }).await?;

    assert_eq!(count().await?, 2);
    let events = workflows().await.triggers().events().await;
    assert_eq!(
        events.get("DocumentSubmitted").map(String::as_str),
        Some("document.submitted")
    );
    assert_eq!(events.get("SelfMapped").map(String::as_str), Some("*"));
    Ok(())
}

#[laravel::test(app = mapped)]
async fn maps_an_event_in_code_with_subject_user_payload_and_key(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published(
        "flow",
        on_event(
            "document.priced",
            json!({"condition": {"field": "trigger.payload.amount", "op": "equals", "value": "120"}}),
        ),
        None,
        Some("document"),
    )
    .await?;
    let ada = common::user("Ada").await?;
    let doc = document(None).await?;
    event::dispatch(priced(&doc, Some(r(&ada)), "sub-1")).await?;
    event::dispatch(priced(&doc, Some(r(&ada)), "sub-1")).await?;
    event::dispatch(priced(&doc, None, "sub-2")).await?;
    assert_eq!(count().await?, 2);
    let instance = first().await?;
    assert_eq!(
        instance.trigger_payload.unwrap_or_default()["trigger"],
        json!({"event": "document.priced", "payload": {"amount": "120", "currency": "EUR", "by": {"id": ada.id, "type": "User"}}})
    );
    assert_eq!(instance.starter_id, Some(ada.id));

    // The last mapping wins and the duplicate is reported.
    let events = workflows().await.triggers().events().await;
    assert_eq!(
        events.get("DocumentPriced").map(String::as_str),
        Some("document.priced")
    );
    let duplicates = workflows_for_rust_laravel::doctor::run()
        .await?
        .into_iter()
        .filter(|finding| finding.message.contains("mapped more than once"))
        .count();
    assert_eq!(duplicates, 1);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn emits_with_explicit_data_and_owner(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let acme = company("Acme").await?;
    published(
        "flow",
        on_event("document.submitted", json!({})),
        Some(r(&acme)),
        Some("document"),
    )
    .await?;
    let ada = common::user("Ada").await?;
    let doc = document(Some(&acme)).await?;
    let mut data = EmitData::new("document.submitted")
        .subject(&doc)
        .payload(map(json!({"a": 1})))
        .user(Some(r(&ada)))
        .idempotency_key("k1");
    data.owner = Some(r(&acme));
    let result = workflows().await.emit_with(data.clone()).await?;
    assert_eq!(result.started.len(), 1);
    assert!(result.started[0].created);
    let again = workflows().await.emit_with(data).await?;
    assert!(!again.started[0].created);
    assert_eq!(first().await?.starter_id, Some(ada.id));
    Ok(())
}

/// Two host events that share a short name, in different modules (A22).
mod orders {
    #[derive(Debug, Clone, laravel::event::Event)]
    pub struct Placed {
        pub document: super::Document,
    }
}

mod invoices {
    #[derive(Debug, Clone, laravel::event::Event)]
    pub struct Placed {
        pub document: super::Document,
    }
}

fn twice_and_namesakes() -> Application {
    common::configure_with(
        common::provider()
            .map_event::<DocumentPriced, _>("document.old", |event| MappedEvent::new().subject(&event.document))
            .map_event::<DocumentPriced, _>("document.priced", |event| MappedEvent::new().subject(&event.document))
            .map_event::<orders::Placed, _>("order.placed", |event| MappedEvent::new().subject(&event.document))
            .map_event::<invoices::Placed, _>("invoice.placed", |event| MappedEvent::new().subject(&event.document)),
    )
    .create()
}

/// Mapping a type again replaces its mapping (PHP keys the config by class), and namesakes in
/// different modules stay apart.
#[laravel::test(app = twice_and_namesakes)]
async fn a_second_mapping_replaces_the_first_and_namesakes_stay_apart(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("old", on_event("document.old", json!({})), None, Some("document")).await?;
    published("priced", on_event("document.priced", json!({})), None, Some("document")).await?;
    published("order", on_event("order.placed", json!({})), None, Some("document")).await?;
    published("invoice", on_event("invoice.placed", json!({})), None, Some("document")).await?;
    let doc = document(None).await?;
    event::dispatch(priced(&doc, None, "s")).await?;
    assert_eq!(count().await?, 1);
    event::dispatch(orders::Placed { document: doc.clone() }).await?;
    event::dispatch(invoices::Placed { document: doc }).await?;
    assert_eq!(count().await?, 3);
    let events = workflows().await.triggers().events().await;
    assert_eq!(events.len(), 3, "{events:?}");
    let warnings = workflows_for_rust_laravel::doctor::run()
        .await?
        .into_iter()
        .filter(|finding| finding.message.contains("mapped more than once"))
        .map(|finding| finding.message)
        .collect::<Vec<_>>();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].starts_with("DocumentPriced"), "{warnings:?}");
    Ok(())
}

//! What a host step sees: the `StepContext` accessors, party resolution (users, party fields,
//! the starter, roles through the host's resolver) and the engine data helpers.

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
// The test harness wants async test bodies, also where nothing is awaited.
#![allow(clippy::unused_async)]
#![allow(clippy::too_many_lines)]

mod common;

use std::sync::Arc;

use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value, json};
use workflows_for_rust_laravel::async_trait;
use workflows_for_rust_laravel::contracts::ResolvesRoles;
use workflows_for_rust_laravel::data::{PartyReference, RetryPolicy, Signal, TransitionOutcome};
use workflows_for_rust_laravel::enums::{InstanceStatus, SignalKind};
use workflows_for_rust_laravel::steps::{StepContext, StepOutcome, StepResult, StepType};
use workflows_for_rust_laravel::subjects::host;
use workflows_for_rust_laravel::workflows;

use common::{document, graph, node, published, r, user};

/// Reports what its context exposes, and the people its `parties` config names.
struct Probe;

#[async_trait]
impl StepType for Probe {
    fn key(&self) -> String {
        "acme.probe".to_owned()
    }

    fn label(&self) -> String {
        "Probe".to_owned()
    }

    fn config_schema(&self) -> Value {
        json!({"type": "object", "additionalProperties": true})
    }

    fn has_side_effects(&self) -> bool {
        false
    }

    async fn handle(&self, context: &StepContext) -> StepOutcome {
        let parties = PartyReference::list(context.config().get("parties"));
        let people = context.parties(&parties).await?;
        let field = context
            .field("subject.title")
            .await
            .ok()
            .map(|value| value.json().cloned());
        let resolved = context.resolve(&json!({"ref": "input.note"})).await.ok();
        let config = context.resolved_config().await.ok().map(Value::Object);
        let calendar = context.calendar(None).await.is_ok();
        let remembered = context.once("probe", || async { Ok(json!("done")) }).await?;
        let recalled = context.recall("probe").await.ok();
        let mut output = Map::new();
        output.insert(
            "people".into(),
            json!(people.iter().map(|person| person.id.clone()).collect::<Vec<_>>()),
        );
        output.insert("instance".into(), json!(context.instance().ulid));
        output.insert("run".into(), json!(context.step_run().node_id));
        output.insert("node".into(), json!(context.node().id));
        output.insert("nodes".into(), json!(context.graph().nodes.len()));
        output.insert("version".into(), json!(context.version().number));
        output.insert("definition".into(), json!(context.definition_key()));
        output.insert(
            "subject".into(),
            json!(context.subject().map(|subject| subject.reference().kind)),
        );
        output.insert("owner".into(), json!(context.owner().is_some()));
        output.insert("actor".into(), json!(format!("{:?}", context.actor().kind)));
        output.insert("input".into(), Value::Object(context.input().clone()));
        output.insert("trigger".into(), Value::Object(context.trigger().clone()));
        output.insert("start".into(), json!(context.output("start").is_some()));
        output.insert("field".into(), json!(field.flatten()));
        output.insert(
            "resolved".into(),
            json!(resolved.and_then(|value| value.json().cloned())),
        );
        output.insert("config".into(), config.unwrap_or(Value::Null));
        output.insert("key".into(), json!(!context.idempotency_key().is_empty()));
        output.insert("attempt".into(), json!(context.attempt()));
        output.insert("visit".into(), json!(context.visit()));
        output.insert("now".into(), json!(context.now().to_string()));
        output.insert("timezone".into(), json!(context.timezone()));
        output.insert("calendar".into(), json!(calendar));
        output.insert("default_calendar".into(), json!(context.default_calendar()));
        output.insert("simulating".into(), json!(context.simulating()));
        output.insert("signal".into(), json!(context.signal().is_some()));
        output.insert("once".into(), remembered);
        output.insert("recall".into(), json!(recalled));
        output.insert("scope".into(), json!(context.scope().timezone));
        Ok(StepResult::complete("next", output))
    }
}

/// The host's role directory: `reviewers` are users 1 and 2 (twice, to prove the dedupe).
struct Roles(Vec<i64>);

#[async_trait]
impl ResolvesRoles for Roles {
    async fn members(&self, _owner: Option<&ModelRef>, role: &str) -> laravel::Result<Vec<ModelRef>> {
        Ok(if role == "reviewers" {
            self.0
                .iter()
                .chain(self.0.iter())
                .map(|id| ModelRef::new("user", *id))
                .collect()
        } else {
            Vec::new()
        })
    }
}

fn app() -> Application {
    common::configure_with(common::provider().step(Arc::new(Probe))).create()
}

fn freeze(app: &Application) {
    app.travel_to("2026-11-04T10:00:00Z".parse::<Timestamp>().expect("instant"));
}

fn probe(parties: Value) -> Value {
    graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node(
                "probe",
                "acme.probe",
                json!({"parties": parties, "title": {"ref": "subject.title"}}),
            ),
            node("done", "end", json!([])),
        ],
        &[("start", "probe", None), ("probe", "done", None)],
        Value::Null,
    )
}

async fn run(
    parties: Value,
    by: Option<ModelRef>,
) -> laravel::Result<(InstanceStatus, Map<String, Value>, Option<String>)> {
    published("probe", probe(parties), None, Some("document")).await?;
    let mut doc = document(None).await?;
    let requester = user("Req").await?;
    laravel::model::update!(doc {
        title: Some("Contract".to_owned()),
        requester_id: Some(requester.id)
    })
    .await?;
    let mut input = Map::new();
    input.insert("note".into(), json!("hi"));
    let instance = workflows()
        .await
        .definition("probe", None)
        .start(Some(host(doc)))
        .input(input)
        .by(by)
        .dispatch()
        .await?
        .instance
        .expect("instance");
    let instance = workflows()
        .await
        .instances()
        .find(&instance.ulid)
        .await?
        .expect("instance");
    let run = workflows()
        .await
        .instances()
        .steps(&instance)
        .await?
        .into_iter()
        .find(|run| run.node_id == "probe")
        .expect("probe");
    Ok((instance.status, run.output_map(), instance.failure_code))
}

#[laravel::test(app = app)]
async fn a_host_step_reads_its_context(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let rita = user("Rita").await?;
    let (status, output, _) = run(json!([]), Some(r(&rita))).await?;
    assert_eq!(status, InstanceStatus::Completed);
    assert_eq!(output["run"], json!("probe"));
    assert_eq!(output["node"], json!("probe"));
    assert_eq!(output["nodes"], json!(3));
    assert_eq!(output["version"], json!(1));
    assert_eq!(output["definition"], json!("probe"));
    assert_eq!(output["subject"], json!("document"));
    assert_eq!(output["owner"], json!(false));
    assert_eq!(output["input"], json!({"note": "hi"}));
    assert_eq!(output["start"], json!(true));
    assert_eq!(output["field"], json!("Contract"));
    assert_eq!(output["resolved"], json!("hi"));
    assert_eq!(output["config"]["title"], json!("Contract"));
    assert_eq!(output["key"], json!(true));
    assert_eq!(output["attempt"], json!(1));
    assert_eq!(output["visit"], json!(1));
    assert_eq!(output["timezone"], json!("UTC"));
    assert_eq!(output["calendar"], json!(true));
    assert_eq!(output["simulating"], json!(false));
    assert_eq!(output["signal"], json!(false));
    assert_eq!(output["once"], json!("done"));
    assert_eq!(output["recall"], json!("done"));
    assert_eq!(output["scope"], json!("UTC"));
    Ok(())
}

#[laravel::test(app = app)]
async fn resolves_users_party_fields_the_starter_and_roles(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let rita = user("Rita").await?;
    let pia = user("Pia").await?;
    app.swap_as(Arc::new(Roles(vec![pia.id])) as Arc<dyn ResolvesRoles>);
    let (status, output, _) = run(
        json!([
            {"kind": "user", "id": rita.id},
            {"kind": "user", "id": rita.id.to_string()},
            {"kind": "field", "field": "subject.requester"},
            {"kind": "field", "field": "subject.title"},
            {"kind": "triggered_by"},
            {"kind": "role", "role": "reviewers"},
            {"kind": "role", "role": "nobody"},
            {"kind": "user", "id": 999_999},
        ]),
        Some(r(&rita)),
    )
    .await?;
    assert_eq!(status, InstanceStatus::Completed);
    let people: Vec<i64> = output["people"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .filter_map(Value::as_i64)
        .collect();
    // Rita once (user, user by string key and starter), the requester, Pia once from the role.
    assert_eq!(people.len(), 3, "{people:?}");
    assert_eq!(people[0], rita.id);
    assert!(people.contains(&pia.id));
    Ok(())
}

// The teams bridge resolves roles itself.
#[cfg(not(feature = "teams"))]
#[laravel::test(app = app)]
async fn fails_roles_unavailable_without_a_role_resolver(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let (status, _, code) = run(json!([{"kind": "role", "role": "reviewers"}]), None).await?;
    assert_eq!(status, InstanceStatus::Failed);
    assert_eq!(code.as_deref(), Some("roles_unavailable"));
    Ok(())
}

#[laravel::test(app = app)]
async fn skips_a_soft_deleted_user(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let mut gone = user("Gone").await?;
    laravel::model::update!(gone {
        deleted_at: Some(workflows_for_rust_laravel::time::now())
    })
    .await?;
    let (_, output, _) = run(json!([{"kind": "user", "id": gone.id}]), None).await?;
    assert_eq!(output["people"], json!([]));
    Ok(())
}

#[laravel::test(app = app)]
async fn reads_party_and_signal_payloads(app: Application) -> laravel::Result<()> {
    let _ = &app;
    assert_eq!(
        PartyReference::from_value(&json!({"kind": "user", "id": 5})),
        Some(PartyReference::User(json!(5)))
    );
    assert_eq!(
        PartyReference::from_value(&json!({"kind": "user", "id": "u-1"})),
        Some(PartyReference::User(json!("u-1")))
    );
    for malformed in [
        json!({"kind": "user", "id": ""}),
        json!({"kind": "user", "id": 1.5}),
        json!({"kind": "field", "field": ""}),
        json!({"kind": "role"}),
        json!({"kind": "alien"}),
        json!({"id": 1}),
    ] {
        assert_eq!(PartyReference::from_value(&malformed), None, "{malformed}");
    }
    let identities: Vec<String> = PartyReference::list(Some(&json!([
        {"kind": "user", "id": 5},
        {"kind": "field", "field": "subject.approver"},
        {"kind": "role", "role": "legal"},
        {"kind": "triggered_by"},
        "junk",
    ])))
    .iter()
    .map(PartyReference::identity)
    .collect();
    assert_eq!(
        identities,
        [
            "user|5||",
            "field||subject.approver|",
            "role|||legal",
            "triggered_by|||"
        ]
    );
    assert_eq!(
        PartyReference::list(None),
        [] as [workflows_for_rust_laravel::data::PartyReference; 0]
    );

    let signal = Signal::from_value(Some(&json!({
        "kind": "event", "key": "doc.signed", "payload": {"a": 1}, "outcome": "received", "wait_id": "7",
    })))
    .expect("signal");
    assert_eq!(signal.kind, SignalKind::Event);
    // `"7"` names a wait only where the ids are integers.
    assert_eq!(
        signal.wait_id.map(|id| id.to_string()),
        (workflows_for_rust_laravel::primary_key_type() == "bigint").then(|| "7".to_owned())
    );
    assert_eq!(Signal::from_value(Some(&json!({"kind": "nope"}))), None);
    assert_eq!(Signal::from_value(None), None);
    assert_eq!(Signal::new(SignalKind::Timer).key, None);

    let applied = TransitionOutcome::applied();
    assert!(applied.applied && applied.denied_code.is_none());
    let denied = TransitionOutcome::denied("guard", "No.", true, None);
    assert_eq!(denied.denied_code.as_deref(), Some("guard"));
    assert!(denied.retryable && !denied.applied);
    Ok(())
}

#[laravel::test(app = app)]
async fn overlays_a_graph_retry_block_on_the_base_policy(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let base = RetryPolicy::new(3, vec![10, 60], 0.0);
    let overlay = |block: Value| RetryPolicy::overlay(Some(&block), &base, 5);
    assert_eq!(
        overlay(json!({"max_attempts": 9})).map(|policy| policy.max_attempts),
        Some(5)
    );
    assert_eq!(
        overlay(json!({"backoff": [1, 2, 3]})).map(|policy| policy.backoff),
        Some(vec![1, 2, 3])
    );
    assert_eq!(
        overlay(json!({"backoff": []})).map(|policy| policy.backoff),
        Some(vec![10, 60])
    );
    assert_eq!(overlay(json!({"backoff": "x"})), None);
    assert_eq!(overlay(json!({"backoff": [-1]})), None);
    assert_eq!(overlay(json!({"max_attempts": 0})), None);
    assert_eq!(overlay(json!({"max_attempts": "two"})), None);
    assert_eq!(RetryPolicy::overlay(None, &base, 5), None);
    assert_eq!(base.delay_before(2), 10);
    assert_eq!(base.delay_before(9), 60);
    assert_eq!(RetryPolicy::new(2, Vec::new(), 0.0).delay_before(2), 0);
    assert_eq!(base.with_cap(1).max_attempts, 1);
    Ok(())
}

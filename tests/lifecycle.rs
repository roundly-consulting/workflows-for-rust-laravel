//! The lifecycle bridge, as the PHP twin's `Bridges/LifecycleTest`: the `transition` step, its
//! history reason and actor, validation, direct state writes and transition events.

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
// Fixture models of the test app.
#![allow(missing_docs)]
#![cfg(feature = "lifecycle")]

mod common;

use laravel::model::{Changes, Hooks, create, model};
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use lifecycle_for_rust_laravel::models::LifecycleTransition;
use lifecycle_for_rust_laravel::{
    Definition, LifecycleBuilder, LifecycleServiceProvider, LifecycleSubject, Lifecycles,
};
use package_toolkit_for_rust_laravel::database::SoftDeletable;
use serde_json::{Value, json};
use workflows_for_rust_laravel::enums::{FieldType, InstanceStatus, ValidationCode};
use workflows_for_rust_laravel::models::{WorkflowDefinition, WorkflowInstance};
use workflows_for_rust_laravel::subjects::{FieldDefinition, SubjectType, WorkflowSubject, host};
use workflows_for_rust_laravel::testing::{assert_completed_via, assert_failed_with};
use workflows_for_rust_laravel::workflows;

use common::{Company, company, graph, node, published, r};

/// A purchase request (the PHP bridge fixture) whose `state` runs a lifecycle.
#[model(hooks, morph = "purchase_request", table = "purchase_requests")]
pub struct PurchaseRequest {
    pub id: i64,
    pub company_id: Option<i64>,
    pub title: Option<String>,
    pub state: Option<String>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

impl SoftDeletable for PurchaseRequest {}

impl WorkflowSubject for PurchaseRequest {
    fn workflow_type() -> SubjectType {
        SubjectType::new("purchase_request")
            .label("Purchase request")
            .owned_by("company_id", "company")
            .field(
                FieldDefinition::new("title", FieldType::String)
                    .label("Title")
                    .writable(),
            )
            .field(
                FieldDefinition::new("state", FieldType::String)
                    .label("State")
                    .writable(),
            )
    }
}

/// The same table, with `title` reading the state column (C-96).
#[model(hooks, morph = "sneaky_request", table = "purchase_requests")]
pub struct SneakyRequest {
    pub id: i64,
    pub company_id: Option<i64>,
    pub title: Option<String>,
    pub state: Option<String>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

impl SoftDeletable for SneakyRequest {}

impl WorkflowSubject for SneakyRequest {
    fn workflow_type() -> SubjectType {
        SubjectType::new("sneaky_request")
            .owned_by("company_id", "company")
            .field(
                FieldDefinition::new("title", FieldType::String)
                    .label("Title")
                    .writable(),
            )
    }
}

/// `SneakyRequest` re-registered by the host so `title` reads the state column.
#[model(hooks, morph = "sneaky_request", table = "purchase_requests")]
pub struct RemappedRequest {
    pub id: i64,
    pub company_id: Option<i64>,
    pub title: Option<String>,
    pub state: Option<String>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

impl SoftDeletable for RemappedRequest {}

impl WorkflowSubject for RemappedRequest {
    fn workflow_type() -> SubjectType {
        SubjectType::new("sneaky_request")
            .owned_by("company_id", "company")
            .field(
                FieldDefinition::new("title", FieldType::String)
                    .label("Title")
                    .path("state")
                    .writable(),
            )
    }

    #[allow(clippy::unused_async_trait_impl)] // the trait method is async
    async fn workflow_can(
        &self,
        _user: Option<&package_toolkit_for_rust_laravel::reference::ModelRef>,
        _ability: &str,
    ) -> bool {
        true
    }
}

impl LifecycleSubject for RemappedRequest {
    fn lifecycles(lifecycles: &mut Lifecycles) {
        lifecycles.attach("state", &RequestState);
    }
}

impl Hooks for RemappedRequest {
    async fn updating(&mut self, changes: &Changes<Self>) -> laravel::Result<()> {
        self.guard_state_writes(changes).await
    }
}

struct RequestState;

impl Definition for RequestState {
    fn define(&self, lifecycle: &mut LifecycleBuilder) {
        lifecycle
            .states(["draft", "approved", "rejected"])
            .initial("draft")
            .terminal(["approved", "rejected"]);
        lifecycle
            .transition("approve")
            .from(["draft"])
            .to("approved")
            .allow_system();
        lifecycle
            .transition("reject")
            .from(["draft"])
            .to("rejected")
            .allow_system();
    }
}

impl LifecycleSubject for PurchaseRequest {
    fn lifecycles(lifecycles: &mut Lifecycles) {
        lifecycles.attach("state", &RequestState);
    }
}

impl Hooks for PurchaseRequest {
    async fn updating(&mut self, changes: &Changes<Self>) -> laravel::Result<()> {
        self.guard_state_writes(changes).await
    }
}

impl Hooks for SneakyRequest {}

fn subjects() -> workflows_for_rust_laravel::WorkflowsServiceProvider {
    common::provider()
        .subject::<PurchaseRequest>()
        .subject::<SneakyRequest>()
}

fn builder(envs: &[(&'static str, &'static str)]) -> laravel::foundation::ApplicationBuilder {
    with_lifecycle(common::configure_with(subjects()), envs)
}

fn with_lifecycle(
    builder: laravel::foundation::ApplicationBuilder,
    envs: &[(&'static str, &'static str)],
) -> laravel::foundation::ApplicationBuilder {
    builder.with_envs(envs.iter().copied()).with_providers(|providers| {
        providers.add(
            LifecycleServiceProvider::new()
                .subject::<PurchaseRequest>()
                .subject::<RemappedRequest>(),
        );
    })
}

fn create() -> Application {
    builder(&[]).create()
}

fn short_reasons() -> Application {
    builder(&[("LIFECYCLE_HISTORY_REASON_MAX_LENGTH", "10")]).create()
}

fn emitting() -> Application {
    builder(&[("WORKFLOWS_LIFECYCLE_EMIT_TRANSITIONS", "on")]).create()
}

fn emitting_without_definitions() -> Application {
    with_lifecycle(
        common::configure_for_ddl("emitting_without_definitions", subjects()),
        &[("WORKFLOWS_LIFECYCLE_EMIT_TRANSITIONS", "on")],
    )
    .create()
}

fn freeze(app: &Application) {
    app.travel_to("2026-11-02T09:00:00Z".parse::<Timestamp>().expect("instant"));
}

fn transition(name: &str, extra: Value) -> Value {
    let mut config = json!({"transition": name});
    if let (Some(config), Value::Object(extra)) = (config.as_object_mut(), extra) {
        config.extend(extra);
    }
    graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node("go", "transition", config),
            node("done", "end", json!([])),
        ],
        &[("start", "go", None), ("go", "done", Some("transitioned"))],
        Value::Null,
    )
}

async fn purchase(team: &Company) -> laravel::Result<PurchaseRequest> {
    create!(PurchaseRequest {
        company_id: Some(team.id),
        title: Some("Laptops".to_owned()),
        state: Some("draft".to_owned())
    })
    .await
}

async fn start(
    key: &str,
    request: &PurchaseRequest,
    team: &Company,
    by: Option<&common::User>,
) -> laravel::Result<WorkflowInstance> {
    workflows()
        .await
        .definition(key, Some(r(team)))
        .start(Some(host(request.clone())))
        .by(by.map(r))
        .dispatch()
        .await?
        .instance
        .ok_or_else(|| laravel::Error::msg("not started"))
}

async fn last_transition() -> laravel::Result<LifecycleTransition> {
    LifecycleTransition::query()
        .order_by(LifecycleTransition::id.desc())
        .first()
        .await?
        .ok_or_else(|| laravel::Error::msg("no history"))
}

async fn state_of(request: &PurchaseRequest) -> laravel::Result<Option<String>> {
    Ok(PurchaseRequest::query()
        .filter(PurchaseRequest::id.eq(request.id))
        .first()
        .await?
        .and_then(|request| request.state))
}

#[laravel::test(app = create)]
async fn applies_a_transition_as_the_system_and_names_the_instance(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let team = company("Acme").await?;
    published(
        "go",
        transition("approve", json!({})),
        Some(r(&team)),
        Some("purchase_request"),
    )
    .await?;
    let request = purchase(&team).await?;
    let instance = start("go", &request, &team, None).await?;
    assert_completed_via(&instance, &["start", "go", "done"]).await;
    assert_eq!(state_of(&request).await?.as_deref(), Some("approved"));
    let history = last_transition().await?;
    assert_eq!(history.reason, Some(format!("workflow go v1 #{}", instance.ulid)));
    assert!(history.is_system);
    Ok(())
}

#[laravel::test(app = short_reasons)]
async fn truncates_the_history_reason_safely(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let team = company("Acme").await?;
    published(
        "long",
        transition("approve", json!({"reason": "r".repeat(400)})),
        Some(r(&team)),
        Some("purchase_request"),
    )
    .await?;
    start("long", &purchase(&team).await?, &team, None).await?;
    assert_eq!(
        last_transition().await?.reason.map(|reason| reason.chars().count()),
        Some(10)
    );
    Ok(())
}

#[laravel::test(app = create)]
async fn validates_that_the_transition_exists_and_refuses_set_field_on_the_state_column(
    app: Application,
) -> laravel::Result<()> {
    freeze(&app);
    let team = company("Acme").await?;
    let versions = workflows().await.versions();
    let unknown = versions
        .validate(
            transition("teleport", json!({})),
            Some("purchase_request".into()),
            Some(r(&team)),
        )
        .await?;
    assert!(unknown.has(ValidationCode::UnknownTransition, Some("go")));
    let state = versions
        .validate(
            graph(
                vec![
                    node("start", "trigger", json!({"trigger": "manual"})),
                    node(
                        "set",
                        "set_field",
                        json!({"field": "subject.state", "value": "approved"}),
                    ),
                    node("done", "end", json!([])),
                ],
                &[("start", "set", None), ("set", "done", None)],
                Value::Null,
            ),
            Some("purchase_request".into()),
            Some(r(&team)),
        )
        .await?;
    assert!(state.has(ValidationCode::FieldNotWritable, Some("set")));
    Ok(())
}

#[laravel::test(app = create)]
async fn fails_a_direct_write_to_a_lifecycle_state_column(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let team = company("Acme").await?;
    published(
        "set",
        graph(
            vec![
                node("start", "trigger", json!({"trigger": "manual"})),
                node("set", "set_field", json!({"field": "subject.title", "value": "x"})),
                node("done", "end", json!([])),
            ],
            &[("start", "set", None), ("set", "done", None)],
            Value::Null,
        ),
        Some(r(&team)),
        Some("sneaky_request"),
    )
    .await?;
    // The host re-registers the type so `title` reads the state column.
    workflows().await.subjects().register::<RemappedRequest>().await;
    let request = create!(RemappedRequest {
        company_id: Some(team.id),
        title: Some("Laptops".to_owned()),
        state: Some("draft".to_owned())
    })
    .await?;
    let instance = workflows()
        .await
        .definition("set", Some(r(&team)))
        .start(Some(host(request)))
        .dispatch()
        .await?
        .instance
        .ok_or_else(|| laravel::Error::msg("not started"))?;
    assert_failed_with(&instance, "field_write_refused", None).await;
    Ok(())
}

#[laravel::test(app = create)]
async fn runs_a_transition_on_behalf_of_the_triggering_user(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let team = company("Acme").await?;
    let rita = common::user("Rita").await?;
    let mut flow = transition("approve", json!({}));
    flow["settings"] = json!({"actor": "on_behalf_of"});
    published("go", flow, Some(r(&team)), Some("purchase_request")).await?;
    let instance = start("go", &purchase(&team).await?, &team, Some(&rita)).await?;
    assert_completed_via(&instance, &["start", "go", "done"]).await;
    assert_eq!(last_transition().await?.actor_id, Some(rita.id));
    Ok(())
}

async fn after_instances() -> laravel::Result<Vec<WorkflowInstance>> {
    let Some(after) = WorkflowDefinition::query()
        .filter(WorkflowDefinition::key.eq("after"))
        .first()
        .await?
    else {
        return Ok(Vec::new());
    };
    WorkflowInstance::query()
        .filter(WorkflowInstance::definition_id.eq(after.id))
        .get()
        .await
}

async fn transition_then_listen(team: &Company) -> laravel::Result<PurchaseRequest> {
    published(
        "go",
        transition("approve", json!({})),
        Some(r(team)),
        Some("purchase_request"),
    )
    .await?;
    let request = purchase(team).await?;
    published(
        "after",
        graph(
            vec![
                node(
                    "start",
                    "trigger",
                    json!({"trigger": "event", "event": "lifecycle.state.approve"}),
                ),
                node("done", "end", json!([])),
            ],
            &[("start", "done", None)],
            Value::Null,
        ),
        Some(r(team)),
        Some("purchase_request"),
    )
    .await?;
    start("go", &request, team, None).await?;
    Ok(request)
}

#[laravel::test(app = emitting)]
async fn emits_transition_event_keys_when_enabled(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let team = company("Acme").await?;
    let request = transition_then_listen(&team).await?;
    assert_eq!(last_transition().await?.lifecycle, "state");
    let after = after_instances().await?;
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].status, InstanceStatus::Completed);
    assert_eq!(
        after[0].trigger_payload.clone().unwrap_or_default()["trigger"]["payload"]["to"],
        json!("approved")
    );
    assert_eq!(after[0].subject_id, Some(request.id));
    Ok(())
}

#[laravel::test(app = create)]
async fn stays_silent_by_default(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let team = company("Acme").await?;
    transition_then_listen(&team).await?;
    assert!(after_instances().await?.is_empty());
    Ok(())
}

/// A9: a workflow emit failing after the transition committed is reported; the host's
/// transition still succeeds.
#[laravel::test(app = emitting_without_definitions)]
async fn a_failing_emit_never_fails_a_committed_transition(app: Application) -> laravel::Result<()> {
    common::fresh_for_ddl(&app).await;
    freeze(&app);
    let team = company("Acme").await?;
    let request = purchase(&team).await?;
    laravel::db::query!("ALTER TABLE workflow_definitions RENAME TO workflow_definitions_gone")
        .unprepared()
        .await?;
    let applied = lifecycle_for_rust_laravel::LifecycleHandle::new(r(&request))
        .apply("approve")
        .await;
    laravel::db::query!("ALTER TABLE workflow_definitions_gone RENAME TO workflow_definitions")
        .unprepared()
        .await?;
    assert!(applied.is_ok(), "{applied:?}");
    assert_eq!(last_transition().await?.lifecycle, "state");
    Ok(())
}

/// A lifecycle model workflows does not know (B19).
#[model(hooks, morph = "loose_request", table = "purchase_requests")]
pub struct LooseRequest {
    pub id: i64,
    pub company_id: Option<i64>,
    pub title: Option<String>,
    pub state: Option<String>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

impl SoftDeletable for LooseRequest {}

impl LifecycleSubject for LooseRequest {
    fn lifecycles(lifecycles: &mut Lifecycles) {
        lifecycles.attach("state", &RequestState);
    }
}

impl Hooks for LooseRequest {
    async fn updating(&mut self, changes: &Changes<Self>) -> laravel::Result<()> {
        self.guard_state_writes(changes).await
    }
}

fn emitting_loose() -> Application {
    common::configure_with(common::provider().subject::<PurchaseRequest>())
        .with_envs([("WORKFLOWS_LIFECYCLE_EMIT_TRANSITIONS", "on")])
        .with_providers(|providers| {
            providers.add(LifecycleServiceProvider::new().subject::<LooseRequest>());
        })
        .create()
}

/// B19: a transition of a model workflows cannot load emits nothing, rather than a subject-less
/// event that subject-less definitions would take.
#[laravel::test(app = emitting_loose)]
async fn a_transition_of_an_unknown_model_emits_nothing(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published(
        "after",
        graph(
            vec![
                node(
                    "start",
                    "trigger",
                    json!({"trigger": "event", "event": "lifecycle.state.approve"}),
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
    let loose = create!(LooseRequest {
        title: Some("Loose".to_owned()),
        state: Some("draft".to_owned())
    })
    .await?;
    lifecycle_for_rust_laravel::LifecycleHandle::new(r(&loose))
        .apply("approve")
        .await
        .map_err(laravel::Error::from)?;
    assert!(after_instances().await?.is_empty());
    Ok(())
}

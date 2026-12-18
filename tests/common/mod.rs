//! Host fixtures, mirroring the PHP twin's test app: a `Company` owner, a company-owned
//! `Document` subject, `User`s and the `acme.*` step types; plus the test application.

#![allow(dead_code)]
// Fixture builders take JSON by value, as `json!` literals read best at the call site.
#![allow(clippy::needless_pass_by_value)]

pub mod steps;

use std::sync::Arc;

use laravel::foundation::ApplicationBuilder;
use laravel::model::{create, model};
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::database::SoftDeletable;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value, json};
use workflows_for_rust_laravel::enums::FieldType;
use workflows_for_rust_laravel::models::{WorkflowDefinition, WorkflowInstance};
use workflows_for_rust_laravel::subjects::{FieldDefinition, SubjectType, WorkflowSubject, WorkflowUser, host};
use workflows_for_rust_laravel::values::Resolved;
use workflows_for_rust_laravel::{WorkflowsServiceProvider, workflows};

laravel::db::migrations!(fn fixture_migrations = "tests/migrations");

pub const DIR: &str = env!("CARGO_MANIFEST_DIR");

/// The host gate (the PHP `FixtureServiceProvider::$allow`): it denies every ability on a
/// document titled `Forbidden`.
pub const FORBIDDEN: &str = "Forbidden";

#[model(morph = "company")]
pub struct Company {
    pub id: i64,
    pub name: String,
    pub plan: Option<String>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
    pub deleted_at: Option<Timestamp>,
}

impl SoftDeletable for Company {
    const DELETED_AT: Option<&'static str> = Some("deleted_at");
}

impl WorkflowSubject for Company {
    fn workflow_type() -> SubjectType {
        SubjectType::new("company")
            .label("Company")
            .owner_type()
            .field(FieldDefinition::new("plan", FieldType::String).label("Plan"))
    }
}

#[model(morph = "user")]
pub struct User {
    pub id: i64,
    pub name: String,
    pub email: Option<String>,
    pub company_id: Option<i64>,
    pub manager_id: Option<i64>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
    pub deleted_at: Option<Timestamp>,
}

impl SoftDeletable for User {
    const DELETED_AT: Option<&'static str> = Some("deleted_at");
}

impl WorkflowUser for User {}

#[model(morph = "document")]
pub struct Document {
    pub id: i64,
    pub company_id: Option<i64>,
    pub title: Option<String>,
    pub amount: Option<f64>,
    pub priority: Option<String>,
    pub department: Option<String>,
    pub secret: Option<String>,
    pub urgent: Option<bool>,
    pub due_on: Option<Timestamp>,
    pub requester_id: Option<i64>,
    pub approver_id: Option<i64>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
    pub deleted_at: Option<Timestamp>,
}

impl SoftDeletable for Document {
    const DELETED_AT: Option<&'static str> = Some("deleted_at");
}

impl WorkflowSubject for Document {
    fn workflow_type() -> SubjectType {
        SubjectType::new("document")
            .label("Document")
            .owned_by("company_id", "company")
            .field(
                FieldDefinition::new("title", FieldType::String)
                    .label("Title")
                    .writable(),
            )
            .field(FieldDefinition::new("amount", FieldType::Decimal).label("Amount"))
            .field(
                FieldDefinition::new("priority", FieldType::String)
                    .label("Priority")
                    .writable(),
            )
            .field(
                FieldDefinition::new("department", FieldType::Enum)
                    .label("Department")
                    .options(["legal", "finance", "sales"]),
            )
            .field(FieldDefinition::new("urgent", FieldType::Boolean).label("Urgent"))
            .field(FieldDefinition::new("due_on", FieldType::Date).label("Due on"))
            .field(FieldDefinition::new("requester", FieldType::Party).label("Requester"))
            .field(FieldDefinition::new("approver", FieldType::Party).label("Approver"))
            .field(
                FieldDefinition::new("approver_manager", FieldType::Party)
                    .label("Approver's manager")
                    .path("approver.manager"),
            )
    }

    async fn workflow_field(&self, field: &FieldDefinition) -> laravel::Result<Resolved> {
        let user = |id: Option<i64>| id.map_or(Resolved::Null, |id| Resolved::Model(ModelRef::new("user", id)));
        Ok(match field.name.as_str() {
            "requester" => user(self.requester_id),
            "approver" => user(self.approver_id),
            "approver_manager" => {
                let Some(approver) = self.approver_id else {
                    return Ok(Resolved::Null);
                };
                let manager = User::query()
                    .filter(User::id.eq(approver))
                    .first()
                    .await?
                    .and_then(|user| user.manager_id);
                user(manager)
            }
            _ => {
                let attributes = serde_json::to_value(self).map_err(laravel::Error::from)?;
                Resolved::Json(attributes.get(field.attribute()).cloned().unwrap_or(Value::Null))
            }
        })
    }

    #[allow(clippy::unused_async_trait_impl)] // the trait method is async
    async fn workflow_can(&self, _user: Option<&ModelRef>, _ability: &str) -> bool {
        self.title.as_deref() != Some(FORBIDDEN)
    }
}

pub fn on_sqlite() -> bool {
    std::env::var("DB_CONNECTION").map_or(true, |connection| connection == "sqlite")
}

pub fn provider() -> WorkflowsServiceProvider {
    WorkflowsServiceProvider::new()
        .subject::<Document>()
        .subject::<Company>()
        .users::<User>()
        .step(Arc::new(steps::SpyStep))
        .step(Arc::new(steps::ReviewStep))
        .step(Arc::new(steps::CreateTaskStep))
}

pub fn on_mysql() -> bool {
    std::env::var("DB_CONNECTION").is_ok_and(|connection| connection == "mysql")
}

pub fn configure_with(provider: WorkflowsServiceProvider) -> ApplicationBuilder {
    base(provider).refresh_database()
}

/// The test application on a database of its own (`workflows_<name>`) without the per-test
/// transaction, for a test that runs DDL: MySQL commits the test's transaction (and its
/// savepoints) at the first DDL statement. Start the test with [`fresh_for_ddl`]. The other
/// drivers keep [`configure_with`]'s per-test transaction.
pub fn configure_for_ddl(name: &str, provider: WorkflowsServiceProvider) -> ApplicationBuilder {
    if !on_mysql() {
        return configure_with(provider);
    }
    let url = std::env::var("DATABASE_URL").unwrap_or_default();
    let url = match url.rfind('/') {
        Some(slash) => format!("{}/workflows_{name}", &url[..slash]),
        None => url,
    };
    base(provider).with_envs([("DATABASE_URL", url)])
}

/// [`configure_for_ddl`] with the default provider, created.
pub fn create_for_ddl(name: &str) -> Application {
    configure_for_ddl(name, provider()).create()
}

/// A clean schema for a [`configure_for_ddl`] test on MySQL (a no-op elsewhere).
pub async fn fresh_for_ddl(app: &Application) {
    if on_mysql() {
        app.command("migrate:fresh --force").await.assert_successful();
    }
}

fn base(provider: WorkflowsServiceProvider) -> ApplicationBuilder {
    testing_for_rust_laravel::app::configure(DIR, provider)
        .with_envs([
            (
                "DB_CONNECTION",
                std::env::var("DB_CONNECTION").unwrap_or_else(|_| "sqlite".to_owned()),
            ),
            (
                "DATABASE_URL",
                std::env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite::memory:".to_owned()),
            ),
            ("APP_TIMEZONE", "UTC".to_owned()),
            ("WORKFLOWS_QUEUE_ENABLED", "off".to_owned()),
            // The id type this build stores (the `uuid-ids` / `ulid-ids` runs).
            (
                "WORKFLOWS_PRIMARY_KEY_TYPE",
                workflows_for_rust_laravel::primary_key_type().to_owned(),
            ),
        ])
        .with_migrations(fixture_migrations())
}

pub fn configure() -> ApplicationBuilder {
    configure_with(provider())
}

pub fn create() -> Application {
    configure().create()
}

/// The test app with extra `WORKFLOWS_*` settings.
pub fn create_with(envs: &[(&str, &str)]) -> Application {
    configure()
        .with_envs(envs.iter().map(|(key, value)| ((*key).to_owned(), (*value).to_owned())))
        .create()
}

pub fn r<M: laravel::model::Model<Key = i64>>(model: &M) -> ModelRef {
    ModelRef::new(M::META.morph, *M::META.key.get(model))
}

pub fn node(id: &str, kind: &str, config: Value) -> Value {
    json!({"id": id, "type": kind, "config": config})
}

pub fn node_with(id: &str, kind: &str, config: Value, extra: Value) -> Value {
    let mut node = node(id, kind, config);
    if let (Some(node), Value::Object(extra)) = (node.as_object_mut(), extra) {
        node.extend(extra);
    }
    node
}

pub fn graph(nodes: Vec<Value>, edges: &[(&str, &str, Option<&str>)], settings: Value) -> Value {
    let edges: Vec<Value> = edges
        .iter()
        .map(|(from, to, outcome)| match outcome {
            Some(outcome) => json!({"from": from, "to": to, "outcome": outcome}),
            None => json!({"from": from, "to": to}),
        })
        .collect();
    let settings = if settings.is_null() { json!([]) } else { settings };
    json!({"schema": "roundly.workflows.graph/v1", "settings": settings, "nodes": nodes, "edges": edges})
}

/// Create, edit and publish a definition.
pub async fn published(
    key: &str,
    graph: Value,
    owner: Option<ModelRef>,
    subject_type: Option<&str>,
) -> laravel::Result<WorkflowDefinition> {
    let workflows = workflows().await;
    let mut name = key.to_owned();
    if let Some(first) = name.get_mut(0..1) {
        first.make_ascii_uppercase();
    }
    workflows
        .definitions()
        .create(key, name, subject_type.map(str::to_owned), owner.clone())
        .await?;
    workflows.definition(key, owner.clone()).edit(graph, None).await?;
    workflows.definition(key, owner.clone()).publish(None).await?;
    Ok(workflows.definition(key, owner).model().await?)
}

pub async fn company(name: &str) -> laravel::Result<Company> {
    create!(Company { name: name }).await
}

pub async fn document(company: Option<&Company>) -> laravel::Result<Document> {
    let company_id = company.map(|company| company.id);
    create!(Document {
        company_id: company_id,
        title: Some("Doc".to_owned())
    })
    .await
}

pub async fn user(name: &str) -> laravel::Result<User> {
    create!(User { name: name }).await
}

/// A graph with owner-specific values (the PHP `reviewGraph`).
pub fn review_graph(reviewer: i64) -> Value {
    graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node("task", "acme.create_task", json!({"title": "Prepare"})),
            node("review", "acme.review", json!({"reviewer": reviewer, "after": "task"})),
            node(
                "check",
                "condition",
                json!({"when": {"field": "steps.task.output.task_id", "op": "gt", "value": 0}}),
            ),
            node(
                "child",
                "start_workflow",
                json!({"definition": "helper", "wait": false}),
            ),
            node(
                "later",
                "delay",
                json!({"for": {"amount": 1, "unit": "business_days", "calendar": "weekdays"}}),
            ),
            node("done", "end", json!([])),
        ],
        &[
            ("start", "task", None),
            ("task", "review", None),
            ("review", "check", Some("approved")),
            ("review", "done", Some("rejected")),
            ("review", "done", Some("expired")),
            ("check", "child", Some("true")),
            ("check", "done", Some("false")),
            ("child", "later", Some("started")),
            ("later", "done", None),
        ],
        Value::Null,
    )
}

/// A manual flow waiting on `doc.signed` (a 2-day timeout) with one escalation after a day
/// (the PHP `escalatingWait`); publishes the `chase` workflow it escalates to.
pub async fn escalating_wait() -> laravel::Result<Value> {
    published(
        "chase",
        graph(
            vec![
                node("start", "trigger", json!({"trigger": "manual"})),
                node("done", "end", json!([])),
            ],
            &[("start", "done", None)],
            Value::Null,
        ),
        None,
        None,
    )
    .await?;
    Ok(graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node_with(
                "wait",
                "wait",
                json!({"event": "doc.signed", "timeout": "P2D"}),
                json!({"escalations": [{"after": "P1D", "actions": [{"type": "start_workflow", "definition": "chase"}]}]}),
            ),
            node("done", "end", json!([])),
        ],
        &[
            ("start", "wait", None),
            ("wait", "done", Some("received")),
            ("wait", "done", Some("timed_out")),
        ],
        Value::Null,
    ))
}

/// A simple manual flow: start → end.
pub fn simple() -> Value {
    graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node("done", "end", json!([])),
        ],
        &[("start", "done", None)],
        Value::Null,
    )
}

/// Starts `key` on `subject`.
pub async fn start(key: &str, subject: &Document) -> laravel::Result<WorkflowInstance> {
    let result = workflows()
        .await
        .definition(key, None)
        .start(Some(host(subject.clone())))
        .dispatch()
        .await?;
    result
        .instance
        .ok_or_else(|| laravel::Error::msg(format!("no instance: {:?} {:?}", result.skipped, result.refused)))
}

/// Starts `owner`'s `key` on `subject`.
pub async fn start_owned(key: &str, subject: &Document, owner: &Company) -> laravel::Result<WorkflowInstance> {
    let result = workflows()
        .await
        .definition(key, Some(r(owner)))
        .start(Some(host(subject.clone())))
        .dispatch()
        .await?;
    result
        .instance
        .ok_or_else(|| laravel::Error::msg(format!("no instance: {:?} {:?}", result.skipped, result.refused)))
}

/// The golden at `name`.
pub fn golden(name: &str) -> Value {
    let text = std::fs::read_to_string(format!("{DIR}/tests/goldens/contract/{name}")).unwrap_or_default();
    serde_json::from_str(&text).unwrap_or(Value::Null)
}

/// An empty JSON object.
pub fn map() -> Map<String, Value> {
    Map::new()
}

#[cfg(feature = "approvals")]
impl approvals_for_rust_laravel::GivesApprovals for User {}

#[cfg(feature = "approvals")]
impl approvals_for_rust_laravel::HasApprovals for Document {}

/// The test app with the approvals bridge booted.
#[cfg(feature = "approvals")]
pub fn create_with_approvals() -> Application {
    with_approvals(configure())
}

/// [`create_with_approvals`] on a database of its own on MySQL ([`configure_for_ddl`]).
#[cfg(feature = "approvals")]
pub fn create_with_approvals_for_ddl(name: &str) -> Application {
    with_approvals(configure_for_ddl(name, provider()))
}

#[cfg(feature = "approvals")]
fn with_approvals(builder: ApplicationBuilder) -> Application {
    builder
        .with_providers(|providers| {
            providers.add(
                approvals_for_rust_laravel::ApprovalsServiceProvider::new()
                    .approver::<User>()
                    .approvable::<Document>(),
            );
        })
        .create()
}

#[cfg(feature = "notifications")]
impl notifications_for_rust_laravel::NotificationModel for User {}

#[cfg(feature = "notifications")]
impl notifications_for_rust_laravel::NotificationModel for Document {}

//! The key-type builds, the PHP twin's four key settings: users (`WORKFLOWS_KEY_TYPE`, the
//! `uuid-keys` / `ulid-keys` feature), owners (`WORKFLOWS_OWNER_KEY_TYPE`, `uuid-owner-keys` /
//! `ulid-owner-keys`), subjects (`WORKFLOWS_SUBJECT_KEY_TYPE`, `uuid-subject-keys` /
//! `ulid-subject-keys`) and the package's own ids (`WORKFLOWS_PRIMARY_KEY_TYPE`, `uuid-ids` /
//! `ulid-ids`), each alone or together:
//! `cargo test --features sqlite,uuid-keys,uuid-ids --test string_keys`.

#![cfg(any(
    feature = "uuid-keys",
    feature = "ulid-keys",
    feature = "uuid-owner-keys",
    feature = "ulid-owner-keys",
    feature = "uuid-subject-keys",
    feature = "ulid-subject-keys",
    feature = "uuid-ids",
    feature = "ulid-ids"
))]
#![allow(missing_docs, clippy::too_many_lines, clippy::needless_pass_by_value)]

use laravel::foundation::ApplicationBuilder;
use laravel::model::{create, model};
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Value, json};
use workflows_for_rust_laravel::enums::{FieldType, InstanceStatus};
use workflows_for_rust_laravel::models::{WorkflowDefinition, WorkflowDryRun, WorkflowInstance};
use workflows_for_rust_laravel::subjects::{FieldDefinition, SubjectType, WorkflowSubject, WorkflowUser, host};
use workflows_for_rust_laravel::{
    ModelRef, OwnerKey, RefKey, SubjectKey, UserKey, WorkflowId, WorkflowKey, WorkflowsError, WorkflowsServiceProvider,
    key_type, owner_key_type, primary_key_type, subject_key_type, workflows,
};

laravel::db::migrations!(fn string_migrations = "tests/string_migrations");

/// A user keyed by this build's user key type.
#[model(table = "key_members", morph = "key_member")]
pub struct Member {
    pub id: UserKey,
    pub name: String,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

impl WorkflowUser for Member {}

/// An owner keyed by this build's owner key type.
#[model(table = "key_tenants", morph = "key_tenant")]
pub struct Tenant {
    pub id: OwnerKey,
    pub name: String,
    pub plan: Option<String>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

impl WorkflowSubject for Tenant {
    fn workflow_type() -> SubjectType {
        SubjectType::new("tenant")
            .owner_type()
            .field(FieldDefinition::new("plan", FieldType::String))
    }
}

/// A tenant-owned subject keyed by this build's subject key type.
#[model(table = "key_tickets", morph = "key_ticket")]
pub struct Ticket {
    pub id: SubjectKey,
    pub tenant_id: Option<OwnerKey>,
    pub assignee_id: Option<UserKey>,
    pub title: Option<String>,
    pub urgent: Option<bool>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
    pub deleted_at: Option<Timestamp>,
}

impl WorkflowSubject for Ticket {
    const DELETED_AT: Option<&'static str> = Some("deleted_at");

    fn workflow_type() -> SubjectType {
        SubjectType::new("ticket")
            .owned_by("tenant_id", "key_tenant")
            .field(FieldDefinition::new("title", FieldType::String).writable())
            .field(FieldDefinition::new("urgent", FieldType::Boolean))
    }

    fn workflow_can(&self, user: Option<&ModelRef>, _ability: &str) -> impl Future<Output = bool> + Send {
        // Checked against the starter, by its typed key.
        let allowed = user.is_none_or(|user| UserKey::from_ref(&user.id).is_some());
        async move { allowed }
    }
}

/// A key type no subject of this build has.
#[cfg(not(any(
    feature = "uuid-keys",
    feature = "ulid-keys",
    feature = "uuid-subject-keys",
    feature = "ulid-subject-keys"
)))]
type Stranger = laravel::str::Uuid;
/// A key type no subject of this build has.
#[cfg(any(
    feature = "uuid-keys",
    feature = "ulid-keys",
    feature = "uuid-subject-keys",
    feature = "ulid-subject-keys"
))]
type Stranger = i64;

/// A subject keyed by another type than the build's subjects: its registration is refused.
#[model(table = "key_strangers", morph = "key_stranger")]
pub struct Outsider {
    pub id: Stranger,
}

impl WorkflowSubject for Outsider {
    fn workflow_type() -> SubjectType {
        SubjectType::new("outsider")
    }
}

/// A key type a setting holding `compiled` doesn't store.
fn other(compiled: &str) -> &'static str {
    if compiled == "bigint" { "uuid" } else { "bigint" }
}

/// A reference whose key no `role` column of this build can hold.
fn foreign(kind: &str, compiled: &str) -> ModelRef {
    match compiled {
        "bigint" => ModelRef::new(kind, "0193b6a2-6f1e-7c3a-9d2b-4c5e6f708192"),
        _ => ModelRef::new(kind, 5_i64),
    }
}

/// The approvals bridge keeps approvers and approvables in one key type: a build whose subjects
/// and users differ can't boot it.
fn split_approvals() -> bool {
    cfg!(feature = "approvals") && subject_key_type() != key_type()
}

fn provider() -> WorkflowsServiceProvider {
    WorkflowsServiceProvider::new()
        .subject::<Tenant>()
        .subject::<Ticket>()
        .users::<Member>()
}

fn configure(provider: WorkflowsServiceProvider, extra: &[(&str, &str)]) -> ApplicationBuilder {
    let mut envs: Vec<(String, String)> = vec![
        (
            "DB_CONNECTION".to_owned(),
            std::env::var("DB_CONNECTION").unwrap_or_else(|_| "sqlite".to_owned()),
        ),
        (
            "DATABASE_URL".to_owned(),
            std::env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite::memory:".to_owned()),
        ),
        ("APP_TIMEZONE".to_owned(), "UTC".to_owned()),
        ("WORKFLOWS_QUEUE_ENABLED".to_owned(), "off".to_owned()),
        ("WORKFLOWS_DRY_RUN_LOG".to_owned(), "on".to_owned()),
        ("WORKFLOWS_KEY_TYPE".to_owned(), key_type().to_owned()),
        ("WORKFLOWS_OWNER_KEY_TYPE".to_owned(), owner_key_type().to_owned()),
        ("WORKFLOWS_SUBJECT_KEY_TYPE".to_owned(), subject_key_type().to_owned()),
        ("WORKFLOWS_PRIMARY_KEY_TYPE".to_owned(), primary_key_type().to_owned()),
    ];
    envs.extend(
        extra
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned())),
    );
    testing_for_rust_laravel::app::configure(env!("CARGO_MANIFEST_DIR"), provider)
        .with_envs(envs)
        .with_migrations(string_migrations())
        .refresh_database()
}

fn keyed() -> Application {
    configure(provider(), &[]).create()
}

async fn boot_error(provider: WorkflowsServiceProvider, extra: &[(&str, &str)]) -> String {
    configure(provider, extra)
        .create()
        .boot()
        .await
        .err()
        .map_or_default(|error| error.to_string())
}

fn graph(nodes: Vec<Value>, edges: &[(&str, &str)]) -> Value {
    let edges: Vec<Value> = edges.iter().map(|(from, to)| json!({"from": from, "to": to})).collect();
    json!({"schema": "roundly.workflows.graph/v1", "settings": [], "nodes": nodes, "edges": edges})
}

/// start → set the ticket's title → end.
fn retitle() -> Value {
    graph(
        vec![
            json!({"id": "start", "type": "trigger", "config": {"trigger": "manual"}}),
            json!({"id": "set", "type": "set_field", "config": {"field": "subject.title", "value": "Done"}}),
            json!({"id": "done", "type": "end", "config": []}),
        ],
        &[("start", "set"), ("set", "done")],
    )
}

async fn published(key: &str, graph: Value, owner: Option<ModelRef>, by: Option<ModelRef>) -> laravel::Result<()> {
    let workflows = workflows().await;
    workflows
        .definitions()
        .create(key, key, Some("ticket".to_owned()), owner.clone())
        .await?;
    workflows.definition(key, owner.clone()).edit(graph, None).await?;
    workflows.definition(key, owner).publish(by).await?;
    Ok(())
}

/// `id` spelled the way this build stores the package's own ids.
fn assert_id(id: WorkflowId) {
    let text = id.to_string();
    match primary_key_type() {
        "uuid" => assert_eq!((text.len(), text.to_lowercase()), (36, text.clone()), "{text}"),
        "ulid" => assert_eq!((text.len(), text.to_uppercase()), (26, text.clone()), "{text}"),
        _ => assert!(text.parse::<i64>().is_ok_and(|id| id > 0), "{text}"),
    }
}

#[test]
fn the_build_names_its_key_types() {
    let named = |uuid: bool, ulid: bool, fallback: &'static str| match (uuid, ulid) {
        (true, _) => "uuid",
        (_, true) => "ulid",
        _ => fallback,
    };
    let users = named(cfg!(feature = "uuid-keys"), cfg!(feature = "ulid-keys"), "bigint");
    assert_eq!(key_type(), users);
    assert_eq!(
        owner_key_type(),
        named(
            cfg!(feature = "uuid-owner-keys"),
            cfg!(feature = "ulid-owner-keys"),
            users
        )
    );
    assert_eq!(
        subject_key_type(),
        named(
            cfg!(feature = "uuid-subject-keys"),
            cfg!(feature = "ulid-subject-keys"),
            users
        )
    );
    assert_eq!(
        primary_key_type(),
        named(cfg!(feature = "uuid-ids"), cfg!(feature = "ulid-ids"), "bigint")
    );
    assert_eq!(<WorkflowId as WorkflowKey>::KEY_TYPE, primary_key_type());
}

#[laravel::test]
async fn the_boot_stops_on_a_key_type_this_build_does_not_store() {
    for (key, compiled, feature) in [
        ("WORKFLOWS_KEY_TYPE", key_type(), "uuid-keys"),
        ("WORKFLOWS_OWNER_KEY_TYPE", owner_key_type(), "uuid-owner-keys"),
        ("WORKFLOWS_SUBJECT_KEY_TYPE", subject_key_type(), "uuid-subject-keys"),
        ("WORKFLOWS_PRIMARY_KEY_TYPE", primary_key_type(), "uuid-ids"),
    ] {
        let error = boot_error(provider(), &[(key, other(compiled))]).await;
        assert!(error.contains(key), "{key}: {error}");
        assert!(error.contains(feature), "{key}: {error}");
    }
    // A blank owner or subject setting is the user setting, as in PHP.
    for (key, compiled) in [
        ("WORKFLOWS_OWNER_KEY_TYPE", owner_key_type()),
        ("WORKFLOWS_SUBJECT_KEY_TYPE", subject_key_type()),
    ] {
        let error = boot_error(provider(), &[(key, "")]).await;
        if compiled == key_type() && !split_approvals() {
            assert!(error.is_empty(), "{key}: {error}");
        } else if compiled != key_type() {
            assert!(error.contains(key), "{key}: {error}");
        }
    }
    let fine = boot_error(provider(), &[]).await;
    if split_approvals() {
        // Approvals holds approvers (users) and approvables (subjects) in one type.
        assert!(fine.contains("APPROVALS_KEY_TYPE"), "{fine}");
    } else {
        assert!(fine.is_empty(), "{fine}");
    }
}

#[laravel::test]
async fn a_subject_keyed_by_another_type_is_refused_at_registration() {
    let error = boot_error(provider().subject::<Outsider>(), &[]).await;
    assert!(error.contains("key_stranger"), "{error}");
    assert!(
        error.contains("workflows.key_type") || error.contains("workflows.subject_key_type"),
        "{error}"
    );
    assert!(error.contains(subject_key_type()), "{error}");
}

#[laravel::test(app = keyed)]
async fn a_workflow_runs_on_the_build_key_types(app: Application) -> laravel::Result<()> {
    if split_approvals() {
        return Ok(());
    }
    app.travel_to("2027-01-04T10:00:00Z".parse::<Timestamp>()?);
    let ada = create!(Member { name: "Ada" }).await?;
    let acme = create!(Tenant { name: "Acme" }).await?;
    let ticket = create!(Ticket {
        tenant_id: Some(acme.id),
        title: Some("Broken".to_owned()),
    })
    .await?;
    let (ada_ref, acme_ref, ticket_ref) = (ModelRef::of(&ada), ModelRef::of(&acme), ModelRef::of(&ticket));
    assert_eq!(matches!(ada_ref.id, RefKey::String(_)), key_type() != "bigint");
    assert_eq!(matches!(acme_ref.id, RefKey::String(_)), owner_key_type() != "bigint");
    assert_eq!(
        matches!(ticket_ref.id, RefKey::String(_)),
        subject_key_type() != "bigint"
    );

    published("retitle", retitle(), Some(acme_ref.clone()), Some(ada_ref.clone())).await?;
    let definition = workflows()
        .await
        .definition("retitle", Some(acme_ref.clone()))
        .model()
        .await?;
    assert_id(definition.id);
    assert_eq!(definition.owner_id, Some(acme.id));
    let version = definition.current_version_id.expect("published");
    let published = workflows_for_rust_laravel::models::WorkflowVersion::find(version)
        .await?
        .expect("version");
    assert_eq!(published.publisher_id, Some(ada.id));

    let started = workflows()
        .await
        .definition("retitle", Some(acme_ref.clone()))
        .start(Some(host(ticket.clone())))
        .by(Some(ada_ref.clone()))
        .dispatch()
        .await?;
    let instance = started.instance.expect("started");
    assert_id(instance.id);
    assert_eq!(
        instance.status,
        InstanceStatus::Completed,
        "{:?} {:?} {:?}",
        instance.failure_code,
        instance.failure_message,
        instance.failure_details
    );
    assert_eq!(
        (instance.owner_id, instance.subject_id, instance.starter_id),
        (Some(acme.id), Some(ticket.id), Some(ada.id))
    );
    assert_eq!(instance.owner(), Some(acme_ref.clone()));
    assert_eq!(instance.subject(), Some(ticket_ref.clone()));
    assert_eq!(instance.starter(), Some(ada_ref.clone()));
    assert_eq!(instance.path().await?, ["start", "set", "done"]);
    // The typed write found the ticket by its key.
    let ticket = Ticket::find(ticket.id).await?.expect("ticket");
    assert_eq!(ticket.title.as_deref(), Some("Done"));

    // Found by its key and by its ULID; another spelling of the key names nothing.
    let instances = workflows().await.instances();
    let by_id = instances.find(&instance.id.to_string()).await?;
    assert_eq!(by_id.map(|found| found.id), Some(instance.id));
    let by_ulid = instances.find(&instance.ulid.to_lowercase()).await?;
    assert_eq!(by_ulid.map(|found| found.id), Some(instance.id));
    if primary_key_type() == "uuid" {
        assert!(instances.find(&instance.id.to_string().to_uppercase()).await?.is_none());
    }
    assert!(instances.find("05").await?.is_none());
    let recent = instances.recent(None, Some("retitle"), Some(&acme_ref), 10).await?;
    assert_eq!(recent.iter().map(|found| found.id).collect::<Vec<_>>(), [instance.id]);
    assert!(
        instances
            .recent(None, None, Some(&foreign("key_tenant", owner_key_type())), 10)
            .await?
            .is_empty()
    );

    // The subject's instances, by its typed key.
    let handle = workflows().await.subject(&ticket);
    assert_eq!(
        handle
            .instances(10)
            .await?
            .items()
            .iter()
            .map(|found| found.id)
            .collect::<Vec<_>>(),
        [instance.id]
    );
    assert_eq!(handle.touch().await?, 0);

    // The owner export names the run and its subject by their keys.
    let export = workflows().await.owners().export(acme_ref.clone()).await?;
    assert_eq!(export.runs.len(), 1);
    assert_eq!(export.runs[0].id, instance.ulid);
    assert_eq!(
        export.runs[0].subject.as_ref().map(|subject| subject["id"].to_string()),
        Some(serde_json::to_value(ticket.id)?.to_string())
    );

    // A logged dry run keeps its owner, subject and requester typed.
    let dry = workflows()
        .await
        .definition("retitle", Some(acme_ref.clone()))
        .dry_run(None)
        .await?
        .subject(&ticket)
        .by(Some(ada_ref.clone()))
        .run()
        .await?;
    assert_eq!(dry.nodes(), ["start", "set", "done"]);
    let logged = WorkflowDryRun::query().first().await?.expect("logged");
    assert_id(logged.id);
    assert_eq!(
        (logged.owner_id, logged.subject_id, logged.requester_id),
        (Some(acme.id), Some(ticket.id), Some(ada.id))
    );
    Ok(())
}

#[laravel::test(app = keyed)]
async fn a_reference_of_another_key_type_is_refused(app: Application) -> laravel::Result<()> {
    if split_approvals() {
        return Ok(());
    }
    app.travel_to("2027-01-04T10:00:00Z".parse::<Timestamp>()?);
    let acme = create!(Tenant { name: "Acme" }).await?;
    let ticket = create!(Ticket {
        tenant_id: Some(acme.id)
    })
    .await?;
    let workflows = workflows().await;

    let owner = workflows
        .definitions()
        .create("stray", "Stray", None, Some(foreign("key_tenant", owner_key_type())))
        .await
        .err()
        .map(|error| error.to_string());
    assert!(
        owner.as_deref().is_some_and(|error| error.contains("key_tenant")
            && (error.contains("workflows.owner_key_type") || error.contains("workflows.key_type"))),
        "{owner:?}"
    );

    published("flow", retitle(), None, None).await?;
    let user = workflows
        .definition("flow", None)
        .start(Some(host(ticket.clone())))
        .by(Some(foreign("key_member", key_type())))
        .dispatch()
        .await;
    assert!(
        matches!(&user, Err(WorkflowsError::InvalidConfiguration(message)) if message.contains("workflows.key_type") && message.contains("key_member")),
        "{user:?}"
    );
    let publisher = workflows
        .definition("flow", None)
        .publish(Some(foreign("key_member", key_type())))
        .await;
    assert!(publisher.is_err(), "{publisher:?}");
    // Nothing was written with the refused keys.
    assert_eq!(WorkflowInstance::query().count().await?, 0);
    assert_eq!(
        WorkflowDefinition::query()
            .filter(WorkflowDefinition::key.eq("stray"))
            .count()
            .await?,
        0
    );
    Ok(())
}

/// The run of a walk over lower-case ULIDs (PHP's `HasUlids` stores them so): it never repeats a
/// page forever. SQLite compares text byte by byte, so the cursor can't move and the walk stops
/// with an error; PostgreSQL's default (`en_US`) collation orders the cases together, so the walk
/// may move on and finish.
fn assert_stopped<T: std::fmt::Debug>(
    walked: Result<workflows_for_rust_laravel::Result<T>, tokio::time::error::Elapsed>,
) {
    let on_sqlite = std::env::var("DB_CONNECTION").map_or(true, |connection| connection == "sqlite");
    match walked {
        Ok(Err(error)) => assert!(error.to_string().contains("did not move past"), "{error}"),
        Ok(Ok(_)) if !on_sqlite => {}
        other => panic!("the walk must stop with an error, got {other:?}"),
    }
}

/// `count` instances of `definition` owned by `owner`, ended long ago, whose ids (and ULIDs) are
/// spelled lower case, as PHP's `HasUlids` writes them.
async fn lower_case_instances(definition: &WorkflowDefinition, owner: OwnerKey, count: i64) -> laravel::Result<()> {
    let definition_id = definition.id.to_string();
    let version_id = definition
        .current_version_id
        .map_or_else(String::new, |id| id.to_string());
    laravel::db::query!(
        "INSERT INTO workflow_instances (id, ulid, definition_id, version_id, owner_type, owner_id, trigger_type, status, actor_mode, ended_at, created_at, updated_at) \
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {count}) \
         SELECT lower('01HZY3M5Q8V2N4K6R9' || substr(CAST(100000000 + i AS TEXT), 2)), '01HZY3M5Q8V2N4K6R9' || substr(CAST(100000000 + i AS TEXT), 2), \
         {definition_id}, {version_id}, 'key_tenant', {owner}, 'manual', 'completed', 'system', '2000-01-01 00:00:00', '2000-01-01 00:00:00', '2000-01-01 00:00:00' FROM n"
    )
    .statement()
    .await?;
    Ok(())
}

#[laravel::test(app = keyed)]
async fn the_owner_export_stops_on_lower_case_instance_ids(app: Application) -> laravel::Result<()> {
    if primary_key_type() != "ulid" || split_approvals() {
        return Ok(());
    }
    app.travel_to("2027-01-04T10:00:00Z".parse::<Timestamp>()?);
    let acme = create!(Tenant { name: "Acme" }).await?;
    published("flow", retitle(), Some(ModelRef::of(&acme)), None).await?;
    let definition = workflows()
        .await
        .definition("flow", Some(ModelRef::of(&acme)))
        .model()
        .await?;
    // Two pages of runs (200 each): the second must start past the first.
    lower_case_instances(&definition, acme.id, 400).await?;
    let walk = async { workflows().await.owners().export(ModelRef::of(&acme)).await };
    assert_stopped(tokio::time::timeout(std::time::Duration::from_secs(30), walk).await);
    Ok(())
}

#[laravel::test(app = keyed)]
async fn pruning_stops_on_lower_case_instance_ids(app: Application) -> laravel::Result<()> {
    if primary_key_type() != "ulid" || split_approvals() {
        return Ok(());
    }
    app.travel_to("2027-01-04T10:00:00Z".parse::<Timestamp>()?);
    let acme = create!(Tenant { name: "Acme" }).await?;
    published("flow", retitle(), Some(ModelRef::of(&acme)), None).await?;
    let definition = workflows()
        .await
        .definition("flow", Some(ModelRef::of(&acme)))
        .model()
        .await?;
    // A full batch (500) whose upper-case binds match no stored row on any database.
    lower_case_instances(&definition, acme.id, 500).await?;
    let prune = async { workflows().await.prune().await };
    let pruned = tokio::time::timeout(std::time::Duration::from_secs(30), prune).await;
    match pruned {
        Ok(Err(error)) => assert!(error.to_string().contains("did not move past"), "{error}"),
        other => panic!("pruning must stop with an error, got {other:?}"),
    }
    Ok(())
}

#[laravel::test(app = keyed)]
async fn a_schedule_walk_stops_on_lower_case_subject_keys(app: Application) -> laravel::Result<()> {
    if subject_key_type() != "ulid" || split_approvals() {
        return Ok(());
    }
    app.travel_to("2027-01-04T08:00:00Z".parse::<Timestamp>()?);
    // No ticket matches, so only the end of the walk stops it.
    for title in ["One", "Two"] {
        let ticket = create!(Ticket {
            title: Some(title.to_owned())
        })
        .await?;
        laravel::db::table("key_tickets")
            .filter(laravel::db::col("id").eq(ticket.id))
            .update(laravel::db::Values::new().set("id", ticket.id.to_string().to_ascii_lowercase()))
            .await?;
    }
    published(
        "chase",
        graph(
            vec![
                json!({"id": "start", "type": "trigger", "config": {"trigger": "schedule", "cron": "0 9 * * *", "timezone": "UTC", "for_each": {"where": {"field": "subject.urgent", "op": "equals", "value": true}, "limit": 50}}}),
                json!({"id": "done", "type": "end", "config": []}),
            ],
            &[("start", "done")],
        ),
        None,
        None,
    )
    .await?;
    app.travel_to("2027-01-04T09:00:00Z".parse::<Timestamp>()?);
    let wake = async { workflows().await.wake(None).await };
    assert_stopped(tokio::time::timeout(std::time::Duration::from_secs(30), wake).await);
    Ok(())
}

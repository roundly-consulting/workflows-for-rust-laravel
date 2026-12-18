//! The teams bridge, as the PHP twin's `Bridges/TeamsTest`: roles and membership through teams,
//! team-scoped subjects owned by their team, and steps run in the owner's team context.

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
#![cfg(feature = "teams")]

mod common;

use laravel::model::{create, model};
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use package_toolkit_for_rust_laravel::database::SoftDeletable;
use package_toolkit_for_rust_laravel::reference::{ModelRef, RefKey};
use serde_json::{Map, Value, json};
use teams_for_rust_laravel::data::{AddMember, CreateTeam};
use teams_for_rust_laravel::{BelongsToTeam, HasTeams, Team, TeamId, TeamsServiceProvider, for_team, teams};
use workflows_for_rust_laravel::contracts::{ChecksOwnerMembership, ResolvesRoles};
use workflows_for_rust_laravel::enums::{FieldType, InstanceStatus};
use workflows_for_rust_laravel::subjects::{FieldDefinition, SubjectType, WorkflowSubject, host};
use workflows_for_rust_laravel::workflows;

use common::{User, graph, node, published, r};

/// A team-scoped purchase request (the PHP bridge fixture).
#[model(morph = "team_request", table = "purchase_requests")]
pub struct TeamRequest {
    #[allow(missing_docs)]
    pub id: i64,
    #[allow(missing_docs)]
    pub company_id: Option<TeamId>,
    #[allow(missing_docs)]
    pub title: Option<String>,
    #[allow(missing_docs)]
    pub state: Option<String>,
    #[allow(missing_docs)]
    pub created_at: Option<Timestamp>,
    #[allow(missing_docs)]
    pub updated_at: Option<Timestamp>,
}

impl SoftDeletable for TeamRequest {}

impl WorkflowSubject for TeamRequest {
    fn workflow_type() -> SubjectType {
        SubjectType::new("team_request")
            .label("Purchase request")
            .field(FieldDefinition::new("title", FieldType::String).label("Title"))
    }
}

impl BelongsToTeam for TeamRequest {
    type TeamKey = Option<TeamId>;
    const TEAM: laravel::model::Column<Self, Option<TeamId>> = TeamRequest::company_id;
}

impl HasTeams for User {}

fn create() -> Application {
    with_teams(common::configure_with(common::provider().team_subject::<TeamRequest>()))
}

fn teams_gone() -> Application {
    with_teams(common::configure_for_ddl(
        "teams_gone",
        common::provider().team_subject::<TeamRequest>(),
    ))
}

fn with_teams(builder: laravel::foundation::ApplicationBuilder) -> Application {
    builder
        .with_providers(|providers| {
            providers.add(TeamsServiceProvider::new().member::<User>());
            providers.add(options_for_rust_laravel::OptionsServiceProvider::new());
        })
        .create()
}

fn freeze(app: &Application) {
    app.travel_to("2026-11-02T09:00:00Z".parse::<Timestamp>().expect("instant"));
}

fn team_ref(team: &Team) -> ModelRef {
    ModelRef::new("team", RefKey::from(team.id.clone()))
}

async fn team(name: &str) -> laravel::Result<Team> {
    Ok(teams().await?.create_team(CreateTeam::new(name)).await?)
}

fn spy_on() -> Value {
    graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node("wait", "wait", json!({"event": "go.on"})),
            node("spy", "acme.spy", json!([])),
            node("done", "end", json!([])),
        ],
        &[
            ("start", "wait", None),
            ("wait", "spy", Some("received")),
            ("spy", "done", None),
        ],
        Value::Null,
    )
}

async fn request(team: &Team) -> laravel::Result<TeamRequest> {
    create!(TeamRequest {
        company_id: Some(team.id.clone()),
        title: Some("Laptops".to_owned())
    })
    .await
}

#[laravel::test(app = create)]
async fn resolves_roles_to_active_memberships_only(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let active = common::user("Ann").await?;
    let expired = common::user("Eve").await?;
    let acme = team("Acme").await?;
    for_team(&acme).members().add(&r(&active), "legal").await?;
    let mut lapsed = AddMember::new(r(&expired), "legal");
    lapsed.expires_at = Some(workflows_for_rust_laravel::time::now() - 24.hours());
    for_team(&acme).members().add_with(lapsed).await?;

    let roles = laravel::resolve::<dyn ResolvesRoles>().await?;
    let members = roles.members(Some(&team_ref(&acme)), "legal").await?;
    assert_eq!(members, [r(&active)]);
    let company = common::company("Acme Inc").await?;
    assert_eq!(
        roles.members(Some(&r(&company)), "legal").await?,
        [] as [package_toolkit_for_rust_laravel::reference::ModelRef; 0]
    );
    assert_eq!(
        roles.members(None, "admin").await?,
        [] as [package_toolkit_for_rust_laravel::reference::ModelRef; 0]
    );

    let membership = laravel::resolve::<dyn ChecksOwnerMembership>().await?;
    assert!(membership.is_member(Some(&team_ref(&acme)), &r(&active)).await?);
    assert!(!membership.is_member(Some(&team_ref(&acme)), &r(&expired)).await?);
    assert!(membership.is_member(None, &r(&expired)).await?);
    Ok(())
}

#[laravel::test(app = create)]
async fn runs_queued_steps_in_the_instance_owner_context(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let acme = team("Acme").await?;
    published("flow", spy_on(), Some(team_ref(&acme)), Some("team_request")).await?;
    let subject = request(&acme).await?;
    let workflows = workflows().await;
    let instance = workflows
        .definition("flow", Some(team_ref(&acme)))
        .start(Some(host(subject.clone())))
        .dispatch()
        .await?
        .instance
        .ok_or_else(|| laravel::Error::msg("not started"))?;
    workflows
        .subject(&subject)
        .emit("go.on", Map::new(), None, None)
        .await?;
    let instance = workflows.instances().find(&instance.ulid).await?.expect("instance");
    assert_eq!(instance.status, InstanceStatus::Completed);
    Ok(())
}

#[laravel::test(app = create)]
async fn runs_app_wide_definitions_in_the_subject_owner_context(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let acme = team("Acme").await?;
    published("flow", spy_on(), None, Some("team_request")).await?;
    let subject = request(&acme).await?;
    let workflows = workflows().await;
    let instance = workflows
        .definition("flow", None)
        .start(Some(host(subject.clone())))
        .dispatch()
        .await?
        .instance
        .ok_or_else(|| laravel::Error::msg("not started"))?;
    // App-wide definition: the instance owner is the subject's team (C-145).
    assert_eq!(instance.owner_type.as_deref(), Some("team"));
    assert_eq!(instance.owner_id.map(|id| id.to_string()), Some(acme.id.to_string()));
    workflows
        .subject(&subject)
        .emit("go.on", Map::new(), None, None)
        .await?;
    let instance = workflows.instances().find(&instance.ulid).await?.expect("instance");
    assert_eq!(instance.status, InstanceStatus::Completed);
    Ok(())
}

/// B1: a member removed from the team no longer resolves as a role party.
#[laravel::test(app = create)]
async fn a_removed_member_no_longer_holds_the_role(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let kept = common::user("Ann").await?;
    let removed = common::user("Bob").await?;
    let acme = team("Acme").await?;
    for_team(&acme).members().add(&r(&kept), "legal").await?;
    for_team(&acme).members().add(&r(&removed), "legal").await?;
    assert!(for_team(&acme).members().remove(&r(&removed)).await?);
    let roles = laravel::resolve::<dyn ResolvesRoles>().await?;
    assert_eq!(roles.members(Some(&team_ref(&acme)), "legal").await?, [r(&kept)]);
    Ok(())
}

/// B9 / Q22: once the owner team is trashed, its roles resolve to nobody and membership checks
/// fail closed.
#[laravel::test(app = create)]
async fn a_trashed_team_resolves_no_members_and_fails_closed(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let ann = common::user("Ann").await?;
    let mut acme = team("Acme").await?;
    for_team(&acme).members().add(&r(&ann), "legal").await?;
    laravel::model::update!(acme {
        deleted_at: Some(workflows_for_rust_laravel::time::now())
    })
    .await?;
    let roles = laravel::resolve::<dyn ResolvesRoles>().await?;
    assert_eq!(roles.members(Some(&team_ref(&acme)), "legal").await?.len(), 0);
    let membership = laravel::resolve::<dyn ChecksOwnerMembership>().await?;
    assert!(!membership.is_member(Some(&team_ref(&acme)), &r(&ann)).await?);
    Ok(())
}

fn uuid_teams() -> Application {
    common::configure_with(common::provider().team_subject::<TeamRequest>())
        .with_envs([("TEAMS_PRIMARY_KEY_TYPE", "uuid")])
        .with_providers(|providers| {
            providers.add(TeamsServiceProvider::new().member::<User>());
            providers.add(options_for_rust_laravel::OptionsServiceProvider::new());
        })
        .create()
}

/// The PHP owner-key-type check: the team becomes the owner, so its key type must match.
#[laravel::test(app = uuid_teams)]
async fn the_doctor_fails_a_team_key_type_the_owner_columns_cannot_hold(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let found: Vec<_> = workflows_for_rust_laravel::doctor::run()
        .await?
        .into_iter()
        .filter(|finding| finding.check == "owner key type")
        .collect();
    assert_eq!(found.len(), 1, "{found:?}");
    Ok(())
}

/// B16: the team owner resolver covers team subjects only; an owned definition on another
/// unowned subject type still reports `subject_owner_unresolvable`.
#[laravel::test(app = create)]
async fn the_team_resolver_covers_only_team_subjects(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let acme = team("Acme").await?;
    let report = workflows()
        .await
        .versions()
        .validate(spy_on(), Some("company".into()), Some(team_ref(&acme)))
        .await?;
    assert!(
        report.has(
            workflows_for_rust_laravel::enums::ValidationCode::SubjectOwnerUnresolvable,
            None
        ),
        "{report:?}"
    );
    Ok(())
}

/// A19 / B15: a failing team lookup is an error, never "this subject has no owner" (which would
/// start app-wide definitions for a team's subject).
#[laravel::test(app = teams_gone)]
async fn a_failing_team_lookup_starts_nothing_app_wide(app: Application) -> laravel::Result<()> {
    common::fresh_for_ddl(&app).await;
    freeze(&app);
    let acme = team("Acme").await?;
    let req = request(&acme).await?;
    published(
        "app-wide",
        graph(
            vec![
                node(
                    "start",
                    "trigger",
                    json!({"trigger": "event", "event": "request.filed"}),
                ),
                node("done", "end", json!([])),
            ],
            &[("start", "done", None)],
            Value::Null,
        ),
        None,
        Some("team_request"),
    )
    .await?;
    laravel::db::query!("ALTER TABLE teams RENAME TO teams_gone")
        .unprepared()
        .await?;
    let emitted = workflows()
        .await
        .emit_with(workflows_for_rust_laravel::data::EmitData::new("request.filed").subject(&req))
        .await;
    laravel::db::query!("ALTER TABLE teams_gone RENAME TO teams")
        .unprepared()
        .await?;
    let started = workflows_for_rust_laravel::models::WorkflowInstance::query()
        .count()
        .await?;
    assert!(emitted.is_err() || started == 0, "{emitted:?}");
    assert_eq!(started, 0);
    Ok(())
}

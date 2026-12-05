//! The teams bridge, as the PHP twin's `Bridges/TeamsTest`: roles and membership through teams,
//! team-scoped subjects owned by their team, and steps run in the owner's team context.

#![cfg(feature = "teams")]

mod common;

use laravel::model::{create, model};
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};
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

impl HasTeams for User {
    const DELETED_AT: Option<&'static str> = Some("deleted_at");
}

fn create() -> Application {
    common::configure_with(common::provider().team_subject::<TeamRequest>())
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
    assert!(membership.is_member(Some(&team_ref(&acme)), &r(&active)).await);
    assert!(!membership.is_member(Some(&team_ref(&acme)), &r(&expired)).await);
    assert!(membership.is_member(None, &r(&expired)).await);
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

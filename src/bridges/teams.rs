//! The teams bridge (`teams` feature, the PHP `Bridges\Teams`): team owners restore their team
//! context, gate membership and resolve roles; team-scoped subjects are owned by their team.

use std::sync::Arc;

use laravel::model::Model;
use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::reference::{ModelRef, RefKey};
use teams_for_rust_laravel::{BelongsToTeam, Member, Team, TeamId, TeamsConfig, run_as};

use crate::contracts::{BoxedWork, ChecksOwnerMembership, ResolvesRoles, RestoresOwnerContext};
use crate::subjects::{HostModel, OwnerResolver, Subjects, WorkflowSubject, downcast};

fn reference(team: &Team) -> ModelRef {
    ModelRef::new(Team::META.morph, RefKey::from(team.id.clone()))
}

/// The team an owner reference names (`None`: not a team, or gone).
async fn team(owner: Option<&ModelRef>) -> laravel::Result<Option<Team>> {
    let Some(owner) = owner.filter(|owner| owner.kind == Team::META.morph) else {
        return Ok(None);
    };
    let Ok(id) = owner.id.to_string().parse::<TeamId>() else {
        return Ok(None);
    };
    Ok(Team::query().filter(Team::id.eq(id)).first().await?)
}

/// Members only: a user outside the owning team is refused (the PHP `TeamMembership`).
#[derive(Debug, Clone, Copy, Default)]
pub struct TeamMembership;

#[async_trait]
impl ChecksOwnerMembership for TeamMembership {
    async fn is_member(&self, owner: Option<&ModelRef>, user: &ModelRef) -> bool {
        match team(owner).await {
            Ok(Some(team)) => team.is_accessible_by(user).await.unwrap_or(false),
            Ok(None) => owner.is_none_or(|owner| owner.kind != Team::META.morph),
            Err(_) => false,
        }
    }
}

/// A role's members in the owning team (and its ancestors when roles inherit down) (the PHP
/// `TeamRoles`).
#[derive(Debug, Clone, Copy, Default)]
pub struct TeamRoles;

#[async_trait]
impl ResolvesRoles for TeamRoles {
    async fn members(&self, owner: Option<&ModelRef>, role: &str) -> laravel::Result<Vec<ModelRef>> {
        let Some(team) = team(owner).await? else {
            return Ok(Vec::new());
        };
        let mut teams = vec![team.id.clone()];
        if TeamsConfig::current().inherit_roles_down() {
            teams.extend(team.ancestors().await?.into_iter().map(|ancestor| ancestor.id));
        }
        let members = Member::active(Member::query())
            .filter(Member::team_id.is_in(teams))
            .filter(Member::role.eq(role.to_owned()))
            .order_by(Member::id.asc())
            .get()
            .await?;
        Ok(members.iter().map(Member::member).collect())
    }
}

/// Runs a team owner's work inside its team context (the PHP `TeamsOwnerContext`).
#[derive(Debug, Clone, Copy, Default)]
pub struct TeamsOwnerContext;

#[async_trait]
impl RestoresOwnerContext for TeamsOwnerContext {
    async fn run<'a>(&self, owner: Option<&ModelRef>, work: BoxedWork<'a>) -> laravel::Result<()> {
        match team(owner).await? {
            Some(team) => run_as(&team, work).await?,
            None => work.await,
        }
    }
}

/// Owns the subject `M` by its team (the PHP `TeamsBridge::ownerOf`).
pub(crate) fn owned_by_team<M: WorkflowSubject + BelongsToTeam>(subjects: &Subjects) {
    let resolver: OwnerResolver = Arc::new(|subject: HostModel| {
        Box::pin(async move {
            let model = downcast::<M>(&subject)?;
            Some(model.team().await.ok().flatten().map(|team| reference(&team)))
        })
    });
    subjects.resolve_owners_using(resolver);
}

/// Binds the context, membership and roles.
pub(crate) fn register(app: &mut laravel::container::Registrar) {
    app.instance_as(Arc::new(TeamsOwnerContext) as Arc<dyn RestoresOwnerContext>);
    app.instance_as(Arc::new(TeamMembership) as Arc<dyn ChecksOwnerMembership>);
    app.instance_as(Arc::new(TeamRoles) as Arc<dyn ResolvesRoles>);
}

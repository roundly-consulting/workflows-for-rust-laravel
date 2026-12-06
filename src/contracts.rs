//! Host seams, bound in the container as `Arc<dyn …>` (the PHP `Contracts`). Each has a default
//! that matches the PHP twin's.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value};

use crate::data::{Actor, TransitionOutcome};
use crate::graph::Node;
use crate::models::WorkflowInstance;
use crate::subjects::HostModel;

/// What a step authorization asks.
#[derive(Clone)]
pub struct StepAuthorization {
    /// Whose authority.
    pub actor: Actor,
    /// The ability (`None`: allowed by default).
    pub ability: Option<String>,
    /// The subject.
    pub subject: Option<HostModel>,
    /// The node.
    pub node: Node,
    /// The instance.
    pub instance: WorkflowInstance,
    /// Extra arguments.
    pub arguments: Vec<Value>,
}

/// Decides whether a side-effect step (or escalation action) may run: `Err(message)` denies.
#[async_trait]
pub trait AuthorizesSteps: Send + Sync {
    /// Allows, or denies with a message.
    async fn authorize(&self, authorization: &StepAuthorization) -> Result<(), Option<String>>;
}

/// The default authorizer: no ability allows; otherwise the subject's
/// [`WorkflowSubject::workflow_can`](crate::subjects::WorkflowSubject::workflow_can) decides
/// (no subject denies, as a gate without a model argument and rule does).
#[derive(Debug, Clone, Copy, Default)]
pub struct GateStepAuthorizer;

#[async_trait]
impl AuthorizesSteps for GateStepAuthorizer {
    async fn authorize(&self, authorization: &StepAuthorization) -> Result<(), Option<String>> {
        let Some(ability) = &authorization.ability else {
            return Ok(());
        };
        match &authorization.subject {
            Some(subject) if subject.can(authorization.actor.user.as_ref(), ability).await => Ok(()),
            _ => Err(None),
        }
    }
}

/// Whether a user belongs to an owner (party resolution keeps members only).
#[async_trait]
pub trait ChecksOwnerMembership: Send + Sync {
    /// Whether `user` is a member of `owner`.
    ///
    /// # Errors
    ///
    /// A lookup failure: the step retries, where a `false` would drop the party for good.
    async fn is_member(&self, owner: Option<&ModelRef>, user: &ModelRef) -> laravel::Result<bool>;
}

/// Everyone is a member (the PHP `AllowMembership`).
#[derive(Debug, Clone, Copy, Default)]
pub struct AllowMembership;

#[async_trait]
impl ChecksOwnerMembership for AllowMembership {
    async fn is_member(&self, _owner: Option<&ModelRef>, _user: &ModelRef) -> laravel::Result<bool> {
        Ok(true)
    }
}

/// Resolves a role to its members (`{"kind": "role"}` parties).
#[async_trait]
pub trait ResolvesRoles: Send + Sync {
    /// The members of `role` in `owner`.
    async fn members(&self, owner: Option<&ModelRef>, role: &str) -> laravel::Result<Vec<ModelRef>>;
}

/// A boxed future.
pub type BoxedWork<'a> = Pin<Box<dyn Future<Output = laravel::Result<()>> + Send + 'a>>;

/// Runs engine work inside an owner's tenant context (teams scoping, a tenant connection).
#[async_trait]
pub trait RestoresOwnerContext: Send + Sync {
    /// Runs `work` for `owner`.
    async fn run<'a>(&self, owner: Option<&ModelRef>, work: BoxedWork<'a>) -> laravel::Result<()>;
}

/// No tenant context (the PHP `NullOwnerContext`).
#[derive(Debug, Clone, Copy, Default)]
pub struct NullOwnerContext;

#[async_trait]
impl RestoresOwnerContext for NullOwnerContext {
    async fn run<'a>(&self, _owner: Option<&ModelRef>, work: BoxedWork<'a>) -> laravel::Result<()> {
        work.await
    }
}

/// Whether an owner is paused (paused owners start nothing and their steps wait).
#[async_trait]
pub trait OwnerState: Send + Sync {
    /// Whether `owner` is paused.
    async fn is_paused(&self, owner: &ModelRef) -> bool;
}

/// Every owner is active (the PHP `ActiveOwnerState`).
#[derive(Debug, Clone, Copy, Default)]
pub struct ActiveOwnerState;

#[async_trait]
impl OwnerState for ActiveOwnerState {
    async fn is_paused(&self, _owner: &ModelRef) -> bool {
        false
    }
}

/// A notifications inbox context: a plain key or a model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotifyContext {
    /// A context key (`board-7`).
    Key(String),
    /// A model context.
    Model(ModelRef),
}

/// The notifications context of an instance (`workflows.notifications.context = custom`).
#[async_trait]
pub trait ResolvesNotificationContext: Send + Sync {
    /// The context, or `None`.
    async fn notification_context(
        &self,
        instance: &WorkflowInstance,
        owner: Option<&ModelRef>,
        subject: Option<&ModelRef>,
    ) -> Option<NotifyContext>;
}

/// Runs lifecycle transitions for the `transition` step.
#[async_trait]
pub trait TransitionAdapter: Send + Sync {
    /// Attempts `transition` on `subject`.
    async fn attempt(
        &self,
        subject: &HostModel,
        lifecycle: Option<&str>,
        transition: &str,
        actor: &Actor,
        idempotency_key: &str,
        reason: &str,
    ) -> laravel::Result<TransitionOutcome>;

    /// Whether the subject morph's lifecycle declares `transition` (`None`: unknown).
    async fn has_transition(&self, morph: &str, lifecycle: Option<&str>, transition: &str) -> Option<bool>;

    /// The state columns of the subject morph (never writable by `set_field`).
    async fn state_attributes(&self, morph: &str) -> Vec<String>;
}

/// Delivers the `webhook` step's outbound webhook.
#[async_trait]
pub trait DeliversWebhooks: Send + Sync {
    /// Queues a delivery and returns its id.
    async fn deliver(
        &self,
        owner: Option<&ModelRef>,
        endpoint: &str,
        event: &str,
        payload: Map<String, Value>,
        idempotency_key: &str,
    ) -> laravel::Result<Value>;

    /// Whether the webhooks package's event-type rules apply at publish: only for the bridge's
    /// own deliverer (the PHP `instanceof WebhooksDeliverer` check). A host deliverer keeps the
    /// default.
    fn checks_webhook_event_types(&self) -> bool {
        false
    }
}

/// Resolves the user system-mode steps run as (PHP `workflows.system_user`).
#[async_trait]
pub trait ResolvesSystemUser: Send + Sync {
    /// The system user.
    async fn system_user(&self) -> Option<ModelRef>;
}

/// The owner an ownerless definition's `opening_hours:` calendar reads (PHP
/// `workflows.calendars.owner_resolver`).
#[async_trait]
pub trait ResolvesCalendarOwner: Send + Sync {
    /// The owner, or `None`.
    async fn calendar_owner(&self) -> Option<ModelRef>;
}

async fn bound<T: ?Sized + Send + Sync + 'static>() -> Option<Arc<T>> {
    laravel::context::Context::current()?;
    package_toolkit_for_rust_laravel::app::resolve::<T>()
        .await
        .ok()
        .map(Arc::from)
}

pub(crate) async fn authorizer() -> Arc<dyn AuthorizesSteps> {
    bound::<dyn AuthorizesSteps>()
        .await
        .unwrap_or_else(|| Arc::new(GateStepAuthorizer))
}

pub(crate) async fn membership() -> Arc<dyn ChecksOwnerMembership> {
    bound::<dyn ChecksOwnerMembership>()
        .await
        .unwrap_or_else(|| Arc::new(AllowMembership))
}

pub(crate) async fn roles() -> Option<Arc<dyn ResolvesRoles>> {
    bound::<dyn ResolvesRoles>().await
}

pub(crate) async fn owner_context() -> Arc<dyn RestoresOwnerContext> {
    bound::<dyn RestoresOwnerContext>()
        .await
        .unwrap_or_else(|| Arc::new(NullOwnerContext))
}

pub(crate) async fn owner_state() -> Option<Arc<dyn OwnerState>> {
    bound::<dyn OwnerState>().await
}

#[allow(dead_code)] // only the notifications bridge reads it
pub(crate) async fn notification_context() -> Option<Arc<dyn ResolvesNotificationContext>> {
    bound::<dyn ResolvesNotificationContext>().await
}

pub(crate) async fn transitions() -> Option<Arc<dyn TransitionAdapter>> {
    bound::<dyn TransitionAdapter>().await
}

pub(crate) async fn system_user() -> Option<Arc<dyn ResolvesSystemUser>> {
    bound::<dyn ResolvesSystemUser>().await
}

#[allow(dead_code)] // only the opening-hours bridge reads it
pub(crate) async fn calendar_owner() -> Option<Arc<dyn ResolvesCalendarOwner>> {
    bound::<dyn ResolvesCalendarOwner>().await
}

pub(crate) async fn webhooks() -> Option<Arc<dyn DeliversWebhooks>> {
    bound::<dyn DeliversWebhooks>().await
}

/// Whether `owner` is paused.
pub(crate) async fn is_paused(owner: Option<&ModelRef>) -> bool {
    match (owner, owner_state().await) {
        (Some(owner), Some(state)) => state.is_paused(owner).await,
        _ => false,
    }
}

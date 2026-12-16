//! What a running instance resolves against (the PHP `Runtime`).

use crate::keys::WorkflowId;
use std::collections::BTreeMap;
use std::sync::Arc;

use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::Value;

use crate::config::WorkflowsConfig;
use crate::data::{Actor, Signal};
use crate::enums::{ActorMode, StepRunStatus};
use crate::error::Result;
use crate::graph::{Graph, Node};
use crate::models::{StepRun, WorkflowDefinition, WorkflowInstance, WorkflowVersion};
use crate::steps::StepContext;
use crate::subjects::{HostModel, subjects};
use crate::time::Timestamp;
use crate::values::{Outputs, ValueScope};

/// The version's timezone (its `settings.timezone` when valid, else the configured one).
pub(crate) fn timezone(version: &WorkflowVersion) -> String {
    match version.settings_map().get("timezone").and_then(Value::as_str) {
        Some(zone) if crate::time::is_zone(zone) => zone.to_owned(),
        _ => WorkflowsConfig::current().default_timezone(),
    }
}

/// The graph's default calendar (`settings.calendar`), or `None` for `weekdays` (PHP
/// `Runtime::calendar`).
pub(crate) fn calendar(version: &WorkflowVersion) -> Option<String> {
    version
        .parsed_graph()
        .setting("calendar")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// The instance's subject model.
pub(crate) async fn subject(instance: &WorkflowInstance) -> Result<Option<HostModel>> {
    match instance.subject() {
        Some(reference) => Ok(subjects()
            .await
            .load(&reference)
            .await?
            .filter(|model| !model.trashed())),
        None => Ok(None),
    }
}

/// A reference, when the model it names still exists (or can't be checked).
pub(crate) async fn existing(reference: Option<ModelRef>) -> Result<Option<ModelRef>> {
    let Some(reference) = reference else {
        return Ok(None);
    };
    Ok(match subjects().await.exists(&reference).await? {
        Some(false) => None,
        _ => Some(reference),
    })
}

/// The instance's owner.
pub(crate) async fn owner(instance: &WorkflowInstance) -> Result<Option<ModelRef>> {
    existing(instance.owner()).await
}

/// Who started the instance.
pub(crate) async fn starter(instance: &WorkflowInstance) -> Result<Option<ModelRef>> {
    existing(instance.starter()).await
}

/// Whose authority the instance acts with.
pub(crate) async fn actor(instance: &WorkflowInstance) -> Actor {
    let starter = starter(instance).await.ok().flatten();
    actor_with(instance, starter).await
}

pub(crate) async fn actor_with(instance: &WorkflowInstance, starter: Option<ModelRef>) -> Actor {
    if instance.actor_mode == ActorMode::OnBehalfOf {
        return starter.map_or_else(|| Actor::system(None), Actor::on_behalf_of);
    }
    Actor::system(system_user().await)
}

/// The configured system user.
pub(crate) async fn system_user() -> Option<ModelRef> {
    match crate::contracts::system_user().await {
        Some(resolver) => resolver.system_user().await,
        None => None,
    }
}

/// The latest completed output per node.
pub(crate) async fn outputs(instance_id: WorkflowId) -> Result<Outputs> {
    let runs = StepRun::query()
        .filter(StepRun::instance_id.eq(instance_id))
        .filter(StepRun::status.eq(StepRunStatus::Completed))
        .order_by(StepRun::id.asc())
        .get()
        .await?;
    let mut outputs = BTreeMap::new();
    for run in runs {
        outputs.insert(run.node_id.clone(), run.output_map());
    }
    Ok(Outputs::new(outputs))
}

/// The value scope of an instance.
pub(crate) async fn scope(
    instance: &WorkflowInstance,
    version: &WorkflowVersion,
    subject: Option<HostModel>,
    owner: Option<ModelRef>,
    now: Option<Timestamp>,
    starter: Option<ModelRef>,
) -> Result<ValueScope> {
    let registry = subjects().await;
    let subject_type = match &instance.subject_key {
        Some(key) => match registry.find(key) {
            Some(kind) => Some(Arc::new(kind.for_owner(owner.as_ref()).await?)),
            None => None,
        },
        None => None,
    };
    let (owner_model, owner_type) = match &owner {
        Some(reference) => match registry.for_morph(&reference.kind) {
            Some(kind) => (
                registry.load(reference).await?,
                Some(Arc::new(kind.for_owner(owner.as_ref()).await?)),
            ),
            None => (None, None),
        },
        None => (None, None),
    };
    let calendar = calendar(version);
    Ok(ValueScope {
        subject,
        subject_type,
        owner,
        owner_model,
        owner_type,
        input: crate::php::map(
            instance
                .trigger_payload
                .as_ref()
                .and_then(|payload| payload.get("input")),
        ),
        trigger: crate::php::map(
            instance
                .trigger_payload
                .as_ref()
                .and_then(|payload| payload.get("trigger")),
        ),
        outputs: outputs(instance.id).await?,
        now: now.unwrap_or_else(crate::time::now),
        timezone: timezone(version),
        starter,
        input_types: crate::steps::declared_inputs(&version.trigger),
        calendar,
    })
}

/// The definition key of an instance.
pub(crate) async fn definition_key(instance: &WorkflowInstance) -> Result<Option<String>> {
    Ok(WorkflowDefinition::query()
        .filter(WorkflowDefinition::id.eq(instance.definition_id))
        .first()
        .await?
        .map(|definition| definition.key))
}

/// The step context of an attempt.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn context(
    instance: &WorkflowInstance,
    run: &StepRun,
    version: &WorkflowVersion,
    graph: Arc<Graph>,
    node: &Node,
    subject: Option<HostModel>,
    owner: Option<ModelRef>,
    signal: Option<Signal>,
) -> Result<StepContext> {
    let starter = starter(instance).await?;
    let actor = actor_with(instance, starter.clone()).await;
    let scope = scope(instance, version, subject, owner, None, starter).await?;
    Ok(StepContext {
        instance: instance.clone(),
        run: run.clone(),
        node: node.clone(),
        graph,
        version: version.clone(),
        actor,
        scope,
        signal,
        simulating: false,
        definition_key: definition_key(instance).await?,
    })
}

/// The instance's version.
pub(crate) async fn version(instance: &WorkflowInstance) -> Result<Option<WorkflowVersion>> {
    Ok(WorkflowVersion::query()
        .filter(WorkflowVersion::id.eq(instance.version_id))
        .first()
        .await?)
}

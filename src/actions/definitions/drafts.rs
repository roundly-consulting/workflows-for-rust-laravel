//! Draft versions (the PHP `Drafts`).

use laravel::model::create;
use serde_json::Value;

use crate::enums::{ActorMode, TriggerType, VersionStatus};
use crate::error::Result;
use crate::graph;
use crate::models::{WorkflowDefinition, WorkflowVersion};

/// The definition's draft.
pub(crate) async fn find(definition: &WorkflowDefinition) -> Result<Option<WorkflowVersion>> {
    Ok(WorkflowVersion::query()
        .filter(WorkflowVersion::definition_id.eq(definition.id))
        .filter(WorkflowVersion::status.eq(VersionStatus::Draft))
        .filter(WorkflowVersion::deleted_at.is_null())
        .first()
        .await?)
}

/// The columns a graph fills (PHP `Drafts::fill`).
pub(crate) struct Filled {
    pub schema_version: String,
    pub graph: Value,
    pub trigger: Value,
    pub trigger_type: TriggerType,
    pub trigger_key: Option<String>,
    pub actor_mode: ActorMode,
    pub settings: Value,
    pub checksum: String,
}

pub(crate) fn fill(raw: &Value) -> Filled {
    let parsed = graph::parse(raw);
    let trigger = parsed.trigger().map_or_else(
        || serde_json::json!({"trigger": "manual"}),
        |node| Value::Object(node.config.clone()),
    );
    let kind = trigger
        .get("trigger")
        .and_then(Value::as_str)
        .and_then(TriggerType::from_value)
        .unwrap_or(TriggerType::Manual);
    let actor = parsed
        .settings
        .get("actor")
        .and_then(Value::as_str)
        .and_then(ActorMode::from_value)
        .unwrap_or(ActorMode::System);
    let trigger_key = if kind == TriggerType::Event {
        trigger
            .get("event")
            .and_then(Value::as_str)
            .map(|event| event.chars().take(191).collect())
    } else {
        None
    };
    Filled {
        schema_version: if parsed.schema.is_empty() {
            graph::SCHEMA.to_owned()
        } else {
            parsed.schema.chars().take(32).collect()
        },
        graph: crate::failure::php_value(raw.clone()),
        trigger: crate::failure::php_value(trigger),
        trigger_type: kind,
        trigger_key,
        actor_mode: actor,
        settings: crate::models::stored(parsed.settings.clone()),
        checksum: graph::checksum(raw),
    }
}

/// Creates a draft version `number` of `raw`.
pub(crate) async fn create(definition: &WorkflowDefinition, number: i64, raw: &Value) -> Result<WorkflowVersion> {
    let filled = fill(raw);
    Ok(create!(WorkflowVersion {
        definition_id: definition.id,
        number: number,
        status: VersionStatus::Draft,
        schema_version: filled.schema_version,
        graph: filled.graph,
        trigger: filled.trigger,
        trigger_type: filled.trigger_type,
        trigger_key: filled.trigger_key,
        actor_mode: filled.actor_mode,
        settings: filled.settings,
        checksum: filled.checksum,
    })
    .await?)
}

/// Writes `raw` into `draft`.
pub(crate) async fn refill(draft: &mut WorkflowVersion, raw: &Value, review_flags: Option<Value>) -> Result<()> {
    let filled = fill(raw);
    laravel::model::update!(draft {
        schema_version: filled.schema_version,
        graph: filled.graph,
        trigger: filled.trigger,
        trigger_type: filled.trigger_type,
        trigger_key: filled.trigger_key,
        actor_mode: filled.actor_mode,
        settings: filled.settings,
        checksum: filled.checksum,
        review_flags: review_flags,
    })
    .await?;
    Ok(())
}

/// The draft, created from the current version when there is none.
pub(crate) async fn find_or_create(definition: &WorkflowDefinition) -> Result<WorkflowVersion> {
    if let Some(draft) = find(definition).await? {
        return Ok(draft);
    }
    let current = crate::engine::definitions::current_version(definition).await?;
    let numbers: Vec<i64> = WorkflowVersion::query()
        .filter(WorkflowVersion::definition_id.eq(definition.id))
        .pluck(WorkflowVersion::number)
        .await?;
    let number = numbers.into_iter().max().unwrap_or(0) + 1;
    let raw = current.map_or_else(graph::minimal, |current| current.graph);
    create(definition, number, &raw).await
}

/// Stored review flags (`None` when there are none).
pub(crate) fn stored_flags(flags: &[crate::data::ReviewFlag]) -> Option<Value> {
    if flags.is_empty() {
        return None;
    }
    Some(Value::Array(
        flags.iter().map(crate::data::ReviewFlag::to_value).collect(),
    ))
}

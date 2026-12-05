use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value};

use super::StartInstance;
use crate::data::{StartData, StartResult, WebhookDelivery};
use crate::engine::{definitions, webhooks};
use crate::enums::TriggerType;
use crate::error::{DefinitionLookup, Result, WorkflowsError};
use crate::models::{WorkflowDefinition, WorkflowVersion};
use crate::subjects::{HostModel, subjects};

/// Starts the webhook-triggered definition a hook id names.
#[derive(Debug, Clone, Copy, Default)]
pub struct ReceiveWebhook;

impl ReceiveWebhook {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Starts the definition `hook` with the JSON `payload` (keyed by the trigger's
    /// `idempotency.from`: a header or a payload path).
    ///
    /// # Errors
    ///
    /// An unknown hook, a missing idempotency key, a subject that can't be found, or the start
    /// failing.
    pub async fn execute(
        &self,
        hook: &str,
        payload: Map<String, Value>,
        headers: &[(String, String)],
    ) -> Result<StartResult> {
        let definition = WorkflowDefinition::query()
            .filter(WorkflowDefinition::webhook_id.eq(hook.to_owned()))
            .filter(WorkflowDefinition::deleted_at.is_null())
            .first()
            .await?;
        let version = match &definition {
            Some(definition) => definitions::current_version(definition).await?,
            None => None,
        };
        let (Some(definition), Some(version)) = (
            definition,
            version.filter(|version| version.trigger_type == TriggerType::Webhook),
        ) else {
            return Err(WorkflowsError::unknown_definition(hook, DefinitionLookup::Any));
        };
        let Some(key) = idempotency_key(&version.trigger, &payload, headers) else {
            return Err(WorkflowsError::MissingIdempotencyKey);
        };
        let owner = definition.owner();
        let subject = subject_in_context(&definition, &version, &payload, owner.as_ref()).await?;
        let mut body = Map::new();
        body.insert("payload".to_owned(), Value::Object(payload));
        let data = StartData::new(definition.key.clone())
            .subject_model(subject)
            .owner(owner)
            .idempotency_key(format!("webhook:{key}"))
            .trigger(TriggerType::Webhook, body);
        Box::pin(StartInstance::new().execute(data)).await
    }
}

/// Starts the definition of an inbound webhooks-package endpoint.
#[derive(Debug, Clone, Copy, Default)]
pub struct ReceiveWebhookDelivery;

impl ReceiveWebhookDelivery {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Starts the owner's definition that names `delivery.endpoint`.
    ///
    /// # Errors
    ///
    /// No such definition (of this owner), a subject that can't be found, or the start failing.
    pub async fn execute(&self, delivery: WebhookDelivery) -> Result<StartResult> {
        let found = webhooks::definitions(&delivery.endpoint, delivery.owner.as_ref(), None, Some(1)).await?;
        let definition = found.into_iter().next();
        let version = match &definition {
            Some(definition) => definitions::current_version(definition).await?,
            None => None,
        };
        let (Some(definition), Some(version)) = (definition, version) else {
            if webhooks::named_anywhere(&delivery.endpoint).await? {
                return Err(WorkflowsError::EndpointOwnerMismatch);
            }
            return Err(WorkflowsError::unknown_definition(
                delivery.endpoint.clone(),
                DefinitionLookup::Endpoint,
            ));
        };
        let owner = definition.owner();
        let subject = subject_in_context(&definition, &version, &delivery.payload, owner.as_ref()).await?;
        let mut body = Map::new();
        body.insert("payload".to_owned(), Value::Object(delivery.payload));
        let data = StartData::new(definition.key.clone())
            .subject_model(subject)
            .owner(owner)
            .idempotency_key(format!("delivery:{}", delivery.delivery_id))
            .trigger(TriggerType::Webhook, body);
        Box::pin(StartInstance::new().execute(data)).await
    }
}

fn idempotency_key(trigger: &Value, payload: &Map<String, Value>, headers: &[(String, String)]) -> Option<String> {
    let from = trigger
        .get("idempotency")
        .and_then(|idempotency| idempotency.get("from"))
        .and_then(Value::as_str)?;
    let value = if let Some(name) = from.strip_prefix("header:") {
        let name = name.to_lowercase();
        headers
            .iter()
            .find(|(header, _)| header.to_lowercase() == name)
            .map(|(_, value)| Value::String(value.clone()))
    } else {
        crate::php::get_in(payload, from.get(8..).unwrap_or_default()).cloned()
    };
    match value {
        Some(Value::String(text)) if !text.is_empty() => Some(text),
        Some(Value::Number(number)) if number.is_i64() || number.is_u64() => Some(number.to_string()),
        _ => None,
    }
}

async fn subject_in_context(
    definition: &WorkflowDefinition,
    version: &WorkflowVersion,
    payload: &Map<String, Value>,
    owner: Option<&ModelRef>,
) -> Result<Option<HostModel>> {
    let mut found: Option<Result<Option<HostModel>>> = None;
    let work = async {
        found = Some(subject(definition, &version.trigger, payload, owner).await);
        Ok(())
    };
    crate::contracts::owner_context()
        .await
        .run(owner, Box::pin(work))
        .await?;
    found.unwrap_or(Ok(None))
}

/// The subject a webhook's `subject.lookup` finds (PHP `WebhookSubjects::find`).
async fn subject(
    definition: &WorkflowDefinition,
    trigger: &Value,
    payload: &Map<String, Value>,
    owner: Option<&ModelRef>,
) -> Result<Option<HostModel>> {
    let (Some(lookup), Some(subject_key)) = (
        trigger.get("subject").and_then(crate::graph::php_object),
        &definition.subject_key,
    ) else {
        return Ok(None);
    };
    let registry = subjects().await;
    let kind = registry.get(subject_key)?;
    let field = lookup
        .get("lookup")
        .and_then(Value::as_str)
        .and_then(|name| kind.get(name))
        .cloned();
    let reference = lookup
        .get("value")
        .and_then(|value| value.get("ref"))
        .and_then(Value::as_str);
    let value = reference
        .and_then(|path| path.strip_prefix("payload."))
        .and_then(|path| crate::php::get_in(payload, path))
        .cloned();
    let (Some(field), Some(value)) = (field, value) else {
        return Err(WorkflowsError::SubjectOwnerMismatch);
    };
    if field.is_relation_path() || !crate::php::is_scalar(&value) || value.is_null() {
        return Err(WorkflowsError::SubjectOwnerMismatch);
    }
    for candidate in registry.find_by(subject_key, field.attribute(), value).await? {
        if candidate.trashed() {
            continue;
        }
        if owner.is_none() || registry.matches(owner, Some(&candidate)).await? {
            return Ok(Some(candidate));
        }
    }
    Err(WorkflowsError::SubjectOwnerMismatch)
}

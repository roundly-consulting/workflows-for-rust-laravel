//! The webhooks bridge (`webhooks` feature, the PHP `Bridges\Webhooks`): inbound deliveries on
//! the workflows handler alias start workflows, the `webhook` step sends through the webhooks
//! package, and its errors map to step failures.

use std::sync::Arc;

use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value, json};
use webhooks_for_rust_laravel::handlers::{InboundWebhook, handlers};
use webhooks_for_rust_laravel::{WebhooksConfig, WebhooksError, parse_webhook_id, webhooks};

use crate::config::WorkflowsConfig;
use crate::contracts::DeliversWebhooks;
use crate::data::{ValidationError, WebhookDelivery};
use crate::engine::StepFailure;
use crate::enums::ValidationCode;
use crate::error::WorkflowsError;
use crate::failure::FailureCode;

/// Sends the `webhook` step's event through the webhooks package (the PHP `WebhooksDeliverer`).
#[derive(Debug, Clone, Copy, Default)]
pub struct WebhooksDeliverer;

#[async_trait]
impl DeliversWebhooks for WebhooksDeliverer {
    async fn deliver(
        &self,
        owner: Option<&ModelRef>,
        endpoint: &str,
        event: &str,
        payload: Map<String, Value>,
        idempotency_key: &str,
    ) -> laravel::Result<Value> {
        // Only a key of webhooks' own id type (`WEBHOOKS_PRIMARY_KEY_TYPE`) can name an endpoint.
        let Some(id) = parse_webhook_id(endpoint) else {
            return Err(WebhooksError::EndpointNotFound.into());
        };
        let api = webhooks().await?;
        let delivery = if let Some(owner) = owner {
            let outbound = api.for_owner(owner.clone()).outbound();
            let found = outbound.find(id).await?;
            // Boxed: a sync queue delivers inline, and that future is deep.
            Box::pin(outbound.send(&found, event, Value::Object(payload), Some(idempotency_key))).await?
        } else {
            let outbound = api.outbound();
            let found = outbound.find(id).await?;
            if found.owner_type.is_some() || found.owner_id.is_some() {
                return Err(WebhooksError::EndpointNotFound.into());
            }
            // Boxed: a sync queue delivers inline, and that future is deep.
            Box::pin(outbound.send(&found, event, Value::Object(payload), Some(idempotency_key))).await?
        };
        Ok(Value::String(delivery.webhook_id()))
    }

    fn checks_webhook_event_types(&self) -> bool {
        true
    }
}

/// Starts the workflows of an inbound delivery (the PHP `WebhooksBridge::receive`).
async fn receive(webhook: InboundWebhook) -> laravel::Result<()> {
    // A deleted owner is no owner (PHP's `morphTo` gives null), so its endpoint is refused.
    let owner = crate::engine::runtime::existing(webhook.owner()).await?;
    if owner.is_none() && (webhook.endpoint.owner_type.is_some() || webhook.endpoint.owner_id.is_some()) {
        return Err(WorkflowsError::EndpointOwnerMismatch.into());
    }
    let payload = match webhook.payload {
        Value::Object(members) => members,
        _ => Map::new(),
    };
    let delivery = WebhookDelivery {
        endpoint: webhook.endpoint.id.to_string(),
        owner,
        delivery_id: webhook.delivery_id,
        payload,
    };
    crate::handles::workflows().await.triggers().delivery(delivery).await?;
    Ok(())
}

/// The webhooks package's errors as step failures.
fn failures(error: &laravel::Error) -> Option<StepFailure> {
    let error = error.downcast_ref::<WebhooksError>()?;
    let message = error.to_string();
    Some(match error {
        WebhooksError::EndpointNotFound => {
            StepFailure::permanent(FailureCode::EndpointNotFound.as_str(), message, None)
        }
        WebhooksError::EndpointDisabled => StepFailure::permanent(
            format!("{}:disabled", FailureCode::EndpointNotAccepting.as_str()),
            message,
            None,
        ),
        WebhooksError::EndpointNotSubscribed { .. } => StepFailure::permanent(
            format!("{}:not_subscribed", FailureCode::EndpointNotAccepting.as_str()),
            message,
            None,
        ),
        WebhooksError::MalformedEventType { .. } | WebhooksError::UnknownEventType { .. } => {
            StepFailure::permanent(FailureCode::InvalidEventType.as_str(), message, None)
        }
        WebhooksError::PayloadTooLarge { .. } => {
            StepFailure::permanent(FailureCode::PayloadTooLarge.as_str(), message, None)
        }
        _ => return None,
    })
}

/// The `webhook` step's event against the webhooks package's event types.
pub(crate) fn validate_event(event: Option<&Value>, node: Option<&str>) -> Vec<ValidationError> {
    let Some(event) = event.and_then(Value::as_str) else {
        return Vec::new();
    };
    if event.len() > 100 || !crate::steps::is_event_key(event) {
        let mut params = Map::new();
        params.insert("keyword".to_owned(), json!("pattern"));
        params.insert("expected".to_owned(), json!("a dotted event key"));
        return vec![ValidationError::make(
            ValidationCode::InvalidConfig,
            node,
            None,
            Some("/event"),
            params,
        )];
    }
    let known: Vec<String> = WebhooksConfig::current()
        .known_event_types()
        .into_iter()
        .filter(|kind| kind.len() <= 100 && crate::steps::is_event_key(kind))
        .collect();
    if known.is_empty() || known.iter().any(|kind| kind == event) {
        return Vec::new();
    }
    let mut params = Map::new();
    params.insert("event".to_owned(), json!(event));
    vec![ValidationError::make(
        ValidationCode::UnknownWebhookEvent,
        node,
        None,
        Some("/event"),
        params,
    )]
}

/// Binds the deliverer, maps the errors and registers the handler alias.
pub(crate) fn register(app: &mut laravel::container::Registrar, mappers: &crate::engine::ExceptionMappers) {
    app.instance_as(Arc::new(WebhooksDeliverer) as Arc<dyn DeliversWebhooks>);
    mappers.register(Arc::new(failures));
    if let Some(alias) = app.config().section::<WorkflowsConfig>().webhooks_handler.0.clone()
        && !handlers().has(&alias)
        && let Err(error) = handlers().register_fn(&alias, receive)
    {
        tracing::error!(error = %error, "the workflows webhooks handler alias was refused");
    }
}

//! Webhook-triggered definitions by endpoint (the PHP `WebhookEndpoints`).

use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value};

use crate::enums::{DefinitionStatus, TriggerType};
use crate::error::Result;
use crate::models::{WorkflowDefinition, WorkflowVersion};

/// The inbound endpoint a trigger names.
pub(crate) fn endpoint_of(trigger: &Map<String, Value>) -> Option<String> {
    match trigger.get("endpoint") {
        Some(Value::String(endpoint)) if !endpoint.is_empty() => Some(endpoint.clone()),
        Some(Value::Number(number)) if number.is_i64() || number.is_u64() => Some(number.to_string()),
        _ => None,
    }
}

/// The owner's active webhook definitions on `endpoint` (other than `except`).
pub(crate) async fn definitions(
    endpoint: &str,
    owner: Option<&ModelRef>,
    except: Option<&str>,
    limit: Option<usize>,
) -> Result<Vec<WorkflowDefinition>> {
    matching(super::definitions::query(owner, false), endpoint, except, limit).await
}

/// Whether any owner's active webhook definition names `endpoint`.
pub(crate) async fn named_anywhere(endpoint: &str) -> Result<bool> {
    let query = WorkflowDefinition::query().filter(WorkflowDefinition::deleted_at.is_null());
    Ok(!matching(query, endpoint, None, Some(1)).await?.is_empty())
}

async fn matching(
    query: laravel::db::Builder<WorkflowDefinition>,
    endpoint: &str,
    except: Option<&str>,
    limit: Option<usize>,
) -> Result<Vec<WorkflowDefinition>> {
    let mut query = query.filter(WorkflowDefinition::status.eq(DefinitionStatus::Active));
    if let Some(except) = except {
        query = query.filter(WorkflowDefinition::key.ne(except.to_owned()));
    }
    let definitions = query.order_by(WorkflowDefinition::id.asc()).get().await?;
    let mut found = Vec::new();
    for definition in definitions {
        let Some(version_id) = definition.current_version_id else {
            continue;
        };
        let version = WorkflowVersion::query()
            .filter(WorkflowVersion::id.eq(version_id))
            .filter(WorkflowVersion::trigger_type.eq(TriggerType::Webhook))
            .first()
            .await?;
        let Some(version) = version else {
            continue;
        };
        if endpoint_of(&crate::php::map(Some(&version.trigger))).as_deref() == Some(endpoint) {
            found.push(definition);
            if limit.is_some_and(|limit| found.len() >= limit) {
                break;
            }
        }
    }
    Ok(found)
}

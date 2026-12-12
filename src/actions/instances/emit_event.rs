use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value};

use super::StartInstance;
use crate::data::{EmitData, EmitFailure, EmitResult, StartData, StartResult};
use crate::engine::signals;
use crate::enums::{DefinitionStatus, TriggerType, VersionStatus};
use crate::error::{Result, WorkflowsError};
use crate::models::{WorkflowDefinition, WorkflowVersion};
use crate::subjects::{same, scope, subjects};

/// Emits a domain event: starts the event-triggered definitions and resumes the waits on it.
#[derive(Debug, Clone, Copy, Default)]
pub struct EmitEvent;

impl EmitEvent {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Emits `data.event`.
    ///
    /// # Errors
    ///
    /// An invalid event key, a subject of another owner, or a query failure. A definition that
    /// can't start is reported in [`EmitResult::failed`], not as an error.
    pub async fn execute(&self, data: EmitData) -> Result<EmitResult> {
        assert_event_key(&data.event)?;
        let mut owner = data.owner.clone();
        let registry = subjects().await;
        if let Some(subject) = &data.subject {
            let resolved = registry.owner_of(subject).await?;
            if owner.is_some() && !same(owner.as_ref(), resolved.as_ref()) {
                return Err(WorkflowsError::SubjectOwnerMismatch);
            }
            owner = resolved;
        }
        let subject_key = data
            .subject
            .as_ref()
            .and_then(|subject| registry.for_morph(&subject.reference().kind))
            .map(|kind| kind.key.clone());
        let mut started = Vec::new();
        let mut failed = Vec::new();
        for definition in definitions(&data.event, owner.as_ref(), subject_key.as_deref()).await? {
            match start(&definition, &data, owner.as_ref()).await {
                Ok(result) => started.push(result),
                Err(WorkflowsError::Framework(error)) => return Err(WorkflowsError::Framework(error)),
                Err(error) => failed.push(EmitFailure {
                    definition: definition.key.clone(),
                    error,
                }),
            }
        }
        let mut resumed = 0;
        let event = data.event.clone();
        let subject = data.subject.clone();
        let payload = data.payload.clone();
        let mut outcome: Option<Result<i64>> = None;
        let work = async {
            outcome = Some(signals::send(&event, subject.as_ref(), payload, owner.as_ref(), false).await);
            Ok(())
        };
        crate::contracts::owner_context()
            .await
            .run(owner.as_ref(), Box::pin(work))
            .await?;
        if let Some(count) = outcome {
            resumed = count?;
        }
        Ok(EmitResult {
            started,
            resumed,
            failed,
        })
    }
}

/// Rejects internal (`@…`) and malformed event keys.
pub(crate) fn assert_event_key(event: &str) -> Result<()> {
    if event.starts_with('@') || !crate::steps::is_event_key(event) {
        return Err(WorkflowsError::InvalidEventKey { key: event.to_owned() });
    }
    Ok(())
}

async fn start(definition: &WorkflowDefinition, data: &EmitData, owner: Option<&ModelRef>) -> Result<StartResult> {
    let mut payload = Map::new();
    payload.insert("event".to_owned(), Value::String(data.event.clone()));
    payload.insert("payload".to_owned(), Value::Object(data.payload.clone()));
    let mut start = StartData::new(definition.key.clone())
        .subject_model(if definition.subject_key.is_none() {
            None
        } else {
            data.subject.clone()
        })
        .owner(if definition.owner_scope == "*" {
            None
        } else {
            owner.cloned()
        })
        .by(data.user.clone())
        .trigger(TriggerType::Event, payload);
    if let Some(key) = &data.idempotency_key {
        start = start.idempotency_key(format!("event:{}:{key}", data.event));
    }
    Box::pin(StartInstance::new().execute(start)).await
}

async fn definitions(
    event: &str,
    owner: Option<&ModelRef>,
    subject_key: Option<&str>,
) -> Result<Vec<WorkflowDefinition>> {
    let mut scopes = vec!["*".to_owned(), scope(owner)];
    scopes.dedup();
    let versions: Vec<crate::keys::WorkflowId> = WorkflowVersion::query()
        .filter(WorkflowVersion::status.eq(VersionStatus::Published))
        .filter(WorkflowVersion::trigger_type.eq(TriggerType::Event))
        .filter(WorkflowVersion::trigger_key.eq(event.to_owned()))
        .filter(WorkflowVersion::deleted_at.is_null())
        .pluck(WorkflowVersion::id)
        .await?;
    if versions.is_empty() {
        return Ok(Vec::new());
    }
    let definitions = WorkflowDefinition::query()
        .filter(WorkflowDefinition::status.eq(DefinitionStatus::Active))
        .filter(WorkflowDefinition::deleted_at.is_null())
        .filter(WorkflowDefinition::owner_scope.is_in(scopes))
        .filter(WorkflowDefinition::current_version_id.is_in(versions))
        .order_by(WorkflowDefinition::id.asc())
        .get()
        .await?;
    Ok(definitions
        .into_iter()
        .filter(|definition| definition.subject_key.is_none() || definition.subject_key.as_deref() == subject_key)
        .collect())
}

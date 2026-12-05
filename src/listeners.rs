//! The package's listeners: subject model writes (the PHP `HasWorkflows` boot hooks) and mapped
//! host events (the PHP `EmitMappedEvent`).

use std::collections::BTreeMap;
use std::sync::{Arc, PoisonError, RwLock};

use laravel::event::Event;
use laravel::model::{Deleted, Updated};
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value};

use crate::config::{OnDeleted, WorkflowsConfig};
use crate::data::{EmitData, EmitResult};
use crate::enums::{WaitKind, WaitStatus};
use crate::models::{WorkflowInstance, WorkflowWait};
use crate::subjects::{HostModel, WorkflowSubject, host, subjects};

/// A host event that says which workflow event it is (the PHP `WorkflowEvent`). Register it
/// with `WorkflowsServiceProvider::listen_event::<E>()`.
pub trait WorkflowEvent: Send + Sync + 'static {
    /// The event key (`order.placed`).
    fn workflow_key(&self) -> String;

    /// The subject.
    fn workflow_subject(&self) -> Option<HostModel> {
        None
    }

    /// The payload.
    fn workflow_payload(&self) -> Map<String, Value> {
        Map::new()
    }

    /// The user it happened for.
    fn workflow_user(&self) -> Option<ModelRef> {
        None
    }

    /// The emit idempotency key.
    fn workflow_idempotency_key(&self) -> Option<String> {
        None
    }
}

/// What a mapped host event emits (the values a PHP `EventMapping` reads off the event's
/// properties).
#[derive(Clone, Default)]
pub struct MappedEvent {
    /// The subject.
    pub subject: Option<HostModel>,
    /// The user.
    pub user: Option<ModelRef>,
    /// The payload.
    pub payload: Map<String, Value>,
    /// The value the idempotency key is built from (`<key>:<value>`).
    pub idempotency: Option<String>,
}

impl std::fmt::Debug for MappedEvent {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MappedEvent")
            .field("subject", &self.subject.as_ref().map(|subject| subject.reference()))
            .field("user", &self.user)
            .field("payload", &self.payload)
            .finish_non_exhaustive()
    }
}

impl MappedEvent {
    /// Nothing mapped yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// About `subject`.
    #[must_use]
    pub fn subject<M: WorkflowSubject + Clone>(mut self, subject: &M) -> Self {
        self.subject = Some(host(subject.clone()));
        self
    }

    /// About a loaded subject.
    #[must_use]
    pub fn subject_model(mut self, subject: Option<HostModel>) -> Self {
        self.subject = subject;
        self
    }

    /// For `user`.
    #[must_use]
    pub fn user(mut self, user: Option<ModelRef>) -> Self {
        self.user = user;
        self
    }

    /// With `payload`.
    #[must_use]
    pub fn payload(mut self, payload: Map<String, Value>) -> Self {
        self.payload = payload;
        self
    }

    /// Keyed by `value` (an empty value means no key).
    #[must_use]
    #[allow(clippy::needless_pass_by_value)] // takes ids and strings alike, as PHP casts
    pub fn idempotency(mut self, value: impl ToString) -> Self {
        self.idempotency = Some(value.to_string());
        self
    }
}

/// The mapped host events, by event type name (`triggers().events()`, the doctor's duplicates).
#[derive(Debug, Clone, Default)]
pub struct EventMappings {
    entries: Arc<RwLock<BTreeMap<String, (String, usize)>>>,
}

impl EventMappings {
    pub(crate) fn record(&self, event: &str, key: &str) {
        let mut entries = self.entries.write().unwrap_or_else(PoisonError::into_inner);
        let entry = entries.entry(event.to_owned()).or_insert_with(|| (key.to_owned(), 0));
        key.clone_into(&mut entry.0);
        entry.1 += 1;
    }

    /// Event type name → workflow event key (`*` for a [`WorkflowEvent`]).
    #[must_use]
    pub fn all(&self) -> BTreeMap<String, String> {
        self.entries
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(event, (key, _))| (event.clone(), key.clone()))
            .collect()
    }

    /// The events mapped more than once.
    #[must_use]
    pub fn duplicates(&self) -> Vec<String> {
        self.entries
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(_, (_, count))| *count > 1)
            .map(|(event, _)| event.clone())
            .collect()
    }
}

/// The short name of a type (`OrderPlaced`).
pub(crate) fn basename<T: ?Sized>() -> String {
    let full = std::any::type_name::<T>();
    let head = full.split('<').next().unwrap_or(full);
    head.rsplit("::").next().unwrap_or(head).to_owned()
}

fn report(result: &EmitResult) {
    for failure in &result.failed {
        tracing::error!(definition = %failure.definition, code = failure.code(), error = %failure.error, "a mapped event failed to start a workflow");
    }
}

/// Emits a mapped host event.
pub(crate) async fn emit_mapped(key: String, mapped: MappedEvent) -> laravel::Result<()> {
    let idempotency = mapped
        .idempotency
        .filter(|value| !value.is_empty())
        .map(|value| format!("{key}:{value}"));
    let mut data = EmitData::new(key)
        .subject_model(mapped.subject)
        .payload(mapped.payload)
        .user(mapped.user);
    data.idempotency_key = idempotency;
    let result = crate::handles::workflows().await.emit_with(data).await?;
    report(&result);
    Ok(())
}

/// Emits a self-describing host event.
pub(crate) async fn emit_self_described<E: WorkflowEvent>(event: Event<E>) -> laravel::Result<()> {
    let mut data = EmitData::new(event.workflow_key())
        .subject_model(event.workflow_subject())
        .payload(event.workflow_payload())
        .user(event.workflow_user());
    data.idempotency_key = event.workflow_idempotency_key();
    let result = crate::handles::workflows().await.emit_with(data).await?;
    report(&result);
    Ok(())
}

async fn condition_waits_exist(subject: &ModelRef) -> laravel::Result<bool> {
    let Some(id) = crate::subjects::bigint(subject) else {
        return Ok(false);
    };
    let instances: Vec<i64> = WorkflowInstance::query()
        .filter(WorkflowInstance::subject_type.eq(subject.kind.clone()))
        .filter(WorkflowInstance::subject_id.eq(id))
        .pluck(WorkflowInstance::id)
        .await?;
    if instances.is_empty() {
        return Ok(false);
    }
    WorkflowWait::query()
        .filter(WorkflowWait::status.eq(WaitStatus::Pending))
        .filter(WorkflowWait::kind.eq(WaitKind::Condition))
        .filter(WorkflowWait::instance_id.is_in(instances))
        .exists()
        .await
}

/// Whether a write to `columns` may move a condition on the subject (PHP
/// `ConditionWaits::affectedBy`).
async fn affected_by(morph: &str, columns: &[&str]) -> bool {
    let Some(kind) = subjects().await.for_morph(morph) else {
        return true;
    };
    if kind.has_dynamic_fields() {
        return true;
    }
    kind.fields
        .iter()
        .any(|field| field.is_relation_path() || columns.contains(&field.attribute()))
}

/// A subject was written: re-check its condition waits; a soft delete counts as a delete.
pub(crate) async fn subject_updated<M: WorkflowSubject + Clone>(event: Event<Updated<M>>) -> laravel::Result<()> {
    let columns: Vec<&str> = event.changes.columns().collect();
    let model = event.model.clone();
    let subject = host(model.clone());
    if let Some(column) = M::DELETED_AT
        && columns.contains(&column)
        && subject.trashed()
    {
        return deleted(subject).await;
    }
    recheck(subject, &columns).await
}

/// Re-checks the condition waits of `subject` after a write to `columns`.
async fn recheck(subject: HostModel, columns: &[&str]) -> laravel::Result<()> {
    if !affected_by(&subject.reference().kind, columns).await {
        return Ok(());
    }
    if condition_waits_exist(&subject.reference()).await? {
        crate::handles::workflows().await.subject_model(subject).touch().await?;
    }
    Ok(())
}

/// A `set_field` wrote `column` (PHP saves the model, so its `updated` hook re-checks the
/// subject's condition waits; the default write runs no model hooks).
pub(crate) async fn subject_written(subject: HostModel, column: &str) -> laravel::Result<()> {
    recheck(subject, &[column]).await
}

/// A subject was deleted: cancel its instances unless `workflows.subjects.on_deleted` keeps them.
pub(crate) async fn subject_deleted<M: WorkflowSubject + Clone>(event: Event<Deleted<M>>) -> laravel::Result<()> {
    deleted(host(event.model.clone())).await
}

async fn deleted(subject: HostModel) -> laravel::Result<()> {
    if WorkflowsConfig::current().subjects_on_deleted == OnDeleted::Cancel {
        crate::handles::workflows()
            .await
            .subject_model(subject)
            .cancel_all(Some("subject_deleted".to_owned()))
            .await?;
    }
    Ok(())
}

//! A recording test double for the workflows API (the PHP `WorkflowsFake`).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value};

use crate::contract::WorkflowsApi;
use crate::data::{
    CreateDefinition, DryRunData, DryRunResult, EmitData, EmitResult, ImportResult, OverlayReport, OwnerExport,
    PruneReport, ReviewFlag, StartData, StartResult, SyncReport, ValidationReport, VersionDiff, WakeReport,
    WebhookDelivery,
};
use crate::enums::WorkflowOperation;
use crate::error::Result;
use crate::manager::WorkflowsManager;
use crate::models::{WorkflowDefinition, WorkflowInstance, WorkflowVersion};
use crate::subjects::HostModel;
use crate::templates::TemplatePayload;
use crate::time::Timestamp;

/// One mutating operation the fake saw, with the context its assertions read.
#[derive(Clone, Default)]
pub struct RecordedOperation {
    /// The operation (`None` only in a default value).
    pub operation: Option<WorkflowOperation>,
    /// The definition key.
    pub key: Option<String>,
    /// The start.
    pub start: Option<StartData>,
    /// The emit.
    pub emit: Option<EmitData>,
    /// The edited graph.
    pub graph: Option<Value>,
    /// The review flag's node.
    pub node: Option<String>,
    /// The review flag's path.
    pub path: Option<String>,
    /// The webhook hook id.
    pub hook: Option<String>,
    /// The webhook delivery's endpoint.
    pub endpoint: Option<String>,
    /// The instance.
    pub instance: Option<crate::keys::WorkflowId>,
    /// The subject.
    pub subject: Option<ModelRef>,
    /// The synced path.
    pub sync_path: Option<PathBuf>,
    /// Whether the sync publishes.
    pub publish: Option<bool>,
    /// The cancel reason.
    pub reason: Option<String>,
    /// The owner.
    pub owner: Option<ModelRef>,
}

impl std::fmt::Debug for RecordedOperation {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RecordedOperation")
            .field("operation", &self.operation)
            .field("key", &self.key)
            .field("instance", &self.instance)
            .field("subject", &self.subject)
            .finish_non_exhaustive()
    }
}

impl RecordedOperation {
    fn of(operation: WorkflowOperation) -> Self {
        Self {
            operation: Some(operation),
            ..Self::default()
        }
    }

    fn keyed(operation: WorkflowOperation, key: &str) -> Self {
        Self {
            key: Some(key.to_owned()),
            ..Self::of(operation)
        }
    }
}

/// A test double for [`WorkflowsApi`]: records every mutating operation and, unless
/// [`passthrough`](Self::passthrough) is on, answers with a stand-in instead of running it.
///
/// Operations that return a stored model (create, edit, publish, retire, activate, restore, …)
/// answer with an unsaved stand-in model (id 0) built from their arguments. Reads (dry runs,
/// validation, diffs, overlays, exports) always run and are not recorded.
///
/// ```ignore
/// let fake = Arc::new(WorkflowsFake::default());
/// app.swap_as(fake.clone() as Arc<dyn WorkflowsApi>);
/// // … run the code under test …
/// fake.assert_started("purchase-approval", None);
/// ```
#[derive(Debug, Default)]
pub struct WorkflowsFake {
    real: WorkflowsManager,
    recorded: Mutex<Vec<RecordedOperation>>,
    passthrough: AtomicBool,
}

fn faked(definition: Option<String>) -> StartResult {
    StartResult {
        instance: None,
        created: false,
        skipped: Some("faked".to_owned()),
        definition,
        refused: None,
    }
}

impl WorkflowsFake {
    /// A fake that records and stands in.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Runs the real operations too (or stops).
    pub fn passthrough(&self, passthrough: bool) -> &Self {
        self.passthrough.store(passthrough, Ordering::SeqCst);
        self
    }

    fn passing(&self) -> bool {
        self.passthrough.load(Ordering::SeqCst)
    }

    fn record(&self, operation: RecordedOperation) {
        self.recorded
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(operation);
    }

    /// The recorded operations (of one kind).
    #[must_use]
    pub fn recorded(&self, operation: Option<WorkflowOperation>) -> Vec<RecordedOperation> {
        self.recorded
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|recorded| operation.is_none_or(|operation| recorded.operation == Some(operation)))
            .cloned()
            .collect()
    }

    fn for_key(&self, operation: WorkflowOperation, key: &str) -> Vec<RecordedOperation> {
        self.recorded(Some(operation))
            .into_iter()
            .filter(|recorded| recorded.key.as_deref() == Some(key))
            .collect()
    }

    fn starts(&self, key: &str, filter: Option<&dyn Fn(&StartData) -> bool>) -> Vec<StartData> {
        self.recorded(Some(WorkflowOperation::Start))
            .into_iter()
            .filter_map(|recorded| recorded.start)
            .filter(|data| data.key == key && filter.is_none_or(|filter| filter(data)))
            .collect()
    }

    fn emits(&self, event: &str, filter: Option<&dyn Fn(&EmitData) -> bool>) -> Vec<EmitData> {
        self.recorded(Some(WorkflowOperation::Emit))
            .into_iter()
            .filter_map(|recorded| recorded.emit)
            .filter(|data| data.event == event && filter.is_none_or(|filter| filter(data)))
            .collect()
    }

    fn concerns(&self, operation: WorkflowOperation, instance: &WorkflowInstance) -> bool {
        self.recorded(Some(operation))
            .iter()
            .any(|recorded| recorded.instance == Some(instance.id))
    }

    fn touches(&self, subject: Option<&ModelRef>) -> usize {
        self.recorded(Some(WorkflowOperation::Touch))
            .iter()
            .filter(|recorded| {
                subject.is_none_or(|subject| crate::subjects::same(recorded.subject.as_ref(), Some(subject)))
            })
            .count()
    }

    /// Asserts `key` was started (matching `filter`).
    ///
    /// # Panics
    ///
    /// When no start matched.
    pub fn assert_started(&self, key: &str, filter: Option<&dyn Fn(&StartData) -> bool>) {
        assert!(
            !self.starts(key, filter).is_empty(),
            "Expected [{key}] to be started, but no start matched."
        );
    }

    /// Asserts `key` was started `times` times (matching `filter`).
    ///
    /// # Panics
    ///
    /// On another count.
    pub fn assert_started_times(&self, key: &str, times: usize, filter: Option<&dyn Fn(&StartData) -> bool>) {
        let count = self.starts(key, filter).len();
        assert_eq!(
            count, times,
            "Expected [{key}] to be started {times} time(s), but it was started {count} time(s)."
        );
    }

    /// Asserts `key` was not started.
    ///
    /// # Panics
    ///
    /// When it was.
    pub fn assert_not_started(&self, key: &str) {
        let count = self.starts(key, None).len();
        assert_eq!(
            count, 0,
            "Expected [{key}] not to be started, but it was started {count} time(s)."
        );
    }

    /// Asserts nothing was started.
    ///
    /// # Panics
    ///
    /// When something was.
    pub fn assert_nothing_started(&self) {
        let count = self.recorded(Some(WorkflowOperation::Start)).len();
        assert_eq!(
            count, 0,
            "Expected nothing to be started, but {count} start(s) were recorded."
        );
    }

    /// Asserts `event` was emitted (matching `filter`).
    ///
    /// # Panics
    ///
    /// When no emit matched.
    pub fn assert_emitted(&self, event: &str, filter: Option<&dyn Fn(&EmitData) -> bool>) {
        assert!(
            !self.emits(event, filter).is_empty(),
            "Expected [{event}] to be emitted, but no emit matched."
        );
    }

    /// Asserts `event` was not emitted.
    ///
    /// # Panics
    ///
    /// When it was.
    pub fn assert_not_emitted(&self, event: &str) {
        let count = self.emits(event, None).len();
        assert_eq!(
            count, 0,
            "Expected [{event}] not to be emitted, but it was emitted {count} time(s)."
        );
    }

    /// Asserts nothing was emitted.
    ///
    /// # Panics
    ///
    /// When something was.
    pub fn assert_nothing_emitted(&self) {
        let count = self.recorded(Some(WorkflowOperation::Emit)).len();
        assert_eq!(
            count, 0,
            "Expected nothing to be emitted, but {count} emit(s) were recorded."
        );
    }

    fn assert_keyed(&self, operation: WorkflowOperation, key: &str, happened: bool, done: &str) {
        let found = !self.for_key(operation, key).is_empty();
        if happened {
            assert!(found, "Expected [{key}] to be {done}, but it was not.");
        } else {
            assert!(!found, "Expected [{key}] not to be {done}, but it was.");
        }
    }

    /// Asserts the definition `key` was created.
    ///
    /// # Panics
    ///
    /// When it wasn't.
    pub fn assert_created(&self, key: &str) {
        self.assert_keyed(WorkflowOperation::CreateDefinition, key, true, "created");
    }

    /// Asserts the definition `key` was not created.
    ///
    /// # Panics
    ///
    /// When it was.
    pub fn assert_not_created(&self, key: &str) {
        self.assert_keyed(WorkflowOperation::CreateDefinition, key, false, "created");
    }

    /// Asserts `key` was edited (with a graph matching `filter`).
    ///
    /// # Panics
    ///
    /// When no edit matched.
    pub fn assert_edited(&self, key: &str, filter: Option<&dyn Fn(&Value) -> bool>) {
        let found = self
            .for_key(WorkflowOperation::Edit, key)
            .iter()
            .any(|recorded| filter.is_none_or(|filter| recorded.graph.as_ref().is_some_and(filter)));
        assert!(found, "Expected [{key}] to be edited, but no edit matched.");
    }

    /// Asserts `key` was not edited.
    ///
    /// # Panics
    ///
    /// When it was.
    pub fn assert_not_edited(&self, key: &str) {
        self.assert_keyed(WorkflowOperation::Edit, key, false, "edited");
    }

    /// Asserts `key` was published.
    ///
    /// # Panics
    ///
    /// When it wasn't.
    pub fn assert_published(&self, key: &str) {
        self.assert_keyed(WorkflowOperation::Publish, key, true, "published");
    }

    /// Asserts `key` was not published.
    ///
    /// # Panics
    ///
    /// When it was.
    pub fn assert_not_published(&self, key: &str) {
        self.assert_keyed(WorkflowOperation::Publish, key, false, "published");
    }

    /// Asserts `key` was retired.
    ///
    /// # Panics
    ///
    /// When it wasn't.
    pub fn assert_retired(&self, key: &str) {
        self.assert_keyed(WorkflowOperation::Retire, key, true, "retired");
    }

    /// Asserts `key` was not retired.
    ///
    /// # Panics
    ///
    /// When it was.
    pub fn assert_not_retired(&self, key: &str) {
        self.assert_keyed(WorkflowOperation::Retire, key, false, "retired");
    }

    /// Asserts `key` was activated.
    ///
    /// # Panics
    ///
    /// When it wasn't.
    pub fn assert_activated(&self, key: &str) {
        self.assert_keyed(WorkflowOperation::Activate, key, true, "activated");
    }

    /// Asserts `key` was not activated.
    ///
    /// # Panics
    ///
    /// When it was.
    pub fn assert_not_activated(&self, key: &str) {
        self.assert_keyed(WorkflowOperation::Activate, key, false, "activated");
    }

    /// Asserts `key` was restored.
    ///
    /// # Panics
    ///
    /// When it wasn't.
    pub fn assert_restored(&self, key: &str) {
        self.assert_keyed(WorkflowOperation::RestoreDefinition, key, true, "restored");
    }

    /// Asserts `key` was not restored.
    ///
    /// # Panics
    ///
    /// When it was.
    pub fn assert_not_restored(&self, key: &str) {
        self.assert_keyed(WorkflowOperation::RestoreDefinition, key, false, "restored");
    }

    /// Asserts the draft of `key` was discarded.
    ///
    /// # Panics
    ///
    /// When it wasn't.
    pub fn assert_draft_discarded(&self, key: &str) {
        let found = !self.for_key(WorkflowOperation::DiscardDraft, key).is_empty();
        assert!(found, "Expected the draft of [{key}] to be discarded, but it was not.");
    }

    /// Asserts the draft of `key` was not discarded.
    ///
    /// # Panics
    ///
    /// When it was.
    pub fn assert_draft_not_discarded(&self, key: &str) {
        let found = !self.for_key(WorkflowOperation::DiscardDraft, key).is_empty();
        assert!(!found, "Expected the draft of [{key}] not to be discarded, but it was.");
    }

    /// Asserts a review flag of `key` was resolved (at `node`/`path`).
    ///
    /// # Panics
    ///
    /// When none matched.
    pub fn assert_flag_resolved(&self, key: &str, node: Option<&str>, path: Option<&str>) {
        let found = self
            .for_key(WorkflowOperation::ResolveFlag, key)
            .iter()
            .any(|recorded| {
                node.is_none_or(|node| recorded.node.as_deref() == Some(node))
                    && path.is_none_or(|path| recorded.path.as_deref() == Some(path))
            });
        assert!(
            found,
            "Expected a review flag of [{key}] to be resolved, but none matched."
        );
    }

    /// Asserts no review flag of `key` was resolved.
    ///
    /// # Panics
    ///
    /// When one was.
    pub fn assert_no_flag_resolved(&self, key: &str) {
        let found = !self.for_key(WorkflowOperation::ResolveFlag, key).is_empty();
        assert!(
            !found,
            "Expected no review flag of [{key}] to be resolved, but one was."
        );
    }

    /// Asserts the webhook of `key` was rotated.
    ///
    /// # Panics
    ///
    /// When it wasn't.
    pub fn assert_webhook_rotated(&self, key: &str) {
        let found = !self.for_key(WorkflowOperation::RotateWebhook, key).is_empty();
        assert!(found, "Expected the webhook of [{key}] to be rotated, but it was not.");
    }

    /// Asserts the webhook of `key` was not rotated.
    ///
    /// # Panics
    ///
    /// When it was.
    pub fn assert_webhook_not_rotated(&self, key: &str) {
        let found = !self.for_key(WorkflowOperation::RotateWebhook, key).is_empty();
        assert!(!found, "Expected the webhook of [{key}] not to be rotated, but it was.");
    }

    /// Asserts a template was imported (as `key`).
    ///
    /// # Panics
    ///
    /// When none was.
    pub fn assert_imported(&self, key: Option<&str>) {
        let imports = match key {
            Some(key) => self.for_key(WorkflowOperation::Import, key),
            None => self.recorded(Some(WorkflowOperation::Import)),
        };
        match key {
            Some(key) => assert!(!imports.is_empty(), "Expected [{key}] to be imported, but it was not."),
            None => assert!(!imports.is_empty(), "Expected a template to be imported, but none was."),
        }
    }

    /// Asserts nothing was imported.
    ///
    /// # Panics
    ///
    /// When something was.
    pub fn assert_nothing_imported(&self) {
        let count = self.recorded(Some(WorkflowOperation::Import)).len();
        assert_eq!(
            count, 0,
            "Expected nothing to be imported, but {count} import(s) were recorded."
        );
    }

    /// Asserts the webhook `hook` was received.
    ///
    /// # Panics
    ///
    /// When it wasn't.
    pub fn assert_webhook_received(&self, hook: &str) {
        let found = self
            .recorded(Some(WorkflowOperation::Webhook))
            .iter()
            .any(|recorded| recorded.hook.as_deref() == Some(hook));
        assert!(found, "Expected webhook [{hook}] to be received, but it was not.");
    }

    /// Asserts the webhook `hook` was not received.
    ///
    /// # Panics
    ///
    /// When it was.
    pub fn assert_webhook_not_received(&self, hook: &str) {
        let found = self
            .recorded(Some(WorkflowOperation::Webhook))
            .iter()
            .any(|recorded| recorded.hook.as_deref() == Some(hook));
        assert!(!found, "Expected webhook [{hook}] not to be received, but it was.");
    }

    /// Asserts a delivery arrived on `endpoint`.
    ///
    /// # Panics
    ///
    /// When none did.
    pub fn assert_webhook_delivery_received(&self, endpoint: &str) {
        let found = self
            .recorded(Some(WorkflowOperation::Webhook))
            .iter()
            .any(|recorded| recorded.endpoint.as_deref() == Some(endpoint));
        assert!(
            found,
            "Expected a webhook delivery on endpoint [{endpoint}], but none was received."
        );
    }

    /// Asserts no delivery arrived on `endpoint`.
    ///
    /// # Panics
    ///
    /// When one did.
    pub fn assert_webhook_delivery_not_received(&self, endpoint: &str) {
        let found = self
            .recorded(Some(WorkflowOperation::Webhook))
            .iter()
            .any(|recorded| recorded.endpoint.as_deref() == Some(endpoint));
        assert!(
            !found,
            "Expected no webhook delivery on endpoint [{endpoint}], but one was received."
        );
    }

    /// Asserts `instance` was retried.
    ///
    /// # Panics
    ///
    /// When it wasn't.
    pub fn assert_retried(&self, instance: &WorkflowInstance) {
        assert!(
            self.concerns(WorkflowOperation::Retry, instance),
            "Expected instance [{}] to be retried, but it was not.",
            instance.ulid
        );
    }

    /// Asserts `instance` was not retried.
    ///
    /// # Panics
    ///
    /// When it was.
    pub fn assert_not_retried(&self, instance: &WorkflowInstance) {
        assert!(
            !self.concerns(WorkflowOperation::Retry, instance),
            "Expected instance [{}] not to be retried, but it was.",
            instance.ulid
        );
    }

    /// Asserts `instance` was cancelled.
    ///
    /// # Panics
    ///
    /// When it wasn't.
    pub fn assert_cancelled(&self, instance: &WorkflowInstance) {
        assert!(
            self.concerns(WorkflowOperation::Cancel, instance),
            "Expected instance [{}] to be cancelled, but it was not.",
            instance.ulid
        );
    }

    /// Asserts `instance` was not cancelled.
    ///
    /// # Panics
    ///
    /// When it was.
    pub fn assert_not_cancelled(&self, instance: &WorkflowInstance) {
        assert!(
            !self.concerns(WorkflowOperation::Cancel, instance),
            "Expected instance [{}] not to be cancelled, but it was.",
            instance.ulid
        );
    }

    /// Asserts workflows were woken (`times` times).
    ///
    /// # Panics
    ///
    /// On another count.
    pub fn assert_woken(&self, times: Option<usize>) {
        let count = self.recorded(Some(WorkflowOperation::Wake)).len();
        match times {
            Some(times) => assert_eq!(
                count, times,
                "Expected workflows to be woken {times} time(s), but they were woken {count} time(s)."
            ),
            None => assert!(count > 0, "Expected workflows to be woken, but wake() was not called."),
        }
    }

    /// Asserts workflows were not woken.
    ///
    /// # Panics
    ///
    /// When they were.
    pub fn assert_not_woken(&self) {
        let count = self.recorded(Some(WorkflowOperation::Wake)).len();
        assert_eq!(
            count, 0,
            "Expected workflows not to be woken, but wake() was called {count} time(s)."
        );
    }

    /// Asserts workflows were pruned.
    ///
    /// # Panics
    ///
    /// When they weren't.
    pub fn assert_pruned(&self) {
        assert!(
            !self.recorded(Some(WorkflowOperation::Prune)).is_empty(),
            "Expected workflows to be pruned, but prune() was not called."
        );
    }

    /// Asserts workflows were not pruned.
    ///
    /// # Panics
    ///
    /// When they were.
    pub fn assert_not_pruned(&self) {
        assert!(
            self.recorded(Some(WorkflowOperation::Prune)).is_empty(),
            "Expected workflows not to be pruned, but prune() was called."
        );
    }

    /// Asserts a subject (`subject`) was touched.
    ///
    /// # Panics
    ///
    /// When it wasn't.
    pub fn assert_touched(&self, subject: Option<&ModelRef>) {
        match subject {
            Some(subject) => assert!(
                self.touches(Some(subject)) > 0,
                "Expected {}#{} to be touched, but it was not.",
                subject.kind,
                subject.id
            ),
            None => assert!(
                self.touches(None) > 0,
                "Expected a subject to be touched, but none was."
            ),
        }
    }

    /// Asserts a subject (`subject`) was not touched.
    ///
    /// # Panics
    ///
    /// When it was.
    pub fn assert_not_touched(&self, subject: Option<&ModelRef>) {
        match subject {
            Some(subject) => assert_eq!(
                self.touches(Some(subject)),
                0,
                "Expected {}#{} not to be touched, but it was.",
                subject.kind,
                subject.id
            ),
            None => assert_eq!(self.touches(None), 0, "Expected no subject to be touched, but one was."),
        }
    }

    /// Asserts definitions were synced (from `path`, with `publish`).
    ///
    /// # Panics
    ///
    /// When no sync matched.
    pub fn assert_synced(&self, path: Option<&std::path::Path>, publish: Option<bool>) {
        let found = self.recorded(Some(WorkflowOperation::Sync)).iter().any(|recorded| {
            path.is_none_or(|path| recorded.sync_path.as_deref() == Some(path))
                && publish.is_none_or(|publish| recorded.publish == Some(publish))
        });
        match path {
            Some(path) => assert!(found, "Expected [{}] to be synced, but it was not.", path.display()),
            None => assert!(found, "Expected definitions to be synced, but sync() was not called."),
        }
    }

    /// Asserts nothing was synced.
    ///
    /// # Panics
    ///
    /// When something was.
    pub fn assert_not_synced(&self) {
        let count = self.recorded(Some(WorkflowOperation::Sync)).len();
        assert_eq!(count, 0, "Expected no sync, but sync() was called {count} time(s).");
    }

    /// Asserts no operation was recorded.
    ///
    /// # Panics
    ///
    /// When one was.
    pub fn assert_nothing_recorded(&self) {
        let names: Vec<&str> = self
            .recorded
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter_map(|recorded| recorded.operation.map(WorkflowOperation::as_str))
            .collect();
        assert!(
            names.is_empty(),
            "Expected no workflow operation, but these were recorded: {}.",
            names.join(", ")
        );
    }
}

#[async_trait]
impl WorkflowsApi for WorkflowsFake {
    async fn start(&self, data: StartData) -> Result<StartResult> {
        self.record(RecordedOperation {
            key: Some(data.key.clone()),
            start: Some(data.clone()),
            ..RecordedOperation::of(WorkflowOperation::Start)
        });
        if self.passing() {
            return self.real.start(data).await;
        }
        Ok(faked(Some(data.key)))
    }

    async fn emit(&self, data: EmitData) -> Result<EmitResult> {
        self.record(RecordedOperation {
            emit: Some(data.clone()),
            ..RecordedOperation::of(WorkflowOperation::Emit)
        });
        if self.passing() {
            return self.real.emit(data).await;
        }
        Ok(EmitResult::default())
    }

    async fn signal(&self, key: String, subject: Option<HostModel>, payload: Map<String, Value>) -> Result<i64> {
        self.record(RecordedOperation {
            key: Some(key.clone()),
            subject: subject.as_ref().map(|subject| subject.reference()),
            ..RecordedOperation::of(WorkflowOperation::Signal)
        });
        if self.passing() {
            return self.real.signal(key, subject, payload).await;
        }
        Ok(0)
    }

    async fn wake(&self, now: Option<Timestamp>) -> Result<WakeReport> {
        self.record(RecordedOperation::of(WorkflowOperation::Wake));
        if self.passing() {
            return self.real.wake(now).await;
        }
        Ok(WakeReport::default())
    }

    async fn prune(&self) -> Result<PruneReport> {
        self.record(RecordedOperation::of(WorkflowOperation::Prune));
        if self.passing() {
            return self.real.prune().await;
        }
        Ok(PruneReport::default())
    }

    async fn create_definition(&self, data: CreateDefinition) -> Result<WorkflowDefinition> {
        self.record(RecordedOperation {
            owner: data.owner.clone(),
            ..RecordedOperation::keyed(WorkflowOperation::CreateDefinition, &data.key)
        });
        if self.passing() {
            return self.real.create_definition(data).await;
        }
        Ok(stand_in::definition(
            &data.key,
            Some(&data.name),
            data.owner.as_ref(),
            data.subject_type.as_deref(),
            data.description.as_deref(),
        ))
    }

    async fn restore_definition(&self, key: String, owner: Option<ModelRef>) -> Result<WorkflowDefinition> {
        self.record(RecordedOperation {
            owner: owner.clone(),
            ..RecordedOperation::keyed(WorkflowOperation::RestoreDefinition, &key)
        });
        if self.passing() {
            return self.real.restore_definition(key, owner).await;
        }
        Ok(stand_in::definition(&key, None, owner.as_ref(), None, None))
    }

    async fn edit(
        &self,
        definition: WorkflowDefinition,
        graph: Value,
        expected_checksum: Option<String>,
    ) -> Result<WorkflowVersion> {
        self.record(RecordedOperation {
            graph: Some(graph.clone()),
            ..RecordedOperation::keyed(WorkflowOperation::Edit, &definition.key)
        });
        if self.passing() {
            return self.real.edit(definition, graph, expected_checksum).await;
        }
        Ok(stand_in::version(graph))
    }

    async fn discard_draft(&self, definition: WorkflowDefinition) -> Result<WorkflowDefinition> {
        self.record(RecordedOperation::keyed(
            WorkflowOperation::DiscardDraft,
            &definition.key,
        ));
        if self.passing() {
            return self.real.discard_draft(definition).await;
        }
        Ok(stand_in::of(definition))
    }

    async fn publish(&self, definition: WorkflowDefinition, by: Option<ModelRef>) -> Result<WorkflowVersion> {
        self.record(RecordedOperation::keyed(WorkflowOperation::Publish, &definition.key));
        if self.passing() {
            return self.real.publish(definition, by).await;
        }
        Ok(stand_in::version(stand_in::draft_graph(&definition).await))
    }

    async fn retire(&self, definition: WorkflowDefinition) -> Result<WorkflowDefinition> {
        self.record(RecordedOperation::keyed(WorkflowOperation::Retire, &definition.key));
        if self.passing() {
            return self.real.retire(definition).await;
        }
        Ok(stand_in::of(definition))
    }

    async fn activate(&self, definition: WorkflowDefinition) -> Result<WorkflowDefinition> {
        self.record(RecordedOperation::keyed(WorkflowOperation::Activate, &definition.key));
        if self.passing() {
            return self.real.activate(definition).await;
        }
        Ok(stand_in::of(definition))
    }

    async fn resolve_flag(
        &self,
        definition: WorkflowDefinition,
        node: String,
        path: String,
    ) -> Result<WorkflowVersion> {
        self.record(RecordedOperation {
            node: Some(node.clone()),
            path: Some(path.clone()),
            ..RecordedOperation::keyed(WorkflowOperation::ResolveFlag, &definition.key)
        });
        if self.passing() {
            return self.real.resolve_flag(definition, node, path).await;
        }
        Ok(stand_in::version(stand_in::draft_graph(&definition).await))
    }

    async fn rotate_webhook(&self, definition: WorkflowDefinition) -> Result<WorkflowDefinition> {
        self.record(RecordedOperation::keyed(
            WorkflowOperation::RotateWebhook,
            &definition.key,
        ));
        if self.passing() {
            return self.real.rotate_webhook(definition).await;
        }
        Ok(stand_in::of(definition))
    }

    async fn sync(&self, path: PathBuf, owner: Option<ModelRef>, publish: bool, dry_run: bool) -> Result<SyncReport> {
        self.record(RecordedOperation {
            sync_path: Some(path.clone()),
            publish: Some(publish),
            owner: owner.clone(),
            ..RecordedOperation::of(WorkflowOperation::Sync)
        });
        if self.passing() {
            return self.real.sync(path, owner, publish, dry_run).await;
        }
        Ok(SyncReport {
            dry_run,
            ..SyncReport::default()
        })
    }

    async fn import(
        &self,
        template: TemplatePayload,
        owner: Option<ModelRef>,
        key: Option<String>,
    ) -> Result<ImportResult> {
        let recorded_key = key.clone().unwrap_or_else(|| template.key.clone());
        self.record(RecordedOperation {
            owner: owner.clone(),
            ..RecordedOperation::keyed(WorkflowOperation::Import, &recorded_key)
        });
        if self.passing() {
            return self.real.import(template, owner, key).await;
        }
        Ok(ImportResult {
            definition: stand_in::definition(&recorded_key, Some(&template.name), owner.as_ref(), None, None),
            version: stand_in::version(template.graph),
            flags: Vec::new(),
            id_map: std::collections::BTreeMap::new(),
        })
    }

    async fn retry(&self, instance: WorkflowInstance) -> Result<WorkflowInstance> {
        self.record(RecordedOperation {
            instance: Some(instance.id),
            ..RecordedOperation::of(WorkflowOperation::Retry)
        });
        if self.passing() {
            return self.real.retry(instance).await;
        }
        Ok(instance)
    }

    async fn cancel(&self, instance: WorkflowInstance, reason: Option<String>) -> Result<WorkflowInstance> {
        self.record(RecordedOperation {
            instance: Some(instance.id),
            reason: reason.clone(),
            ..RecordedOperation::of(WorkflowOperation::Cancel)
        });
        if self.passing() {
            return self.real.cancel(instance, reason).await;
        }
        Ok(instance)
    }

    async fn touch(&self, subject: HostModel) -> Result<i64> {
        self.record(RecordedOperation {
            subject: Some(subject.reference()),
            ..RecordedOperation::of(WorkflowOperation::Touch)
        });
        if self.passing() {
            return self.real.touch(subject).await;
        }
        Ok(0)
    }

    async fn webhook(
        &self,
        hook: String,
        payload: Map<String, Value>,
        headers: Vec<(String, String)>,
    ) -> Result<StartResult> {
        self.record(RecordedOperation {
            hook: Some(hook.clone()),
            ..RecordedOperation::of(WorkflowOperation::Webhook)
        });
        if self.passing() {
            return self.real.webhook(hook, payload, headers).await;
        }
        Ok(faked(None))
    }

    async fn delivery(&self, delivery: WebhookDelivery) -> Result<StartResult> {
        self.record(RecordedOperation {
            endpoint: Some(delivery.endpoint.clone()),
            ..RecordedOperation::of(WorkflowOperation::Webhook)
        });
        if self.passing() {
            return self.real.delivery(delivery).await;
        }
        Ok(faked(None))
    }

    async fn dry_run(&self, data: DryRunData) -> Result<DryRunResult> {
        self.real.dry_run(data).await
    }

    async fn validate(
        &self,
        graph: Value,
        subject_type: Option<String>,
        owner: Option<ModelRef>,
        review_flags: Vec<ReviewFlag>,
        definition_key: Option<String>,
    ) -> Result<ValidationReport> {
        self.real
            .validate(graph, subject_type, owner, review_flags, definition_key)
            .await
    }

    async fn diff(&self, from: WorkflowVersion, to: WorkflowVersion) -> Result<VersionDiff> {
        self.real.diff(from, to).await
    }

    async fn overlay(&self, version: WorkflowVersion) -> Result<OverlayReport> {
        self.real.overlay(version).await
    }

    async fn export(&self, version: WorkflowVersion) -> Result<TemplatePayload> {
        self.real.export(version).await
    }

    async fn export_owner(&self, owner: ModelRef) -> Result<OwnerExport> {
        self.real.export_owner(owner).await
    }
}

/// What a faked mutation returns (the PHP `StandIns`): unsaved models (`id` 0) carrying what the
/// call identified. Assert with the fake, never on the database.
mod stand_in {
    use package_toolkit_for_rust_laravel::reference::ModelRef;
    use serde_json::Value;

    use laravel::model::BelongsTo;

    use crate::enums::{ActorMode, DefinitionStatus, TriggerType, VersionStatus};
    use crate::models::{WorkflowDefinition, WorkflowVersion};

    pub(super) fn definition(
        key: &str,
        name: Option<&str>,
        owner: Option<&ModelRef>,
        subject_type: Option<&str>,
        description: Option<&str>,
    ) -> WorkflowDefinition {
        WorkflowDefinition {
            id: crate::keys::WorkflowId::default(),
            key: key.to_owned(),
            name: name.unwrap_or(key).to_owned(),
            description: description.map(str::to_owned),
            owner_type: owner.map(|owner| owner.kind.clone()),
            owner_id: None,
            owner_scope: crate::subjects::scope(owner),
            subject_key: subject_type.map(str::to_owned),
            status: DefinitionStatus::Draft,
            current_version_id: None,
            webhook_id: None,
            created_at: None,
            updated_at: None,
            deleted_at: None,
            __connection: laravel::model::__Connection::default(),
        }
    }

    /// An unsaved copy of a stored definition: nothing changed.
    pub(super) fn of(definition: WorkflowDefinition) -> WorkflowDefinition {
        WorkflowDefinition {
            id: crate::keys::WorkflowId::default(),
            ..definition
        }
    }

    pub(super) fn version(graph: Value) -> WorkflowVersion {
        let settings = graph
            .get("settings")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        WorkflowVersion {
            id: crate::keys::WorkflowId::default(),
            definition_id: crate::keys::WorkflowId::default(),
            number: 0,
            status: VersionStatus::Draft,
            schema_version: crate::graph::SCHEMA.to_owned(),
            checksum: crate::graph::checksum(&graph),
            trigger: Value::Array(Vec::new()),
            trigger_type: TriggerType::Manual,
            trigger_key: None,
            actor_mode: ActorMode::System,
            settings,
            graph,
            review_flags: None,
            published_at: None,
            publisher_type: None,
            publisher_id: None,
            schedule_cursor_at: None,
            created_at: None,
            updated_at: None,
            deleted_at: None,
            // What `#[model]` itself fills in for a row without its relation loaded.
            definition: BelongsTo::__named("WorkflowVersion::definition"),
            __connection: laravel::model::__Connection::default(),
        }
    }

    /// The stored draft's graph (empty without one).
    pub(super) async fn draft_graph(definition: &WorkflowDefinition) -> Value {
        crate::models::WorkflowVersion::query()
            .filter(crate::models::WorkflowVersion::definition_id.eq(definition.id))
            .filter(crate::models::WorkflowVersion::status.eq(VersionStatus::Draft))
            .first()
            .await
            .ok()
            .flatten()
            .map_or_else(|| Value::Array(Vec::new()), |draft| draft.graph)
    }
}

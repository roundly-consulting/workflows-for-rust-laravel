//! The package's API as a contract, so a test can swap in [`WorkflowsFake`](crate::WorkflowsFake).

use std::path::PathBuf;

use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value};

use crate::data::{
    CreateDefinition, DryRunData, DryRunResult, EmitData, EmitResult, ImportResult, OverlayReport, OwnerExport,
    PruneReport, ReviewFlag, StartData, StartResult, SyncReport, ValidationReport, VersionDiff, WakeReport,
    WebhookDelivery,
};
use crate::error::Result;
use crate::models::{WorkflowDefinition, WorkflowInstance, WorkflowVersion};
use crate::subjects::HostModel;
use crate::templates::TemplatePayload;
use crate::time::Timestamp;

/// Everything the package does (the PHP `WorkflowsManager`'s operations). Host code reaches it
/// through [`workflows()`](crate::workflows), whose handles and accessors call these methods.
#[async_trait]
pub trait WorkflowsApi: Send + Sync {
    /// Starts an instance.
    ///
    /// # Errors
    ///
    /// An unknown or inactive definition, bad input, a subject or owner mismatch, a query failure.
    async fn start(&self, data: StartData) -> Result<StartResult>;

    /// Emits an event: starts the definitions it triggers and resumes the waits on it.
    ///
    /// # Errors
    ///
    /// An invalid event key, or a query failure (per-definition failures land in the result).
    async fn emit(&self, data: EmitData) -> Result<EmitResult>;

    /// Signals the waits on `key` (internal events).
    ///
    /// # Errors
    ///
    /// A query failure.
    async fn signal(&self, key: String, subject: Option<HostModel>, payload: Map<String, Value>) -> Result<i64>;

    /// One wake pass.
    ///
    /// # Errors
    ///
    /// A query failure.
    async fn wake(&self, now: Option<Timestamp>) -> Result<WakeReport>;

    /// Prunes ended instances, expired keys and old dry runs.
    ///
    /// # Errors
    ///
    /// A query failure.
    async fn prune(&self) -> Result<PruneReport>;

    /// Creates a definition with an empty draft.
    ///
    /// # Errors
    ///
    /// An invalid or taken key, an unknown subject type, a query failure.
    async fn create_definition(&self, data: CreateDefinition) -> Result<WorkflowDefinition>;

    /// Restores a soft-deleted definition.
    ///
    /// # Errors
    ///
    /// An unknown key, a query failure.
    async fn restore_definition(&self, key: String, owner: Option<ModelRef>) -> Result<WorkflowDefinition>;

    /// Saves the draft graph.
    ///
    /// # Errors
    ///
    /// A structurally invalid graph, a checksum conflict, a query failure.
    async fn edit(
        &self,
        definition: WorkflowDefinition,
        graph: Value,
        expected_checksum: Option<String>,
    ) -> Result<WorkflowVersion>;

    /// Discards the draft.
    ///
    /// # Errors
    ///
    /// No draft, a query failure.
    async fn discard_draft(&self, definition: WorkflowDefinition) -> Result<WorkflowDefinition>;

    /// Publishes the draft.
    ///
    /// # Errors
    ///
    /// No draft, an invalid graph, a query failure.
    async fn publish(&self, definition: WorkflowDefinition, by: Option<ModelRef>) -> Result<WorkflowVersion>;

    /// Retires a definition.
    ///
    /// # Errors
    ///
    /// A query failure.
    async fn retire(&self, definition: WorkflowDefinition) -> Result<WorkflowDefinition>;

    /// Re-activates a definition.
    ///
    /// # Errors
    ///
    /// Never published, a query failure.
    async fn activate(&self, definition: WorkflowDefinition) -> Result<WorkflowDefinition>;

    /// Resolves an import review flag.
    ///
    /// # Errors
    ///
    /// No draft, a query failure.
    async fn resolve_flag(&self, definition: WorkflowDefinition, node: String, path: String)
    -> Result<WorkflowVersion>;

    /// Rotates a webhook definition's hook id.
    ///
    /// # Errors
    ///
    /// A query failure.
    async fn rotate_webhook(&self, definition: WorkflowDefinition) -> Result<WorkflowDefinition>;

    /// Syncs definitions from template files.
    ///
    /// # Errors
    ///
    /// A query failure.
    async fn sync(&self, path: PathBuf, owner: Option<ModelRef>, publish: bool, dry_run: bool) -> Result<SyncReport>;

    /// Imports a template.
    ///
    /// # Errors
    ///
    /// An invalid template, the create failing.
    async fn import(
        &self,
        template: TemplatePayload,
        owner: Option<ModelRef>,
        key: Option<String>,
    ) -> Result<ImportResult>;

    /// Retries a failed instance.
    ///
    /// # Errors
    ///
    /// Not retryable, a query failure.
    async fn retry(&self, instance: WorkflowInstance) -> Result<WorkflowInstance>;

    /// Cancels an instance.
    ///
    /// # Errors
    ///
    /// Not cancellable, a query failure.
    async fn cancel(&self, instance: WorkflowInstance, reason: Option<String>) -> Result<WorkflowInstance>;

    /// Re-checks the waits of a subject's instances (after it changed).
    ///
    /// # Errors
    ///
    /// A query failure.
    async fn touch(&self, subject: HostModel) -> Result<i64>;

    /// Receives a webhook on `hook`.
    ///
    /// # Errors
    ///
    /// An unknown hook, a bad payload, a query failure.
    async fn webhook(
        &self,
        hook: String,
        payload: Map<String, Value>,
        headers: Vec<(String, String)>,
    ) -> Result<StartResult>;

    /// Receives a delivery from the webhooks package (the W-28 bridge).
    ///
    /// # Errors
    ///
    /// An unknown endpoint, a query failure.
    async fn delivery(&self, delivery: WebhookDelivery) -> Result<StartResult>;

    /// Dry-runs a graph.
    ///
    /// # Errors
    ///
    /// A query failure.
    async fn dry_run(&self, data: DryRunData) -> Result<DryRunResult>;

    /// Validates a graph.
    ///
    /// # Errors
    ///
    /// The host's dynamic fields failing to resolve for `owner`.
    async fn validate(
        &self,
        graph: Value,
        subject_type: Option<String>,
        owner: Option<ModelRef>,
        review_flags: Vec<ReviewFlag>,
        definition_key: Option<String>,
    ) -> Result<ValidationReport>;

    /// Diffs two versions.
    ///
    /// # Errors
    ///
    /// Versions of different definitions.
    async fn diff(&self, from: WorkflowVersion, to: WorkflowVersion) -> Result<VersionDiff>;

    /// Counts a version's instances per node.
    ///
    /// # Errors
    ///
    /// A query failure.
    async fn overlay(&self, version: WorkflowVersion) -> Result<OverlayReport>;

    /// Exports a version as a template.
    ///
    /// # Errors
    ///
    /// Its definition is gone, a query failure.
    async fn export(&self, version: WorkflowVersion) -> Result<TemplatePayload>;

    /// Exports everything stored for an owner.
    ///
    /// # Errors
    ///
    /// A query failure.
    async fn export_owner(&self, owner: ModelRef) -> Result<OwnerExport>;
}

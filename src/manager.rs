//! The package's API: thin methods that run an action each.

use std::path::PathBuf;

use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value};

use crate::actions::definitions::{
    ActivateDefinition, CreateDefinition, DiscardDraft, PublishVersion, ResolveReviewFlag, RestoreDefinition,
    RetireDefinition, RotateWebhook, SaveDraft, SyncDefinitions,
};
use crate::actions::dry_run::DryRun;
use crate::actions::instances::{
    CancelInstance, EmitEvent, ReceiveWebhook, ReceiveWebhookDelivery, RetryInstance, Signal, StartInstance,
    TouchSubject,
};
use crate::actions::maintenance::Prune;
use crate::actions::owners::ExportOwner;
use crate::actions::versions::{DiffVersions, ExportTemplate, ImportTemplate, Overlay, ValidateGraph};
use crate::actions::wake::Wake;
use crate::contract::WorkflowsApi;
use crate::data::{
    CreateDefinition as CreateDefinitionData, DryRunData, DryRunResult, EmitData, EmitResult, ImportResult,
    OverlayReport, OwnerExport, PruneReport, ReviewFlag, StartData, StartResult, SyncReport, ValidationReport,
    VersionDiff, WakeReport, WebhookDelivery,
};
use crate::error::Result;
use crate::models::{WorkflowDefinition, WorkflowInstance, WorkflowVersion};
use crate::subjects::HostModel;
use crate::templates::TemplatePayload;
use crate::time::Timestamp;

/// `Ok` inside a running application; outside one, the API answers
/// [`NoApplication`](package_toolkit_for_rust_laravel::app::NoApplication) instead of panicking.
fn running() -> Result<()> {
    Ok(package_toolkit_for_rust_laravel::app::ensure_running("workflows()")?)
}

/// The package's API, bound as `dyn WorkflowsApi` by the provider.
#[derive(Debug, Clone, Copy, Default)]
pub struct WorkflowsManager;

#[async_trait]
impl WorkflowsApi for WorkflowsManager {
    async fn start(&self, data: StartData) -> Result<StartResult> {
        running()?;
        Box::pin(StartInstance::new().execute(data)).await
    }

    async fn emit(&self, data: EmitData) -> Result<EmitResult> {
        running()?;
        Box::pin(EmitEvent::new().execute(data)).await
    }

    async fn signal(&self, key: String, subject: Option<HostModel>, payload: Map<String, Value>) -> Result<i64> {
        running()?;
        Box::pin(Signal::new().execute(&key, subject.as_ref(), payload, None)).await
    }

    async fn wake(&self, now: Option<Timestamp>) -> Result<WakeReport> {
        running()?;
        Box::pin(Wake::new().execute(now, None)).await
    }

    async fn prune(&self) -> Result<PruneReport> {
        running()?;
        Prune::new().execute().await
    }

    async fn create_definition(&self, data: CreateDefinitionData) -> Result<WorkflowDefinition> {
        running()?;
        CreateDefinition::new().execute(data).await
    }

    async fn restore_definition(&self, key: String, owner: Option<ModelRef>) -> Result<WorkflowDefinition> {
        running()?;
        RestoreDefinition::new().execute(&key, owner.as_ref()).await
    }

    async fn edit(
        &self,
        definition: WorkflowDefinition,
        graph: Value,
        expected_checksum: Option<String>,
    ) -> Result<WorkflowVersion> {
        running()?;
        SaveDraft::new()
            .execute(&definition, &graph, expected_checksum.as_deref())
            .await
    }

    async fn discard_draft(&self, definition: WorkflowDefinition) -> Result<WorkflowDefinition> {
        running()?;
        DiscardDraft::new().execute(&definition).await
    }

    async fn publish(&self, definition: WorkflowDefinition, by: Option<ModelRef>) -> Result<WorkflowVersion> {
        running()?;
        Box::pin(PublishVersion::new().execute(&definition, by)).await
    }

    async fn retire(&self, definition: WorkflowDefinition) -> Result<WorkflowDefinition> {
        running()?;
        RetireDefinition::new().execute(&definition).await
    }

    async fn activate(&self, definition: WorkflowDefinition) -> Result<WorkflowDefinition> {
        running()?;
        ActivateDefinition::new().execute(&definition).await
    }

    async fn resolve_flag(
        &self,
        definition: WorkflowDefinition,
        node: String,
        path: String,
    ) -> Result<WorkflowVersion> {
        running()?;
        ResolveReviewFlag::new().execute(&definition, &node, &path).await
    }

    async fn rotate_webhook(&self, definition: WorkflowDefinition) -> Result<WorkflowDefinition> {
        running()?;
        RotateWebhook::new().execute(&definition).await
    }

    async fn sync(&self, path: PathBuf, owner: Option<ModelRef>, publish: bool, dry_run: bool) -> Result<SyncReport> {
        running()?;
        Box::pin(SyncDefinitions::new().execute(&path, owner, publish, dry_run)).await
    }

    async fn import(
        &self,
        template: TemplatePayload,
        owner: Option<ModelRef>,
        key: Option<String>,
    ) -> Result<ImportResult> {
        running()?;
        Box::pin(ImportTemplate::new().execute(&template, owner, key.as_deref())).await
    }

    async fn retry(&self, instance: WorkflowInstance) -> Result<WorkflowInstance> {
        running()?;
        Box::pin(RetryInstance::new().execute(instance)).await
    }

    async fn cancel(&self, instance: WorkflowInstance, reason: Option<String>) -> Result<WorkflowInstance> {
        running()?;
        Box::pin(CancelInstance::new().execute(instance, reason)).await
    }

    async fn touch(&self, subject: HostModel) -> Result<i64> {
        running()?;
        Box::pin(TouchSubject::new().execute(&subject)).await
    }

    async fn webhook(
        &self,
        hook: String,
        payload: Map<String, Value>,
        headers: Vec<(String, String)>,
    ) -> Result<StartResult> {
        running()?;
        Box::pin(ReceiveWebhook::new().execute(&hook, payload, &headers)).await
    }

    async fn delivery(&self, delivery: WebhookDelivery) -> Result<StartResult> {
        running()?;
        Box::pin(ReceiveWebhookDelivery::new().execute(delivery)).await
    }

    async fn dry_run(&self, data: DryRunData) -> Result<DryRunResult> {
        running()?;
        Box::pin(DryRun::new().execute(data)).await
    }

    async fn validate(
        &self,
        graph: Value,
        subject_type: Option<String>,
        owner: Option<ModelRef>,
        review_flags: Vec<ReviewFlag>,
        definition_key: Option<String>,
    ) -> Result<ValidationReport> {
        ValidateGraph::new()
            .execute(
                &graph,
                subject_type.as_deref(),
                owner.as_ref(),
                &review_flags,
                definition_key.as_deref(),
            )
            .await
    }

    async fn diff(&self, from: WorkflowVersion, to: WorkflowVersion) -> Result<VersionDiff> {
        DiffVersions::new().execute(&from, &to)
    }

    async fn overlay(&self, version: WorkflowVersion) -> Result<OverlayReport> {
        running()?;
        Overlay::new().execute(&version).await
    }

    async fn export(&self, version: WorkflowVersion) -> Result<TemplatePayload> {
        running()?;
        ExportTemplate::new().execute(&version).await
    }

    async fn export_owner(&self, owner: ModelRef) -> Result<OwnerExport> {
        running()?;
        ExportOwner::new().execute(&owner).await
    }
}

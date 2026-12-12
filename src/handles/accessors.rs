use std::collections::BTreeMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;

use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value};

use super::{PendingDryRun, Workflows};
use crate::calendars::BusinessCalendar;
use crate::config::WorkflowsConfig;
use crate::data::{
    CatalogueEntry, CatalogueExport, CreateDefinition, ImportResult, InstanceDetail, OverlayReport, OwnerExport,
    StartResult, SyncReport, ValidationReport, VersionDiff, WebhookDelivery,
};
use crate::engine::definitions;
use crate::enums::{EscalationStatus, InstanceStatus, WaitStatus};
use crate::error::{Result, WorkflowsError};
use crate::graph::build::GraphBuilder;
use crate::listeners::EventMappings;
use crate::models::{StepRun, WorkflowDefinition, WorkflowEscalation, WorkflowInstance, WorkflowVersion, WorkflowWait};
use crate::steps::{ADAPTERS, StepType, catalogue};
use crate::subjects::{SubjectType, WorkflowSubject, subjects};
use crate::templates::TemplatePayload;

/// Definitions (the PHP `DefinitionsAccessor`).
#[derive(Debug, Clone)]
pub struct DefinitionsAccessor {
    workflows: Workflows,
}

impl DefinitionsAccessor {
    pub(crate) fn new(workflows: Workflows) -> Self {
        Self { workflows }
    }

    /// Creates the definition `key` named `name`.
    ///
    /// # Errors
    ///
    /// As [`WorkflowsApi::create_definition`](crate::WorkflowsApi::create_definition).
    pub async fn create(
        &self,
        key: impl Into<String>,
        name: impl Into<String>,
        subject_type: Option<String>,
        owner: Option<ModelRef>,
    ) -> Result<WorkflowDefinition> {
        let mut data = CreateDefinition::new(key, name).owner(owner);
        data.subject_type = subject_type;
        self.create_with(data).await
    }

    /// Creates a definition.
    ///
    /// # Errors
    ///
    /// As [`WorkflowsApi::create_definition`](crate::WorkflowsApi::create_definition).
    pub async fn create_with(&self, data: CreateDefinition) -> Result<WorkflowDefinition> {
        self.workflows.api().create_definition(data).await
    }

    /// The definition `key` of `owner`.
    ///
    /// # Errors
    ///
    /// A query failure.
    pub async fn find(&self, key: &str, owner: Option<&ModelRef>) -> Result<Option<WorkflowDefinition>> {
        Ok(definitions::query(owner, false)
            .filter(WorkflowDefinition::key.eq(key.to_owned()))
            .first()
            .await?)
    }

    /// Whether the definition `key` of `owner` exists.
    ///
    /// # Errors
    ///
    /// A query failure.
    pub async fn exists(&self, key: &str, owner: Option<&ModelRef>) -> Result<bool> {
        definitions::exists(key, owner).await
    }

    /// Every definition of `owner`, by key.
    ///
    /// # Errors
    ///
    /// A query failure.
    pub async fn all(&self, owner: Option<&ModelRef>) -> Result<Vec<WorkflowDefinition>> {
        Ok(definitions::query(owner, false)
            .order_by(WorkflowDefinition::key.asc())
            .get()
            .await?)
    }

    /// Syncs definitions from `path` (default: `workflows.sync.path`).
    ///
    /// # Errors
    ///
    /// As [`WorkflowsApi::sync`](crate::WorkflowsApi::sync).
    pub async fn sync(
        &self,
        path: Option<PathBuf>,
        owner: Option<ModelRef>,
        publish: bool,
        dry_run: bool,
    ) -> Result<SyncReport> {
        let path = path.unwrap_or_else(|| WorkflowsConfig::current().sync_dir());
        self.workflows.api().sync(path, owner, publish, dry_run).await
    }

    /// Restores the soft-deleted definition `key`.
    ///
    /// # Errors
    ///
    /// As [`WorkflowsApi::restore_definition`](crate::WorkflowsApi::restore_definition).
    pub async fn restore(&self, key: impl Into<String>, owner: Option<ModelRef>) -> Result<WorkflowDefinition> {
        self.workflows.api().restore_definition(key.into(), owner).await
    }
}

/// Versions (the PHP `VersionsAccessor`).
#[derive(Debug, Clone)]
pub struct VersionsAccessor {
    workflows: Workflows,
}

impl VersionsAccessor {
    pub(crate) fn new(workflows: Workflows) -> Self {
        Self { workflows }
    }

    /// Validates `graph`.
    ///
    /// # Errors
    ///
    /// The host's dynamic fields failing to resolve for `owner`.
    pub async fn validate(
        &self,
        graph: Value,
        subject_type: Option<String>,
        owner: Option<ModelRef>,
    ) -> Result<ValidationReport> {
        self.workflows
            .api()
            .validate(graph, subject_type, owner, Vec::new(), None)
            .await
    }

    /// Validates a built graph.
    ///
    /// # Errors
    ///
    /// As [`validate`](Self::validate).
    pub async fn validate_built(
        &self,
        graph: &GraphBuilder,
        subject_type: Option<String>,
        owner: Option<ModelRef>,
    ) -> Result<ValidationReport> {
        self.validate(graph.to_value(), subject_type, owner).await
    }

    /// Diffs two versions.
    ///
    /// # Errors
    ///
    /// As [`WorkflowsApi::diff`](crate::WorkflowsApi::diff).
    pub async fn diff(&self, from: WorkflowVersion, to: WorkflowVersion) -> Result<VersionDiff> {
        self.workflows.api().diff(from, to).await
    }

    /// The version's instances per node.
    ///
    /// # Errors
    ///
    /// As [`WorkflowsApi::overlay`](crate::WorkflowsApi::overlay).
    pub async fn overlay(&self, version: WorkflowVersion) -> Result<OverlayReport> {
        self.workflows.api().overlay(version).await
    }

    /// Exports a version.
    ///
    /// # Errors
    ///
    /// As [`WorkflowsApi::export`](crate::WorkflowsApi::export).
    pub async fn export(&self, version: WorkflowVersion) -> Result<TemplatePayload> {
        self.workflows.api().export(version).await
    }

    /// Imports a template.
    ///
    /// # Errors
    ///
    /// As [`WorkflowsApi::import`](crate::WorkflowsApi::import).
    pub async fn import(
        &self,
        template: TemplatePayload,
        owner: Option<ModelRef>,
        key: Option<String>,
    ) -> Result<ImportResult> {
        self.workflows.api().import(template, owner, key).await
    }

    /// Imports a template document.
    ///
    /// # Errors
    ///
    /// [`WorkflowsError::InvalidTemplate`], as [`import`](Self::import).
    pub async fn import_value(
        &self,
        payload: &Value,
        owner: Option<ModelRef>,
        key: Option<String>,
    ) -> Result<ImportResult> {
        self.import(TemplatePayload::from_value(payload)?, owner, key).await
    }

    /// A dry run of `version`.
    ///
    /// # Errors
    ///
    /// [`WorkflowsError::InvalidTemplate`] when its definition is gone, a query failure.
    pub async fn dry_run(&self, version: &WorkflowVersion) -> Result<PendingDryRun> {
        let definition = WorkflowDefinition::query()
            .filter(WorkflowDefinition::id.eq(version.definition_id))
            .first()
            .await?
            .ok_or_else(|| WorkflowsError::InvalidTemplate {
                reason: "definition".to_owned(),
            })?;
        Ok(PendingDryRun::new(
            self.workflows.clone(),
            definition,
            version.graph.clone(),
            Some(version.id),
        ))
    }

    /// A dry run of an unsaved `graph` as `definition`.
    #[must_use]
    pub fn dry_run_graph(&self, graph: Value, definition: WorkflowDefinition) -> PendingDryRun {
        PendingDryRun::new(self.workflows.clone(), definition, graph, None)
    }
}

fn is_ulid(id: &str) -> bool {
    id.len() == 26
        && id.as_bytes().first().is_some_and(|first| (b'0'..=b'7').contains(first))
        && id.bytes().all(|byte| {
            byte.is_ascii_digit()
                || (byte.is_ascii_alphabetic() && !matches!(byte.to_ascii_uppercase(), b'I' | b'L' | b'O' | b'U'))
        })
}

/// Instances (the PHP `InstancesAccessor`).
#[derive(Debug, Clone)]
pub struct InstancesAccessor {
    workflows: Workflows,
}

impl InstancesAccessor {
    pub(crate) fn new(workflows: Workflows) -> Self {
        Self { workflows }
    }

    /// The instance with the ulid or key `id`.
    ///
    /// # Errors
    ///
    /// A query failure.
    pub async fn find(&self, id: &str) -> Result<Option<WorkflowInstance>> {
        if is_ulid(id)
            && let Some(instance) = WorkflowInstance::query()
                .filter(WorkflowInstance::ulid.eq(id.to_uppercase()))
                .filter(WorkflowInstance::deleted_at.is_null())
                .first()
                .await?
        {
            return Ok(Some(instance));
        }
        // Never hand the database a value its key column can't hold (PostgreSQL refuses it).
        let Some(key) = crate::keys::id_text(id) else {
            return Ok(None);
        };
        Ok(WorkflowInstance::query()
            .filter(WorkflowInstance::id.eq(key))
            .filter(WorkflowInstance::deleted_at.is_null())
            .first()
            .await?)
    }

    /// Retries a failed instance.
    ///
    /// # Errors
    ///
    /// As [`WorkflowsApi::retry`](crate::WorkflowsApi::retry).
    pub async fn retry(&self, instance: WorkflowInstance) -> Result<WorkflowInstance> {
        self.workflows.api().retry(instance).await
    }

    /// Cancels an instance.
    ///
    /// # Errors
    ///
    /// As [`WorkflowsApi::cancel`](crate::WorkflowsApi::cancel).
    pub async fn cancel(&self, instance: WorkflowInstance, reason: Option<String>) -> Result<WorkflowInstance> {
        self.workflows.api().cancel(instance, reason).await
    }

    /// The newest instances (filtered by status, definition key and owner), at least one.
    ///
    /// # Errors
    ///
    /// A query failure.
    pub async fn recent(
        &self,
        status: Option<InstanceStatus>,
        definition: Option<&str>,
        owner: Option<&ModelRef>,
        limit: u64,
    ) -> Result<Vec<WorkflowInstance>> {
        let mut query = WorkflowInstance::query().filter(WorkflowInstance::deleted_at.is_null());
        if let Some(status) = status {
            query = query.filter(WorkflowInstance::status.eq(status));
        }
        if let Some(key) = definition {
            let mut definitions = WorkflowDefinition::query().filter(WorkflowDefinition::key.eq(key.to_owned()));
            if owner.is_some() {
                definitions = definitions.filter(WorkflowDefinition::owner_scope.eq(crate::subjects::scope(owner)));
            }
            let ids: Vec<crate::keys::WorkflowId> = definitions.pluck(WorkflowDefinition::id).await?;
            query = query.filter(WorkflowInstance::definition_id.is_in(ids));
        }
        if let Some(owner) = owner {
            query = query.filter(WorkflowInstance::owner_type.eq(owner.kind.clone()));
            query = match crate::keys::owner(owner) {
                Some(id) => query.filter(WorkflowInstance::owner_id.eq(Some(id))),
                // A key the owner column can't hold names no instance.
                None => query.filter(WorkflowInstance::id.is_in(Vec::<crate::keys::WorkflowId>::new())),
            };
        }
        Ok(query
            .order_by(WorkflowInstance::id.desc())
            .limit(limit.max(1))
            .get()
            .await?)
    }

    /// The instance with its definition, version, step runs and pending waits and escalations.
    ///
    /// # Errors
    ///
    /// A query failure.
    pub async fn detail(&self, instance: WorkflowInstance) -> Result<InstanceDetail> {
        let definition = WorkflowDefinition::query()
            .filter(WorkflowDefinition::id.eq(instance.definition_id))
            .first()
            .await?;
        let version = WorkflowVersion::query()
            .filter(WorkflowVersion::id.eq(instance.version_id))
            .first()
            .await?;
        let step_runs = self.steps(&instance).await?;
        let waits = WorkflowWait::query()
            .filter(WorkflowWait::instance_id.eq(instance.id))
            .filter(WorkflowWait::status.eq(WaitStatus::Pending))
            .order_by(WorkflowWait::due_at.asc())
            .order_by(WorkflowWait::id.asc())
            .get()
            .await?;
        let escalations = WorkflowEscalation::query()
            .filter(WorkflowEscalation::instance_id.eq(instance.id))
            .filter(WorkflowEscalation::status.eq(EscalationStatus::Pending))
            .order_by(WorkflowEscalation::due_at.asc())
            .order_by(WorkflowEscalation::id.asc())
            .get()
            .await?;
        Ok(InstanceDetail {
            instance,
            definition,
            version,
            step_runs,
            waits,
            escalations,
        })
    }

    /// The instance's step runs, oldest first.
    ///
    /// # Errors
    ///
    /// A query failure.
    pub async fn steps(&self, instance: &WorkflowInstance) -> Result<Vec<StepRun>> {
        Ok(StepRun::query()
            .filter(StepRun::instance_id.eq(instance.id))
            .order_by(StepRun::id.asc())
            .get()
            .await?)
    }
}

/// Owners (the PHP `OwnersAccessor`).
#[derive(Debug, Clone)]
pub struct OwnersAccessor {
    workflows: Workflows,
}

impl OwnersAccessor {
    pub(crate) fn new(workflows: Workflows) -> Self {
        Self { workflows }
    }

    /// Everything stored for `owner`.
    ///
    /// # Errors
    ///
    /// As [`WorkflowsApi::export_owner`](crate::WorkflowsApi::export_owner).
    pub async fn export(&self, owner: ModelRef) -> Result<OwnerExport> {
        self.workflows.api().export_owner(owner).await
    }

    /// Whether `owner` is paused.
    pub async fn is_paused(&self, owner: &ModelRef) -> bool {
        crate::contracts::is_paused(Some(owner)).await
    }
}

/// The step catalogue (the PHP `CatalogueAccessor`).
#[derive(Debug, Clone, Copy)]
pub struct CatalogueAccessor;

impl CatalogueAccessor {
    /// Registers a step type.
    ///
    /// # Errors
    ///
    /// A reserved or taken key, an invalid config schema.
    pub async fn register(&self, step: Arc<dyn StepType>) -> Result<()> {
        catalogue().await.register(step)
    }

    /// Every type, by key.
    pub async fn all(&self) -> Vec<Arc<dyn StepType>> {
        catalogue().await.all()
    }

    /// The type `key`.
    pub async fn find(&self, key: &str) -> Option<Arc<dyn StepType>> {
        catalogue().await.find(key)
    }

    /// Whether the type `key` exists.
    pub async fn has(&self, key: &str) -> bool {
        catalogue().await.has(key)
    }

    /// The catalogue as a builder loads it.
    pub async fn export(&self) -> CatalogueExport {
        let mut types = Vec::new();
        for step in catalogue().await.all() {
            let key = step.key();
            types.push(CatalogueEntry {
                label: step.label(),
                description: step.description(),
                category: step.category(),
                config_schema: step.config_schema(),
                output_schema: step.output_schema(),
                outcomes: step.outcomes(&Map::new()),
                side_effects: step.has_side_effects(),
                escalations: step.supports_escalations(),
                available: step.available().await,
                package: ADAPTERS
                    .iter()
                    .find(|(adapter, _)| *adapter == key)
                    .map(|(_, package)| (*package).to_owned()),
                key,
            });
        }
        CatalogueExport {
            types,
            definitions: crate::schema::shared_definitions(),
        }
    }
}

/// The subject types (the PHP `SubjectsAccessor`).
#[derive(Debug, Clone, Copy)]
pub struct SubjectsAccessor;

impl SubjectsAccessor {
    /// Registers `M`.
    pub async fn register<M: WorkflowSubject>(&self) {
        subjects().await.register::<M>();
    }

    /// The type `key`.
    pub async fn find(&self, key: &str) -> Option<Arc<SubjectType>> {
        subjects().await.find(key)
    }

    /// The type `key` with `owner`'s dynamic fields.
    ///
    /// # Errors
    ///
    /// An unknown type, the dynamic fields failing.
    pub async fn export(&self, key: &str, owner: Option<&ModelRef>) -> Result<SubjectType> {
        subjects().await.get(key)?.for_owner(owner).await
    }

    /// Every type, by key.
    pub async fn all(&self) -> Vec<Arc<SubjectType>> {
        subjects().await.all()
    }
}

/// The business calendars (the PHP `CalendarsAccessor`).
#[derive(Debug, Clone, Copy)]
pub struct CalendarsAccessor;

impl CalendarsAccessor {
    /// Registers a calendar: `resolver` receives the owner and the version zone.
    pub async fn register<F, Fut>(&self, name: &str, resolver: F)
    where
        F: Fn(Option<ModelRef>, String) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Arc<dyn BusinessCalendar>>> + Send + 'static,
    {
        crate::registry::calendars().await.register(name, resolver);
    }

    /// The calendar `name` for `owner` (in `timezone`, default the configured one).
    ///
    /// # Errors
    ///
    /// [`WorkflowsError::UnknownCalendar`], the resolver failing.
    pub async fn find(
        &self,
        name: &str,
        owner: Option<&ModelRef>,
        timezone: Option<&str>,
    ) -> Result<Arc<dyn BusinessCalendar>> {
        let zone = timezone.map_or_else(|| WorkflowsConfig::current().default_timezone(), str::to_owned);
        crate::registry::calendars().await.find(name, owner, &zone).await
    }

    /// The registered names.
    pub async fn names(&self) -> Vec<String> {
        crate::registry::calendars().await.names()
    }
}

/// Triggers: webhooks and mapped events (the PHP `TriggersAccessor`).
#[derive(Debug, Clone)]
pub struct TriggersAccessor {
    workflows: Workflows,
}

impl TriggersAccessor {
    pub(crate) fn new(workflows: Workflows) -> Self {
        Self { workflows }
    }

    /// Receives a webhook on `hook`.
    ///
    /// # Errors
    ///
    /// As [`WorkflowsApi::webhook`](crate::WorkflowsApi::webhook).
    pub async fn webhook(
        &self,
        hook: impl Into<String>,
        payload: Map<String, Value>,
        headers: Vec<(String, String)>,
    ) -> Result<StartResult> {
        self.workflows.api().webhook(hook.into(), payload, headers).await
    }

    /// Receives a delivery from the webhooks package.
    ///
    /// # Errors
    ///
    /// As [`WorkflowsApi::delivery`](crate::WorkflowsApi::delivery).
    pub async fn delivery(&self, delivery: WebhookDelivery) -> Result<StartResult> {
        self.workflows.api().delivery(delivery).await
    }

    /// Mapped event type → workflow event key (`*` for a self-describing event). Mappings are
    /// declared on the provider (`map_event` / `listen_event`).
    pub async fn events(&self) -> BTreeMap<String, String> {
        crate::registry::instance::<EventMappings>().await.all()
    }
}

/// The JSON schemas (the PHP `SchemaAccessor`).
#[derive(Debug, Clone, Copy)]
pub struct SchemaAccessor;

impl SchemaAccessor {
    /// The graph document schema.
    #[must_use]
    pub fn graph(&self) -> Value {
        crate::schema::graph()
    }

    /// The template schema.
    #[must_use]
    pub fn template(&self) -> Value {
        crate::schema::template()
    }

    /// The shared definitions.
    #[must_use]
    pub fn definitions(&self) -> Map<String, Value> {
        crate::schema::shared_definitions()
    }
}

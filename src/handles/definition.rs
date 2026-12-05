use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::Value;

use super::{PendingDryRun, PendingStart, Workflows};
use crate::actions::definitions::drafts;
use crate::data::ValidationReport;
use crate::engine::definitions;
use crate::enums::InstanceStatus;
use crate::error::{Result, WorkflowsError};
use crate::graph::build::GraphBuilder;
use crate::models::{WorkflowDefinition, WorkflowInstance, WorkflowVersion};
use crate::subjects::HostModel;
use crate::templates::TemplatePayload;

/// One definition by key (the PHP `DefinitionHandle`).
#[derive(Debug, Clone)]
pub struct DefinitionHandle {
    workflows: Workflows,
    key: String,
    owner: Option<ModelRef>,
}

impl DefinitionHandle {
    pub(crate) fn new(workflows: Workflows, key: String, owner: Option<ModelRef>) -> Self {
        Self { workflows, key, owner }
    }

    /// The definition.
    ///
    /// # Errors
    ///
    /// [`WorkflowsError::UnknownDefinition`], a query failure.
    pub async fn model(&self) -> Result<WorkflowDefinition> {
        definitions::find(&self.key, self.owner.as_ref(), false).await
    }

    /// The draft.
    ///
    /// # Errors
    ///
    /// An unknown definition, a query failure.
    pub async fn draft(&self) -> Result<Option<WorkflowVersion>> {
        drafts::find(&self.model().await?).await
    }

    /// Saves `graph` as the draft (guarded by the draft checksum the editor loaded).
    ///
    /// # Errors
    ///
    /// As [`WorkflowsApi::edit`](crate::WorkflowsApi::edit).
    pub async fn edit(&self, graph: Value, expected_checksum: Option<String>) -> Result<WorkflowVersion> {
        let definition = self.model().await?;
        self.workflows.api().edit(definition, graph, expected_checksum).await
    }

    /// Saves a built graph as the draft.
    ///
    /// # Errors
    ///
    /// As [`edit`](Self::edit).
    pub async fn edit_with(&self, graph: &GraphBuilder, expected_checksum: Option<String>) -> Result<WorkflowVersion> {
        self.edit(graph.to_value(), expected_checksum).await
    }

    /// Discards the draft.
    ///
    /// # Errors
    ///
    /// As [`WorkflowsApi::discard_draft`](crate::WorkflowsApi::discard_draft).
    pub async fn discard_draft(&self) -> Result<WorkflowDefinition> {
        let definition = self.model().await?;
        self.workflows.api().discard_draft(definition).await
    }

    /// Validates the draft.
    ///
    /// # Errors
    ///
    /// No draft, an unknown definition, a query failure.
    pub async fn validate(&self) -> Result<ValidationReport> {
        let definition = self.model().await?;
        let draft = drafts::find(&definition)
            .await?
            .ok_or_else(|| WorkflowsError::NothingToPublish {
                key: definition.key.clone(),
            })?;
        Ok(self
            .workflows
            .api()
            .validate(
                draft.graph.clone(),
                definition.subject_key.clone(),
                definition.owner(),
                draft.flags(),
                Some(definition.key.clone()),
            )
            .await)
    }

    /// Publishes the draft.
    ///
    /// # Errors
    ///
    /// As [`WorkflowsApi::publish`](crate::WorkflowsApi::publish).
    pub async fn publish(&self, by: Option<ModelRef>) -> Result<WorkflowVersion> {
        let definition = self.model().await?;
        self.workflows.api().publish(definition, by).await
    }

    /// Retires it.
    ///
    /// # Errors
    ///
    /// As [`WorkflowsApi::retire`](crate::WorkflowsApi::retire).
    pub async fn retire(&self) -> Result<WorkflowDefinition> {
        let definition = self.model().await?;
        self.workflows.api().retire(definition).await
    }

    /// Re-activates it.
    ///
    /// # Errors
    ///
    /// As [`WorkflowsApi::activate`](crate::WorkflowsApi::activate).
    pub async fn activate(&self) -> Result<WorkflowDefinition> {
        let definition = self.model().await?;
        self.workflows.api().activate(definition).await
    }

    /// Resolves the review flag at `node`/`path`.
    ///
    /// # Errors
    ///
    /// As [`WorkflowsApi::resolve_flag`](crate::WorkflowsApi::resolve_flag).
    pub async fn resolve_flag(&self, node: impl Into<String>, path: impl Into<String>) -> Result<WorkflowVersion> {
        let definition = self.model().await?;
        self.workflows
            .api()
            .resolve_flag(definition, node.into(), path.into())
            .await
    }

    /// Rotates the webhook id.
    ///
    /// # Errors
    ///
    /// As [`WorkflowsApi::rotate_webhook`](crate::WorkflowsApi::rotate_webhook).
    pub async fn rotate_webhook(&self) -> Result<WorkflowDefinition> {
        let definition = self.model().await?;
        self.workflows.api().rotate_webhook(definition).await
    }

    /// Every version, by number.
    ///
    /// # Errors
    ///
    /// An unknown definition, a query failure.
    pub async fn versions(&self) -> Result<Vec<WorkflowVersion>> {
        let definition = self.model().await?;
        Ok(WorkflowVersion::query()
            .filter(WorkflowVersion::definition_id.eq(definition.id))
            .filter(WorkflowVersion::deleted_at.is_null())
            .order_by(WorkflowVersion::number.asc())
            .get()
            .await?)
    }

    /// The version `number`.
    ///
    /// # Errors
    ///
    /// An unknown definition, a query failure.
    pub async fn version(&self, number: i64) -> Result<Option<WorkflowVersion>> {
        let definition = self.model().await?;
        Ok(WorkflowVersion::query()
            .filter(WorkflowVersion::definition_id.eq(definition.id))
            .filter(WorkflowVersion::number.eq(number))
            .filter(WorkflowVersion::deleted_at.is_null())
            .first()
            .await?)
    }

    /// Its instances (optionally with `status`), newest first, a cursor page of `per_page`.
    ///
    /// # Errors
    ///
    /// An unknown definition, a query failure.
    pub async fn instances(
        &self,
        status: Option<InstanceStatus>,
        per_page: u64,
    ) -> Result<laravel::pagination::CursorPaginator<WorkflowInstance>> {
        let definition = self.model().await?;
        let mut query = WorkflowInstance::query()
            .filter(WorkflowInstance::definition_id.eq(definition.id))
            .filter(WorkflowInstance::deleted_at.is_null());
        if let Some(status) = status {
            query = query.filter(WorkflowInstance::status.eq(status));
        }
        Ok(query
            .order_by(WorkflowInstance::id.desc())
            .cursor_paginate(per_page)
            .await?)
    }

    /// Starts it (on `subject`).
    #[must_use]
    pub fn start(&self, subject: Option<HostModel>) -> PendingStart {
        PendingStart::new(self.workflows.clone(), self.key.clone(), subject, self.owner.clone())
    }

    /// A dry run of version `number` (default: the current version, else the draft).
    ///
    /// # Errors
    ///
    /// [`WorkflowsError::NoVersion`], a query failure.
    pub async fn dry_run(&self, number: Option<i64>) -> Result<PendingDryRun> {
        let definition = self.model().await?;
        let target = match number {
            None => match definitions::current_version(&definition).await? {
                Some(current) => Some(current),
                None => drafts::find(&definition).await?,
            },
            Some(number) => self.version(number).await?,
        };
        let target = target.ok_or_else(|| WorkflowsError::NoVersion {
            key: definition.key.clone(),
            number,
        })?;
        Ok(PendingDryRun::new(
            self.workflows.clone(),
            definition,
            target.graph.clone(),
            Some(target.id),
        ))
    }

    /// Exports version `number` (default: the current one) as a template.
    ///
    /// # Errors
    ///
    /// [`WorkflowsError::NoVersion`], a query failure.
    pub async fn export(&self, number: Option<i64>) -> Result<TemplatePayload> {
        let definition = self.model().await?;
        let target = match number {
            None => definitions::current_version(&definition).await?,
            Some(number) => self.version(number).await?,
        };
        let target = target.ok_or_else(|| WorkflowsError::NoVersion {
            key: definition.key.clone(),
            number,
        })?;
        self.workflows.api().export(target).await
    }
}

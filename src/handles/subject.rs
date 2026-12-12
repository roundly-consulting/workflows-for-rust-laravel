use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value};

use super::Workflows;
use crate::data::{EmitData, EmitResult, StartData, StartResult};
use crate::enums::InstanceStatus;
use crate::error::{Result, WorkflowsError};
use crate::models::WorkflowInstance;
use crate::subjects::{HostModel, subjects};

/// A manual start being configured (the PHP `PendingStart`).
#[derive(Debug, Clone)]
pub struct PendingStart {
    workflows: Workflows,
    data: StartData,
}

impl PendingStart {
    pub(crate) fn new(workflows: Workflows, key: String, subject: Option<HostModel>, owner: Option<ModelRef>) -> Self {
        Self {
            workflows,
            data: StartData::new(key).subject_model(subject).owner(owner),
        }
    }

    /// With manual input.
    #[must_use]
    pub fn input(mut self, input: Map<String, Value>) -> Self {
        self.data = self.data.input(input);
        self
    }

    /// Started by `user`.
    #[must_use]
    pub fn by(mut self, user: Option<ModelRef>) -> Self {
        self.data = self.data.by(user);
        self
    }

    /// With a start idempotency key.
    #[must_use]
    pub fn idempotency_key(mut self, key: Option<String>) -> Self {
        self.data.idempotency_key = key;
        self
    }

    /// For the definition's owner `owner`.
    #[must_use]
    pub fn owner(mut self, owner: Option<ModelRef>) -> Self {
        self.data = self.data.owner(owner);
        self
    }

    /// Submits the trigger's form with the input (the forms bridge).
    #[must_use]
    pub fn with_form(mut self, submit: bool) -> Self {
        self.data = self.data.submit_form(submit);
        self
    }

    /// Starts it.
    ///
    /// # Errors
    ///
    /// As [`WorkflowsApi::start`](crate::WorkflowsApi::start).
    pub async fn dispatch(self) -> Result<StartResult> {
        self.workflows.start_with(self.data).await
    }
}

/// Workflows on one subject (the PHP `SubjectHandle`).
#[derive(Clone)]
pub struct SubjectHandle {
    workflows: Workflows,
    subject: HostModel,
}

impl std::fmt::Debug for SubjectHandle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SubjectHandle")
            .field("subject", &self.subject.reference())
            .finish_non_exhaustive()
    }
}

impl SubjectHandle {
    pub(crate) fn new(workflows: Workflows, subject: HostModel) -> Self {
        Self { workflows, subject }
    }

    /// Starts the definition `key` on the subject (for its owner's definition when `owner` is
    /// `None`, else the app-wide one).
    ///
    /// # Errors
    ///
    /// The subject's owner lookup failing.
    pub async fn start(&self, key: impl Into<String>, owner: Option<ModelRef>) -> Result<PendingStart> {
        let key = key.into();
        let owner = if let Some(owner) = owner {
            Some(owner)
        } else {
            let subject_owner = subjects().await.owner_of(&self.subject).await?;
            crate::engine::definitions::scope_for(&key, subject_owner.as_ref()).await?
        };
        Ok(PendingStart::new(
            self.workflows.clone(),
            key,
            Some(self.subject.clone()),
            owner,
        ))
    }

    /// Emits `event` about the subject.
    ///
    /// # Errors
    ///
    /// As [`WorkflowsApi::emit`](crate::WorkflowsApi::emit).
    pub async fn emit(
        &self,
        event: impl Into<String>,
        payload: Map<String, Value>,
        idempotency_key: Option<String>,
        user: Option<ModelRef>,
    ) -> Result<EmitResult> {
        let mut data = EmitData::new(event)
            .subject_model(Some(self.subject.clone()))
            .payload(payload)
            .user(user);
        data.idempotency_key = idempotency_key;
        self.workflows.emit_with(data).await
    }

    fn query(&self) -> laravel::db::Builder<WorkflowInstance> {
        let reference = self.subject.reference();
        let query = WorkflowInstance::query()
            .filter(WorkflowInstance::subject_type.eq(reference.kind.clone()))
            .filter(WorkflowInstance::deleted_at.is_null());
        match crate::keys::subject(&reference) {
            Some(id) => query.filter(WorkflowInstance::subject_id.eq(Some(id))),
            // A key the subject column can't hold names no instance.
            None => query.filter(WorkflowInstance::id.is_in(Vec::<crate::keys::WorkflowId>::new())),
        }
    }

    /// The subject's instances, newest first, a cursor page of `per_page`.
    ///
    /// # Errors
    ///
    /// A query failure.
    pub async fn instances(&self, per_page: u64) -> Result<laravel::pagination::CursorPaginator<WorkflowInstance>> {
        Ok(self
            .query()
            .order_by(WorkflowInstance::id.desc())
            .cursor_paginate(per_page)
            .await?)
    }

    /// The subject's running and waiting instances.
    ///
    /// # Errors
    ///
    /// A query failure.
    pub async fn running(&self) -> Result<Vec<WorkflowInstance>> {
        Ok(self
            .query()
            .filter(WorkflowInstance::status.is_in([InstanceStatus::Running, InstanceStatus::Waiting]))
            .order_by(WorkflowInstance::id.asc())
            .get()
            .await?)
    }

    /// Cancels every active instance; returns how many ended cancelled.
    ///
    /// # Errors
    ///
    /// A query failure.
    pub async fn cancel_all(&self, reason: Option<String>) -> Result<i64> {
        let mut cancelled = 0;
        for instance in self.running().await? {
            // A parent's cancel cascades to the children it waits on, and an instance may end on
            // its own meanwhile: only one still active is cancelled here.
            let Some(fresh) = WorkflowInstance::query()
                .filter(WorkflowInstance::id.eq(instance.id))
                .first()
                .await?
            else {
                continue;
            };
            if fresh.status.is_active() {
                match self.workflows.instances().cancel(fresh.clone(), reason.clone()).await {
                    Ok(_) => {
                        cancelled += 1;
                        continue;
                    }
                    Err(WorkflowsError::InstanceNotCancellable { .. }) => {}
                    Err(error) => return Err(error),
                }
            }
            let status = WorkflowInstance::query()
                .filter(WorkflowInstance::id.eq(instance.id))
                .first()
                .await?
                .map(|row| row.status);
            if status == Some(InstanceStatus::Cancelled) {
                cancelled += 1;
            }
        }
        Ok(cancelled)
    }

    /// Re-checks the waits of the subject's instances.
    ///
    /// # Errors
    ///
    /// As [`WorkflowsApi::touch`](crate::WorkflowsApi::touch).
    pub async fn touch(&self) -> Result<i64> {
        self.workflows.api().touch(self.subject.clone()).await
    }
}

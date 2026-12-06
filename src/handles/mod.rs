//! The fluent API over [`WorkflowsApi`]: the root ([`Workflows`]), handles and accessors (the
//! PHP `WorkflowsManager` + `Handles\*` + `Builders\Pending*`).

mod accessors;
mod definition;
mod dry_run;
mod subject;

use std::sync::Arc;

use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value};

pub use self::accessors::{
    CalendarsAccessor, CatalogueAccessor, DefinitionsAccessor, InstancesAccessor, OwnersAccessor, SchemaAccessor,
    SubjectsAccessor, TriggersAccessor, VersionsAccessor,
};
pub use self::definition::DefinitionHandle;
pub use self::dry_run::{DryRunTree, PendingDryRun};
pub use self::subject::{PendingStart, SubjectHandle};
use crate::contract::WorkflowsApi;
use crate::data::{EmitData, EmitResult, PruneReport, StartData, StartResult, WakeReport};
use crate::error::Result;
use crate::graph::build::GraphBuilder;
use crate::manager::WorkflowsManager;
use crate::subjects::{HostModel, WorkflowSubject, host};
use crate::time::Timestamp;

/// The application's workflows (the PHP `Workflows` facade): the manager, or the fake a test
/// swapped in, with its handles and accessors.
#[derive(Clone)]
pub struct Workflows {
    api: Arc<dyn WorkflowsApi>,
}

impl std::fmt::Debug for Workflows {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Workflows").finish_non_exhaustive()
    }
}

/// The application's workflows: the bound `dyn WorkflowsApi` (the manager, or a fake), the
/// manager itself outside an app.
pub async fn workflows() -> Workflows {
    let bound: Option<Arc<dyn WorkflowsApi>> = if laravel::context::Context::current().is_some() {
        package_toolkit_for_rust_laravel::app::resolve::<dyn WorkflowsApi>()
            .await
            .ok()
            .map(Arc::from)
    } else {
        None
    };
    Workflows {
        api: bound.unwrap_or_else(|| Arc::new(WorkflowsManager)),
    }
}

impl Workflows {
    /// Over `api` (a manager or a fake).
    #[must_use]
    pub fn new(api: Arc<dyn WorkflowsApi>) -> Self {
        Self { api }
    }

    /// The API underneath.
    #[must_use]
    pub fn api(&self) -> &Arc<dyn WorkflowsApi> {
        &self.api
    }

    /// Starts the definition `key` (configure, then [`PendingStart::dispatch`]).
    #[must_use]
    pub fn start(&self, key: impl Into<String>) -> PendingStart {
        PendingStart::new(self.clone(), key.into(), None, None)
    }

    /// Starts with explicit data.
    ///
    /// # Errors
    ///
    /// As [`WorkflowsApi::start`].
    pub async fn start_with(&self, data: StartData) -> Result<StartResult> {
        self.api.start(data).await
    }

    /// Emits the event `event` with `payload`.
    ///
    /// # Errors
    ///
    /// As [`WorkflowsApi::emit`].
    pub async fn emit(&self, event: impl Into<String>, payload: Map<String, Value>) -> Result<EmitResult> {
        self.emit_with(EmitData::new(event).payload(payload)).await
    }

    /// Emits with explicit data.
    ///
    /// # Errors
    ///
    /// As [`WorkflowsApi::emit`].
    pub async fn emit_with(&self, data: EmitData) -> Result<EmitResult> {
        // Before the API call: the fake refuses the keys the real emit refuses.
        crate::actions::instances::assert_event_key(&data.event)?;
        self.api.emit(data).await
    }

    /// The handle of a subject.
    #[must_use]
    pub fn subject<M: WorkflowSubject + Clone>(&self, subject: &M) -> SubjectHandle {
        self.subject_model(host(subject.clone()))
    }

    /// The handle of a loaded subject.
    #[must_use]
    pub fn subject_model(&self, subject: HostModel) -> SubjectHandle {
        SubjectHandle::new(self.clone(), subject)
    }

    /// The handle of the definition `key` of `owner`.
    #[must_use]
    pub fn definition(&self, key: impl Into<String>, owner: Option<ModelRef>) -> DefinitionHandle {
        DefinitionHandle::new(self.clone(), key.into(), owner)
    }

    /// Definitions.
    #[must_use]
    pub fn definitions(&self) -> DefinitionsAccessor {
        DefinitionsAccessor::new(self.clone())
    }

    /// Versions.
    #[must_use]
    pub fn versions(&self) -> VersionsAccessor {
        VersionsAccessor::new(self.clone())
    }

    /// Instances.
    #[must_use]
    pub fn instances(&self) -> InstancesAccessor {
        InstancesAccessor::new(self.clone())
    }

    /// Owners.
    #[must_use]
    pub fn owners(&self) -> OwnersAccessor {
        OwnersAccessor::new(self.clone())
    }

    /// The step catalogue.
    #[must_use]
    pub const fn catalogue(&self) -> CatalogueAccessor {
        CatalogueAccessor
    }

    /// The subject types.
    #[must_use]
    pub const fn subjects(&self) -> SubjectsAccessor {
        SubjectsAccessor
    }

    /// The business calendars.
    #[must_use]
    pub const fn calendars(&self) -> CalendarsAccessor {
        CalendarsAccessor
    }

    /// Triggers: webhooks and mapped events.
    #[must_use]
    pub fn triggers(&self) -> TriggersAccessor {
        TriggersAccessor::new(self.clone())
    }

    /// The JSON schemas.
    #[must_use]
    pub const fn schema(&self) -> SchemaAccessor {
        SchemaAccessor
    }

    /// A graph builder.
    #[must_use]
    pub fn graph(&self) -> GraphBuilder {
        GraphBuilder::new()
    }

    /// Signals the waits on `key`.
    ///
    /// # Errors
    ///
    /// As [`WorkflowsApi::signal`].
    pub async fn signal(
        &self,
        key: impl Into<String>,
        subject: Option<HostModel>,
        payload: Map<String, Value>,
    ) -> Result<i64> {
        self.api.signal(key.into(), subject, payload).await
    }

    /// One wake pass.
    ///
    /// # Errors
    ///
    /// As [`WorkflowsApi::wake`].
    pub async fn wake(&self, now: Option<Timestamp>) -> Result<WakeReport> {
        self.api.wake(now).await
    }

    /// Prunes.
    ///
    /// # Errors
    ///
    /// As [`WorkflowsApi::prune`].
    pub async fn prune(&self) -> Result<PruneReport> {
        self.api.prune().await
    }
}

//! Instance operations the engine itself calls (child starts, parent cancels).

use crate::data::{StartData, StartResult};
use crate::error::Result;
use crate::models::WorkflowInstance;

/// Starts an instance.
pub(crate) async fn start(data: StartData) -> Result<StartResult> {
    Box::pin(crate::actions::instances::StartInstance::new().execute(data)).await
}

/// Cancels an instance.
pub(crate) async fn cancel(instance: &WorkflowInstance, reason: Option<String>) -> Result<WorkflowInstance> {
    crate::actions::instances::CancelInstance::new()
        .execute(instance.clone(), reason)
        .await
}

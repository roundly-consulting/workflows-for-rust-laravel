use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value};

use crate::engine::signals;
use crate::error::Result;
use crate::subjects::HostModel;

/// Signals the event waits on a key (without starting definitions).
#[derive(Debug, Clone, Copy, Default)]
pub struct Signal;

impl Signal {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Resumes the waits on `key` that `subject`/`owner` reach (the owner defaults to the
    /// subject's); returns how many. An internal `@` key reaches nothing here.
    ///
    /// # Errors
    ///
    /// A query failure.
    pub async fn execute(
        &self,
        key: &str,
        subject: Option<&HostModel>,
        payload: Map<String, Value>,
        owner: Option<&ModelRef>,
    ) -> Result<i64> {
        // `@` keys are the engine's own (approval rounds, child ends): they skip the owner and
        // subject checks, so a caller-supplied one must never reach them.
        if key.starts_with('@') {
            return Ok(0);
        }
        // The subject's owner, as `emit` resolves it: owned instances only take their owner's
        // signals.
        let resolved = match (owner, subject) {
            (Some(owner), _) => Some(owner.clone()),
            (None, Some(subject)) => crate::subjects::subjects().await.owner_of(subject).await?,
            (None, None) => None,
        };
        signals::send(key, subject, payload, resolved.as_ref(), false).await
    }
}

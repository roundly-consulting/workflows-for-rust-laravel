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

    /// Resumes the waits on `key` that `subject`/`owner` reach; returns how many.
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
        signals::send(key, subject, payload, owner, key.starts_with('@')).await
    }
}

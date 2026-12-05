use std::collections::BTreeMap;

use laravel::db::{self, col};

use crate::data::{NodeOverlay, OverlayReport};
use crate::enums::InstanceStatus;
use crate::error::Result;
use crate::models::WorkflowVersion;

/// Counts a version's live and failed instances per node.
#[derive(Debug, Clone, Copy, Default)]
pub struct Overlay;

impl Overlay {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// The overlay of `version`.
    ///
    /// # Errors
    ///
    /// A query failure.
    pub async fn execute(&self, version: &WorkflowVersion) -> Result<OverlayReport> {
        let rows: Vec<(Option<String>, String, i64)> = db::table("workflow_instances")
            .select(("current_node_id", "status", col("*").count().alias("aggregate")))
            .filter(col("version_id").eq(version.id))
            .filter(col("status").is_in([
                InstanceStatus::Running.as_str(),
                InstanceStatus::Waiting.as_str(),
                InstanceStatus::Failed.as_str(),
            ]))
            .filter(col("deleted_at").is_null())
            .group_by(["current_node_id", "status"])
            .get()
            .await?;
        let mut nodes: BTreeMap<String, (i64, i64, i64)> = BTreeMap::new();
        let mut total = 0;
        for (node, status, count) in rows {
            let Some(node) = node else {
                continue;
            };
            let entry = nodes.entry(node).or_default();
            match status.as_str() {
                "running" => entry.0 = count,
                "waiting" => entry.1 = count,
                "failed" => entry.2 = count,
                _ => continue,
            }
            total += count;
        }
        Ok(OverlayReport {
            version: version.number,
            nodes: nodes
                .into_iter()
                .map(|(node, (running, waiting, failed))| NodeOverlay {
                    node,
                    running,
                    waiting,
                    failed,
                })
                .collect(),
            total,
        })
    }
}

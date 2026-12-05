use std::collections::BTreeSet;

use serde_json::Value;

use crate::data::{EdgeChange, NodeChange, VersionDiff};
use crate::error::{Result, WorkflowsError};
use crate::graph::{Edge, canonical, equal};
use crate::models::WorkflowVersion;
use crate::templates::{object_value, pointer_diff};

/// Diffs two versions of a definition.
#[derive(Debug, Clone, Copy, Default)]
pub struct DiffVersions;

impl DiffVersions {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// What changed from `from` to `to`.
    ///
    /// # Errors
    ///
    /// [`WorkflowsError::InvalidDiff`] for versions of different definitions.
    #[allow(clippy::too_many_lines)]
    pub fn execute(&self, from: &WorkflowVersion, to: &WorkflowVersion) -> Result<VersionDiff> {
        if from.definition_id != to.definition_id {
            return Err(WorkflowsError::InvalidDiff);
        }
        if from.checksum == to.checksum {
            return Ok(VersionDiff {
                from: from.number,
                to: to.number,
                identical: true,
                ..VersionDiff::default()
            });
        }
        let (a, b) = (from.parsed_graph(), to.parsed_graph());
        let a_ids: Vec<&str> = a.nodes.iter().map(|node| node.id.as_str()).collect();
        let b_ids: Vec<&str> = b.nodes.iter().map(|node| node.id.as_str()).collect();
        let added = b_ids
            .iter()
            .filter(|id| !a_ids.contains(id))
            .map(|id| (*id).to_owned())
            .collect();
        let removed = a_ids
            .iter()
            .filter(|id| !b_ids.contains(id))
            .map(|id| (*id).to_owned())
            .collect();
        let mut changed = Vec::new();
        let mut moved = Vec::new();
        for old in &a.nodes {
            let Some(new) = b.node(&old.id) else {
                continue;
            };
            let config = pointer_diff(
                &canonical(&Value::Object(old.config.clone())),
                &canonical(&Value::Object(new.config.clone())),
                "",
            );
            let type_changed = old.kind != new.kind;
            let retry_changed = !equal(&object_value(old.retry.as_ref()), &object_value(new.retry.as_ref()));
            let escalations =
                |node: &crate::graph::Node| Value::Array(node.escalations.iter().cloned().map(Value::Object).collect());
            let escalations_changed = !equal(&escalations(old), &escalations(new));
            if type_changed || !config.is_empty() || retry_changed || escalations_changed {
                changed.push(NodeChange {
                    node: old.id.clone(),
                    type_changed,
                    config_changes: config,
                    retry_changed,
                    escalations_changed,
                });
            }
            if !equal(&object_value(old.ui.as_ref()), &object_value(new.ui.as_ref())) {
                moved.push(old.id.clone());
            }
        }
        let key_of = |edge: &Edge| format!("{}>{}>{}", edge.from, edge.to, edge.outcome.clone().unwrap_or_default());
        let pair_of = |edge: &Edge| format!("{}>{}", edge.from, edge.to);
        let dedup = |edges: &[Edge]| {
            let mut keyed: Vec<(String, Edge)> = Vec::new();
            for edge in edges {
                let key = key_of(edge);
                match keyed.iter_mut().find(|(existing, _)| *existing == key) {
                    Some(entry) => entry.1 = edge.clone(),
                    None => keyed.push((key, edge.clone())),
                }
            }
            keyed
        };
        let (old_edges, new_edges) = (dedup(&a.edges), dedup(&b.edges));
        let old_keys: BTreeSet<&String> = old_edges.iter().map(|(key, _)| key).collect();
        let new_keys: BTreeSet<&String> = new_edges.iter().map(|(key, _)| key).collect();
        let mut edges_added: Vec<Edge> = new_edges
            .iter()
            .filter(|(key, _)| !old_keys.contains(key))
            .map(|(_, edge)| edge.clone())
            .collect();
        let mut edges_removed: Vec<Edge> = old_edges
            .iter()
            .filter(|(key, _)| !new_keys.contains(key))
            .map(|(_, edge)| edge.clone())
            .collect();
        let mut relabelled = Vec::new();
        let mut index = 0;
        while index < edges_removed.len() {
            let old = edges_removed[index].clone();
            if let Some(position) = edges_added.iter().position(|new| pair_of(new) == pair_of(&old)) {
                let new = edges_added.remove(position);
                relabelled.push(EdgeChange {
                    from: old.from.clone(),
                    to: old.to.clone(),
                    before: old.outcome.clone(),
                    after: new.outcome.clone(),
                });
                edges_removed.remove(index);
                continue;
            }
            index += 1;
        }
        Ok(VersionDiff {
            from: from.number,
            to: to.number,
            identical: false,
            nodes_added: added,
            nodes_removed: removed,
            nodes_changed: changed,
            nodes_moved: moved,
            edges_added: edges_added.iter().map(Edge::reference).collect(),
            edges_removed: edges_removed.iter().map(Edge::reference).collect(),
            edges_relabelled: relabelled,
            trigger_changes: pointer_diff(&canonical(&from.trigger), &canonical(&to.trigger), ""),
            settings_changes: pointer_diff(&canonical(&from.settings), &canonical(&to.settings), ""),
        })
    }
}

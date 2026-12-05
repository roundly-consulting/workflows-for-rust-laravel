//! Cycles that no breaker guards.

use std::collections::{HashMap, HashSet};

use super::{Edge, Graph, Node};

/// Every elementary cycle reachable through unguarded edges, each reported once (by its node
/// set), as node id paths. `guarded` says whether an edge leaving a node breaks a loop.
#[must_use]
pub fn unguarded_cycles(graph: &Graph, guarded: impl Fn(&Edge, &Node) -> bool) -> Vec<Vec<String>> {
    let ids: Vec<&str> = graph.nodes.iter().map(|node| node.id.as_str()).collect();
    let mut adjacency: HashMap<&str, Vec<&str>> = ids.iter().map(|id| (*id, Vec::new())).collect();
    for edge in &graph.edges {
        let Some(from) = graph.node(&edge.from) else {
            continue;
        };
        if adjacency.contains_key(edge.to.as_str()) && !guarded(edge, from) {
            adjacency.entry(edge.from.as_str()).or_default().push(edge.to.as_str());
        }
    }
    let mut color: HashMap<&str, u8> = ids.iter().map(|id| (*id, 0)).collect();
    let mut cycles = Vec::new();
    let mut reported: HashSet<String> = HashSet::new();
    for root in &ids {
        if color.get(root).copied() != Some(0) {
            continue;
        }
        let mut stack: Vec<(&str, usize)> = vec![(root, 0)];
        let mut path: Vec<&str> = vec![root];
        color.insert(root, 1);
        while let Some(&(id, index)) = stack.last() {
            let next_ids = adjacency.get(id).map_or(&[][..], Vec::as_slice);
            if index >= next_ids.len() {
                color.insert(id, 2);
                stack.pop();
                path.pop();
                continue;
            }
            if let Some(top) = stack.last_mut() {
                top.1 = index + 1;
            }
            let next = next_ids[index];
            match color.get(next).copied() {
                Some(0) => {
                    color.insert(next, 1);
                    stack.push((next, 0));
                    path.push(next);
                }
                Some(1) => {
                    let start = path.iter().position(|step| *step == next).unwrap_or(0);
                    let cycle: Vec<String> = path[start..].iter().map(|step| (*step).to_owned()).collect();
                    let mut sorted = cycle.clone();
                    sorted.sort();
                    if reported.insert(sorted.join("|")) {
                        cycles.push(cycle);
                    }
                }
                _ => {}
            }
        }
    }
    cycles
}

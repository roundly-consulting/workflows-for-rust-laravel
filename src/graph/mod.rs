//! The graph document (`roundly.workflows.graph/v1`): parsing, structure checks, canonical
//! encoding, reachability, cycles and id remapping.

mod canonical;
mod cycles;
mod remap;

pub mod build;

use std::collections::{BTreeSet, HashSet, VecDeque};

use serde_json::{Map, Value, json};

pub use self::canonical::{canonical, checksum, encode, equal};
pub use self::cycles::unguarded_cycles;
pub use self::remap::{RemappedGraph, remap};
use crate::config::WorkflowsConfig;
use crate::data::{EdgeReference, ValidationError};
use crate::enums::ValidationCode;
use crate::support::{PhpJson, php_json};

/// The schema id of a graph document.
pub const SCHEMA: &str = "roundly.workflows.graph/v1";

/// A node of a parsed graph.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    /// The id (`^[a-z][a-z0-9_]{0,63}$`).
    pub id: String,
    /// The step type key.
    pub kind: String,
    /// The step config.
    pub config: Map<String, Value>,
    /// The retry policy override.
    pub retry: Option<Map<String, Value>>,
    /// The escalation levels.
    pub escalations: Vec<Map<String, Value>>,
    /// Builder-only data, ignored by the engine.
    pub ui: Option<Map<String, Value>>,
}

impl Node {
    /// The node as graph JSON.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut node = Map::new();
        node.insert("id".to_owned(), Value::String(self.id.clone()));
        node.insert("type".to_owned(), Value::String(self.kind.clone()));
        node.insert("config".to_owned(), Value::Object(self.config.clone()));
        if let Some(retry) = &self.retry {
            node.insert("retry".to_owned(), Value::Object(retry.clone()));
        }
        if !self.escalations.is_empty() {
            node.insert(
                "escalations".to_owned(),
                Value::Array(self.escalations.iter().cloned().map(Value::Object).collect()),
            );
        }
        if let Some(ui) = &self.ui {
            node.insert("ui".to_owned(), Value::Object(ui.clone()));
        }
        Value::Object(node)
    }

    /// A config value.
    #[must_use]
    pub fn config(&self, key: &str) -> Option<&Value> {
        self.config.get(key).filter(|value| !value.is_null())
    }

    /// A string config value.
    #[must_use]
    pub fn config_str(&self, key: &str) -> Option<&str> {
        self.config.get(key).and_then(Value::as_str)
    }
}

/// An edge of a parsed graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edge {
    /// The source node.
    pub from: String,
    /// The target node.
    pub to: String,
    /// The outcome it follows (`None` = `next`).
    pub outcome: Option<String>,
}

impl Edge {
    /// The edge as a reference.
    #[must_use]
    pub fn reference(&self) -> EdgeReference {
        EdgeReference {
            from: self.from.clone(),
            to: self.to.clone(),
            outcome: self.outcome.clone(),
        }
    }

    /// The edge as graph JSON.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut edge = Map::new();
        edge.insert("from".to_owned(), Value::String(self.from.clone()));
        edge.insert("to".to_owned(), Value::String(self.to.clone()));
        if let Some(outcome) = &self.outcome {
            edge.insert("outcome".to_owned(), Value::String(outcome.clone()));
        }
        Value::Object(edge)
    }
}

/// A parsed graph.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Graph {
    /// The schema id.
    pub schema: String,
    /// The settings (`timezone`, `calendar`, `limits`, `actor`, `input`, …).
    pub settings: Map<String, Value>,
    /// The nodes, in document order, ids unique.
    pub nodes: Vec<Node>,
    /// The edges.
    pub edges: Vec<Edge>,
}

impl Graph {
    /// The node `id`.
    #[must_use]
    pub fn node(&self, id: &str) -> Option<&Node> {
        self.nodes.iter().find(|node| node.id == id)
    }

    /// The nodes of a type.
    #[must_use]
    pub fn nodes_of_type(&self, kind: &str) -> Vec<&Node> {
        self.nodes.iter().filter(|node| node.kind == kind).collect()
    }

    /// The (first) trigger node.
    #[must_use]
    pub fn trigger(&self) -> Option<&Node> {
        self.nodes.iter().find(|node| node.kind == "trigger")
    }

    /// The edges leaving `id`.
    #[must_use]
    pub fn outgoing(&self, id: &str) -> Vec<&Edge> {
        self.edges.iter().filter(|edge| edge.from == id).collect()
    }

    /// The edges entering `id`.
    #[must_use]
    pub fn incoming(&self, id: &str) -> Vec<&Edge> {
        self.edges.iter().filter(|edge| edge.to == id).collect()
    }

    /// The edge `from` follows for `outcome`: a labelled one, else (for `next`) an unlabelled one.
    #[must_use]
    pub fn edge_for(&self, from: &str, outcome: &str) -> Option<&Edge> {
        let mut unlabelled = None;
        for edge in self.edges.iter().filter(|edge| edge.from == from) {
            match &edge.outcome {
                Some(label) if label == outcome => return Some(edge),
                None => unlabelled = Some(edge),
                Some(_) => {}
            }
        }
        if outcome == "next" { unlabelled } else { None }
    }

    /// A setting.
    #[must_use]
    pub fn setting(&self, key: &str) -> Option<&Value> {
        self.settings.get(key).filter(|value| !value.is_null())
    }

    /// The graph as JSON.
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({
            "schema": self.schema,
            "settings": Value::Object(self.settings.clone()),
            "nodes": self.nodes.iter().map(Node::to_value).collect::<Vec<_>>(),
            "edges": self.edges.iter().map(Edge::to_value).collect::<Vec<_>>(),
        })
    }

    /// The ids of the nodes no path from `start` reaches, in document order.
    #[must_use]
    pub fn unreachable(&self, start: &str) -> Vec<String> {
        let mut seen: HashSet<&str> = HashSet::from([start]);
        let mut queue: VecDeque<&str> = VecDeque::from([start]);
        while let Some(id) = queue.pop_front() {
            for edge in self.edges.iter().filter(|edge| edge.from == id) {
                if seen.insert(edge.to.as_str()) {
                    queue.push_back(edge.to.as_str());
                }
            }
        }
        self.nodes
            .iter()
            .filter(|node| !seen.contains(node.id.as_str()))
            .map(|node| node.id.clone())
            .collect()
    }

    /// Every node with a path to `target` (excluding `target` itself).
    #[must_use]
    pub fn ancestors(&self, target: &str) -> BTreeSet<String> {
        let mut seen = BTreeSet::new();
        let mut queue: VecDeque<String> = VecDeque::from([target.to_owned()]);
        while let Some(id) = queue.pop_front() {
            for edge in self.edges.iter().filter(|edge| edge.to == id) {
                if edge.from != target && seen.insert(edge.from.clone()) {
                    queue.push_back(edge.from.clone());
                }
            }
        }
        seen
    }
}

fn is_node_id(id: &str) -> bool {
    let mut chars = id.chars();
    chars.next().is_some_and(|first| first.is_ascii_lowercase())
        && id.len() <= 64
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// Whether `id` is a valid node id.
#[must_use]
pub fn valid_node_id(id: &str) -> bool {
    is_node_id(id)
}

/// Structural problems of a raw graph document (a non-empty list stops validation).
#[must_use]
pub fn structure(raw: &Value) -> Vec<ValidationError> {
    let mut errors = Vec::new();
    let object = raw.as_object();
    let get = |key: &str| {
        object
            .and_then(|object| object.get(key))
            .filter(|value| !value.is_null())
    };
    if get("schema").and_then(Value::as_str) != Some(SCHEMA) {
        errors.push(ValidationError::make(
            ValidationCode::InvalidSchemaVersion,
            None,
            None,
            Some("/schema"),
            params([("expected", json!(SCHEMA))]),
        ));
    }
    if let Some(settings) = get("settings")
        && !is_php_array(settings)
    {
        errors.push(ValidationError::make(
            ValidationCode::InvalidStructure,
            None,
            None,
            Some("/settings"),
            params([("expected", json!("object"))]),
        ));
    }
    let Some(nodes) = get("nodes")
        .and_then(Value::as_array)
        .or_else(|| get("nodes").and_then(empty_object))
    else {
        errors.push(ValidationError::make(
            ValidationCode::InvalidStructure,
            None,
            None,
            Some("/nodes"),
            params([("expected", json!("array"))]),
        ));
        return errors;
    };
    let empty = Vec::new();
    let edges = match get("edges") {
        None => &empty,
        Some(Value::Array(edges)) => edges,
        Some(value) if empty_object(value).is_some() => &empty,
        Some(_) => {
            errors.push(ValidationError::make(
                ValidationCode::InvalidStructure,
                None,
                None,
                Some("/edges"),
                params([("expected", json!("array"))]),
            ));
            return errors;
        }
    };
    let config = WorkflowsConfig::current();
    let bytes = php_json(raw, PhpJson::DEFAULT).len();
    let (max_nodes, max_edges, max_bytes) = (
        config.graph_max_nodes.get(),
        config.graph_max_edges.get(),
        config.graph_max_bytes.get(),
    );
    if as_i64(nodes.len()) > max_nodes || as_i64(edges.len()) > max_edges || as_i64(bytes) > max_bytes {
        errors.push(ValidationError::make(
            ValidationCode::GraphTooLarge,
            None,
            None,
            None,
            params([
                ("nodes", json!(nodes.len())),
                ("edges", json!(edges.len())),
                ("bytes", json!(bytes)),
                ("max_nodes", json!(max_nodes)),
                ("max_edges", json!(max_edges)),
                ("max_bytes", json!(max_bytes)),
            ]),
        ));
        return errors;
    }
    let mut ids: HashSet<String> = HashSet::new();
    for (index, node) in nodes.iter().enumerate() {
        let path = format!("/nodes/{index}");
        let Some(node) = php_object(node) else {
            errors.push(ValidationError::make(
                ValidationCode::InvalidStructure,
                None,
                None,
                Some(&path),
                params([("expected", json!("object"))]),
            ));
            continue;
        };
        let Some(id) = node.get("id").and_then(Value::as_str).filter(|id| is_node_id(id)) else {
            errors.push(ValidationError::make(
                ValidationCode::InvalidNodeId,
                None,
                None,
                Some(&format!("{path}/id")),
                Map::new(),
            ));
            continue;
        };
        if !ids.insert(id.to_owned()) {
            errors.push(ValidationError::make(
                ValidationCode::DuplicateNode,
                Some(id),
                None,
                None,
                Map::new(),
            ));
            continue;
        }
        if !node
            .get("type")
            .and_then(Value::as_str)
            .is_some_and(|kind| !kind.is_empty())
        {
            errors.push(ValidationError::make(
                ValidationCode::InvalidStructure,
                Some(id),
                None,
                Some("/type"),
                params([("expected", json!("string"))]),
            ));
        }
        for key in ["config", "retry", "ui"] {
            if let Some(value) = node.get(key)
                && !value.is_null()
                && !is_php_array(value)
            {
                errors.push(ValidationError::make(
                    ValidationCode::InvalidStructure,
                    Some(id),
                    None,
                    Some(&format!("/{key}")),
                    params([("expected", json!("object"))]),
                ));
            }
        }
        if let Some(escalations) = node.get("escalations")
            && !(escalations.is_array() || empty_object(escalations).is_some())
        {
            errors.push(ValidationError::make(
                ValidationCode::InvalidStructure,
                Some(id),
                None,
                Some("/escalations"),
                params([("expected", json!("array"))]),
            ));
        }
    }
    for (index, edge) in edges.iter().enumerate() {
        let path = format!("/edges/{index}");
        let object = php_object(edge);
        let from = object
            .as_ref()
            .and_then(|edge| edge.get("from"))
            .and_then(Value::as_str);
        let to = object.as_ref().and_then(|edge| edge.get("to")).and_then(Value::as_str);
        let outcome = object
            .as_ref()
            .and_then(|edge| edge.get("outcome"))
            .filter(|value| !value.is_null());
        let (Some(from), Some(to)) = (from, to) else {
            errors.push(ValidationError::make(
                ValidationCode::InvalidStructure,
                None,
                None,
                Some(&path),
                params([("expected", json!("edge"))]),
            ));
            continue;
        };
        if outcome.is_some_and(|outcome| !outcome.is_string()) {
            errors.push(ValidationError::make(
                ValidationCode::InvalidStructure,
                None,
                None,
                Some(&path),
                params([("expected", json!("edge"))]),
            ));
            continue;
        }
        if !ids.contains(from) || !ids.contains(to) {
            errors.push(ValidationError::make(
                ValidationCode::DanglingEdge,
                ids.contains(from).then_some(from),
                Some(EdgeReference {
                    from: from.to_owned(),
                    to: to.to_owned(),
                    outcome: outcome.and_then(Value::as_str).map(ToOwned::to_owned),
                }),
                None,
                Map::new(),
            ));
        }
    }
    errors
}

/// Parses a raw graph document leniently (run [`structure`] first).
#[must_use]
pub fn parse(raw: &Value) -> Graph {
    let object = raw.as_object();
    let get = |key: &str| object.and_then(|object| object.get(key));
    let mut nodes: Vec<Node> = Vec::new();
    for node in get("nodes").and_then(Value::as_array).into_iter().flatten() {
        let Some(node) = php_object(node) else {
            continue;
        };
        let Some(id) = node.get("id").and_then(Value::as_str) else {
            continue;
        };
        if nodes.iter().any(|known| known.id == id) {
            continue;
        }
        let escalations = node
            .get("escalations")
            .and_then(Value::as_array)
            .map(|levels| levels.iter().filter_map(php_object).map(string_keyed).collect())
            .unwrap_or_default();
        nodes.push(Node {
            id: id.to_owned(),
            kind: node.get("type").and_then(Value::as_str).unwrap_or_default().to_owned(),
            config: node
                .get("config")
                .and_then(php_object)
                .map(string_keyed)
                .unwrap_or_default(),
            retry: node.get("retry").and_then(php_object).map(string_keyed),
            escalations,
            ui: node.get("ui").and_then(php_object).map(string_keyed),
        });
    }
    let mut edges = Vec::new();
    for edge in get("edges").and_then(Value::as_array).into_iter().flatten() {
        let Some(edge) = php_object(edge) else {
            continue;
        };
        let (Some(from), Some(to)) = (
            edge.get("from").and_then(Value::as_str),
            edge.get("to").and_then(Value::as_str),
        ) else {
            continue;
        };
        edges.push(Edge {
            from: from.to_owned(),
            to: to.to_owned(),
            outcome: edge.get("outcome").and_then(Value::as_str).map(ToOwned::to_owned),
        });
    }
    Graph {
        schema: get("schema").and_then(Value::as_str).unwrap_or_default().to_owned(),
        settings: get("settings")
            .and_then(php_object)
            .map(string_keyed)
            .unwrap_or_default(),
        nodes,
        edges,
    }
}

/// The smallest valid graph: a manual trigger straight to an end.
#[must_use]
pub fn minimal() -> Value {
    json!({
        "schema": SCHEMA,
        "settings": [],
        "nodes": [
            {"id": "start", "type": "trigger", "config": {"trigger": "manual"}},
            {"id": "end", "type": "end", "config": []},
        ],
        "edges": [{"from": "start", "to": "end"}],
    })
}

/// A JSON object, or an empty list read as an empty object (PHP holds both as an array);
/// a non-empty list counts as an object keyed by index.
pub(crate) fn php_object(value: &Value) -> Option<Map<String, Value>> {
    match value {
        Value::Object(map) => Some(map.clone()),
        Value::Array(list) => Some(
            list.iter()
                .enumerate()
                .map(|(index, item)| (index.to_string(), item.clone()))
                .collect(),
        ),
        _ => None,
    }
}

fn empty_object(value: &Value) -> Option<&Vec<Value>> {
    static EMPTY: Vec<Value> = Vec::new();
    value.as_object().filter(|map| map.is_empty()).map(|_| &EMPTY)
}

/// Whether a value is a PHP array (a JSON object or list).
pub(crate) fn is_php_array(value: &Value) -> bool {
    value.is_object() || value.is_array()
}

fn string_keyed(map: Map<String, Value>) -> Map<String, Value> {
    map
}

pub(crate) fn params<const N: usize>(pairs: [(&str, Value); N]) -> Map<String, Value> {
    pairs.into_iter().map(|(key, value)| (key.to_owned(), value)).collect()
}

fn as_i64(value: usize) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

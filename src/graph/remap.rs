//! Fresh node ids for an imported template, with every reference rewritten.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::support::random_below;

const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz234567";

/// A remapped graph document and its old → new id map.
#[derive(Debug, Clone, PartialEq)]
pub struct RemappedGraph {
    /// The document.
    pub graph: Value,
    /// Old id → new id.
    pub map: BTreeMap<String, String>,
}

/// Gives every node a fresh `n_xxxxxxxxxx` id and rewrites edges, `node-id` config values (per
/// each type's config schema) and `steps.<id>…` references.
#[must_use]
pub fn remap(graph: &Value, schemas: &BTreeMap<String, Value>) -> RemappedGraph {
    let nodes: Vec<Value> = graph
        .get("nodes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut map: BTreeMap<String, String> = BTreeMap::new();
    for node in &nodes {
        if let Some(id) = node.get("id").and_then(Value::as_str) {
            let fresh = loop {
                let candidate = fresh();
                if !map.values().any(|known| *known == candidate) && !map.contains_key(&candidate) {
                    break candidate;
                }
            };
            map.insert(id.to_owned(), fresh);
        }
    }
    let empty = Value::Object(Map::new());
    let mut remapped = Vec::new();
    for node in nodes {
        let Value::Object(mut node) = node else {
            continue;
        };
        let Some(id) = node.get("id").and_then(Value::as_str).map(ToOwned::to_owned) else {
            continue;
        };
        let kind = node.get("type").and_then(Value::as_str).unwrap_or_default().to_owned();
        node.insert("id".to_owned(), Value::String(map.get(&id).cloned().unwrap_or(id)));
        if let Some(config) = node
            .get("config")
            .filter(|config| config.is_object() || config.is_array())
            .cloned()
        {
            node.insert(
                "config".to_owned(),
                rewrite(config, &map, schemas.get(&kind).unwrap_or(&empty)),
            );
        }
        if let Some(escalations) = node.get("escalations").filter(|value| value.is_array()).cloned() {
            node.insert("escalations".to_owned(), rewrite(escalations, &map, &empty));
        }
        remapped.push(Value::Object(node));
    }
    let mut edges = Vec::new();
    for edge in graph
        .get("edges")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
    {
        let Value::Object(mut edge) = edge else {
            continue;
        };
        let (Some(from), Some(to)) = (
            edge.get("from").and_then(Value::as_str).map(ToOwned::to_owned),
            edge.get("to").and_then(Value::as_str).map(ToOwned::to_owned),
        ) else {
            continue;
        };
        edge.insert(
            "from".to_owned(),
            Value::String(map.get(&from).cloned().unwrap_or(from)),
        );
        edge.insert("to".to_owned(), Value::String(map.get(&to).cloned().unwrap_or(to)));
        edges.push(Value::Object(edge));
    }
    let mut document = graph.as_object().cloned().unwrap_or_default();
    document.insert("nodes".to_owned(), Value::Array(remapped));
    document.insert("edges".to_owned(), Value::Array(edges));
    RemappedGraph {
        graph: Value::Object(document),
        map,
    }
}

fn rewrite(value: Value, map: &BTreeMap<String, String>, schema: &Value) -> Value {
    match value {
        Value::String(text) => {
            if schema.get("format").and_then(Value::as_str) == Some("node-id")
                && let Some(mapped) = map.get(&text)
            {
                return Value::String(mapped.clone());
            }
            if let Some(rest) = text.strip_prefix("steps.") {
                let (id, tail) = rest.find('.').map_or((rest, ""), |at| (&rest[..at], &rest[at..]));
                let valid = id.chars().next().is_some_and(|c| c.is_ascii_lowercase())
                    && id
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
                if valid && let Some(mapped) = map.get(id) {
                    return Value::String(format!("steps.{mapped}{tail}"));
                }
            }
            Value::String(text)
        }
        Value::Array(list) => {
            let items = schema
                .get("items")
                .filter(|items| items.is_object())
                .cloned()
                .unwrap_or(Value::Null);
            Value::Array(list.into_iter().map(|item| rewrite(item, map, &items)).collect())
        }
        Value::Object(object) => {
            let properties = schema.get("properties");
            Value::Object(
                object
                    .into_iter()
                    .map(|(key, item)| {
                        let child = properties
                            .and_then(|properties| properties.get(&key))
                            .filter(|child| child.is_object())
                            .cloned()
                            .unwrap_or(Value::Null);
                        let rewritten = rewrite(item, map, &child);
                        (key, rewritten)
                    })
                    .collect(),
            )
        }
        other => other,
    }
}

fn fresh() -> String {
    let mut id = String::from("n_");
    for _ in 0..10 {
        let index = usize::try_from(random_below(32)).unwrap_or(0);
        id.push(char::from(ALPHABET.get(index).copied().unwrap_or(b'a')));
    }
    id
}

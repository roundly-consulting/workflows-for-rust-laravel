//! Template payloads and owner-specific references (the PHP `TemplatePayload` + `OwnerSpecific`).

use serde_json::{Map, Value, json};

use crate::data::ReviewFlag;
use crate::error::{Result, WorkflowsError};

/// The template schema id.
pub const SCHEMA: &str = "roundly.workflows.template/v1";

/// A portable definition template (`roundly.workflows.template/v1`).
#[derive(Debug, Clone, PartialEq)]
pub struct TemplatePayload {
    /// The definition key.
    pub key: String,
    /// The name.
    pub name: String,
    /// The subject type key.
    pub subject_type: Option<String>,
    /// The description.
    pub description: Option<String>,
    /// The graph.
    pub graph: Value,
    /// When it was exported (ISO 8601).
    pub exported_at: String,
    /// The source version's checksum.
    pub checksum: String,
    /// The owner-specific references an import must review.
    pub review: Vec<ReviewFlag>,
}

impl TemplatePayload {
    /// Reads a template document.
    ///
    /// # Errors
    ///
    /// [`WorkflowsError::InvalidTemplate`] (`schema`) when it isn't one.
    pub fn from_value(payload: &Value) -> Result<Self> {
        let invalid = || WorkflowsError::InvalidTemplate {
            reason: "schema".to_owned(),
        };
        let definition = payload
            .get("definition")
            .and_then(crate::graph::php_object)
            .ok_or_else(invalid)?;
        let graph = payload
            .get("graph")
            .filter(|graph| crate::php::is_array(graph))
            .ok_or_else(invalid)?;
        if payload.get("schema").and_then(Value::as_str) != Some(SCHEMA) {
            return Err(invalid());
        }
        let (Some(key), Some(name)) = (
            definition.get("key").and_then(Value::as_str),
            definition.get("name").and_then(Value::as_str),
        ) else {
            return Err(invalid());
        };
        Ok(Self {
            key: key.to_owned(),
            name: name.to_owned(),
            subject_type: definition
                .get("subject_type")
                .and_then(Value::as_str)
                .map(str::to_owned),
            description: definition.get("description").and_then(Value::as_str).map(str::to_owned),
            graph: graph.clone(),
            exported_at: payload
                .get("exported_at")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            checksum: payload
                .get("source")
                .and_then(|source| source.get("checksum"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            review: Vec::new(),
        })
    }

    /// The template document.
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({
            "schema": SCHEMA,
            "definition": {
                "key": self.key,
                "name": self.name,
                "subject_type": self.subject_type,
                "description": self.description,
            },
            "graph": self.graph,
            "review": self.review.iter().map(ReviewFlag::to_value).collect::<Vec<_>>(),
            "exported_at": self.exported_at,
            "source": {"checksum": self.checksum},
        })
    }
}

/// A graph with its owner-specific references (cleared when asked).
pub(crate) struct Cleared {
    pub graph: Value,
    pub flags: Vec<ReviewFlag>,
}

fn insert(paths: &mut Vec<(String, String)>, path: String, reason: &str) {
    match paths.iter_mut().find(|(existing, _)| *existing == path) {
        Some(entry) => reason.clone_into(&mut entry.1),
        None => paths.push((path, reason.to_owned())),
    }
}

fn marked(schema: &Value, path: &str, found: &mut Vec<String>) {
    if schema.get("x-workflows-owner-specific") == Some(&Value::Bool(true)) {
        found.push(path.to_owned());
    }
    if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
        for (name, child) in properties {
            if crate::php::is_array(child) {
                marked(child, &format!("{path}/{name}"), found);
            }
        }
    }
}

fn get_path<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    let mut current = value;
    for segment in path.trim_matches('/').split('/') {
        current = crate::php::child(current, segment)?;
    }
    (!current.is_null()).then_some(current)
}

fn set_path(value: &mut Value, path: &str, new: Value) {
    let segments: Vec<&str> = path.trim_matches('/').split('/').collect();
    let mut current = value;
    for (index, segment) in segments.iter().enumerate() {
        let last = index + 1 == segments.len();
        let next = match current {
            Value::Object(map) => {
                if last {
                    map.insert((*segment).to_owned(), new);
                    return;
                }
                map.get_mut(*segment)
            }
            Value::Array(items) => {
                let Ok(position) = segment.parse::<usize>() else {
                    return;
                };
                if last {
                    if let Some(slot) = items.get_mut(position) {
                        *slot = new;
                    }
                    return;
                }
                items.get_mut(position)
            }
            _ => return,
        };
        match next {
            Some(child) if crate::php::is_array(child) => current = child,
            _ => return,
        }
    }
}

fn scan<'a>(
    value: &'a Value,
    path: String,
    paths: &'a mut Vec<(String, String)>,
    owner: Option<&'a package_toolkit_for_rust_laravel::reference::ModelRef>,
    kind: &'a str,
) -> crate::calendars::BoxFuture<'a, Result<()>> {
    Box::pin(async move {
        if value.get("kind").and_then(Value::as_str) == Some("user")
            && value.as_object().is_some_and(|map| map.contains_key("id"))
        {
            insert(paths, format!("{path}/id"), "user");
        }
        let has_unit = value.get("unit").is_some_and(|unit| !unit.is_null())
            && value.get("amount").is_some_and(|amount| !amount.is_null());
        if has_unit
            && let Some(calendar) = value.get("calendar").and_then(Value::as_str)
            && crate::registry::calendars().await.is_owner_specific(calendar)
        {
            insert(paths, format!("{path}/calendar"), "calendar");
        }
        let is_start = (path == "/config" && kind == "start_workflow")
            || (value.get("type").and_then(Value::as_str) == Some("start_workflow") && path.contains("/actions/"));
        if is_start
            && let Some(definition) = value.get("definition").and_then(Value::as_str)
            && !crate::engine::definitions::exists(definition, owner).await?
        {
            insert(paths, format!("{path}/definition"), "definition");
        }
        let children: Vec<(String, &Value)> = match value {
            Value::Object(map) => map.iter().map(|(key, item)| (key.clone(), item)).collect(),
            Value::Array(items) => items
                .iter()
                .enumerate()
                .map(|(index, item)| (index.to_string(), item))
                .collect(),
            _ => Vec::new(),
        };
        for (key, item) in children {
            if crate::php::is_array(item) && key != "ui" {
                scan(item, format!("{path}/{key}"), paths, owner, kind).await?;
            }
        }
        Ok(())
    })
}

/// Flags (and with `clear`, empties) the references only the source owner can resolve.
pub(crate) async fn owner_specific(
    graph: &Value,
    clear: bool,
    owner: Option<&package_toolkit_for_rust_laravel::reference::ModelRef>,
) -> Result<Cleared> {
    let mut graph = graph.clone();
    let mut flags = Vec::new();
    let calendars = crate::registry::calendars().await;
    if let Some(calendar) = graph
        .get("settings")
        .and_then(|settings| settings.get("calendar"))
        .and_then(Value::as_str)
        && calendars.is_owner_specific(calendar)
    {
        flags.push(ReviewFlag::new("*", "/settings/calendar", "calendar"));
        if clear && let Some(settings) = graph.get_mut("settings").and_then(Value::as_object_mut) {
            settings.insert("calendar".to_owned(), Value::Null);
        }
    }
    let catalogue = crate::steps::catalogue().await;
    let nodes = graph
        .get("nodes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut updated = Vec::new();
    for mut node in nodes {
        let Some(id) = node.get("id").and_then(Value::as_str).map(str::to_owned) else {
            updated.push(node);
            continue;
        };
        let kind = node.get("type").and_then(Value::as_str).unwrap_or_default().to_owned();
        let mut paths: Vec<(String, String)> = Vec::new();
        if let Some(step) = catalogue.find(&kind) {
            for path in step.owner_specific_paths() {
                insert(&mut paths, format!("/config{path}"), "owner_specific");
            }
            let mut found = Vec::new();
            marked(&step.config_schema(), "", &mut found);
            for path in found {
                insert(&mut paths, format!("/config{path}"), "owner_specific");
            }
        }
        scan(&node, String::new(), &mut paths, owner, &kind).await?;
        for (path, reason) in paths {
            if get_path(&node, &path).is_none() {
                continue;
            }
            flags.push(ReviewFlag::new(&id, &path, &reason));
            if clear {
                set_path(&mut node, &path, Value::Null);
            }
        }
        updated.push(node);
    }
    if let Some(map) = graph.as_object_mut() {
        map.insert("nodes".to_owned(), Value::Array(updated));
    }
    Ok(Cleared { graph, flags })
}

/// The JSON-pointer paths where `a` and `b` differ (PHP `Pointers::diff`).
pub(crate) fn pointer_diff(a: &Value, b: &Value, prefix: &str) -> Vec<String> {
    let both_arrays = crate::php::is_array(a) && crate::php::is_array(b);
    let (a_empty, b_empty) = (crate::php::is_empty_array(a), crate::php::is_empty_array(b));
    let same_shape = a_empty || b_empty || crate::php::is_list(a) == crate::php::is_list(b);
    if both_arrays && same_shape && !(a_empty && b_empty) {
        let entries = |value: &Value| -> Vec<(String, Value)> {
            match value {
                Value::Object(map) => map.iter().map(|(key, item)| (key.clone(), item.clone())).collect(),
                Value::Array(items) => items
                    .iter()
                    .enumerate()
                    .map(|(index, item)| (index.to_string(), item.clone()))
                    .collect(),
                _ => Vec::new(),
            }
        };
        let (left, right) = (entries(a), entries(b));
        let mut keys: Vec<String> = left.iter().map(|(key, _)| key.clone()).collect();
        for (key, _) in &right {
            if !keys.contains(key) {
                keys.push(key.clone());
            }
        }
        let is_list = keys.iter().enumerate().all(|(index, key)| *key == index.to_string());
        if !is_list {
            keys.sort_by(|x, y| match (x.parse::<i64>(), y.parse::<i64>()) {
                (Ok(x), Ok(y)) => x.cmp(&y),
                _ => x.cmp(y),
            });
        }
        let mut changes = Vec::new();
        for key in keys {
            let path = format!("{prefix}/{}", key.replace('~', "~0").replace('/', "~1"));
            let (Some((_, left)), Some((_, right))) = (
                left.iter().find(|(k, _)| *k == key),
                right.iter().find(|(k, _)| *k == key),
            ) else {
                changes.push(path);
                continue;
            };
            changes.extend(pointer_diff(left, right, &path));
        }
        return changes;
    }
    if a == b || (a_empty && b_empty) {
        return Vec::new();
    }
    vec![if prefix.is_empty() {
        "/".to_owned()
    } else {
        prefix.to_owned()
    }]
}

/// A map value, used by diffs.
pub(crate) fn object_value(map: Option<&Map<String, Value>>) -> Value {
    map.map_or(Value::Null, |map| Value::Object(map.clone()))
}

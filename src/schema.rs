//! JSON Schema: the supported keyword subset step config schemas use, the validator, the
//! graph and template schemas and the config schema builder (the PHP `SchemaValidator`,
//! `GraphSchema`, `SharedDefinitions` and `ConfigSchema`).

use std::collections::BTreeMap;
use std::sync::{LazyLock, Mutex, PoisonError};

use serde_json::{Map, Value, json};

use crate::config::WorkflowsConfig;
use crate::error::{StepTypeProblem, WorkflowsError};

/// The keywords a step config schema may use.
pub const KEYWORDS: &[&str] = &[
    "type",
    "enum",
    "const",
    "properties",
    "required",
    "additionalProperties",
    "items",
    "minItems",
    "maxItems",
    "uniqueItems",
    "minLength",
    "maxLength",
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "multipleOf",
    "pattern",
    "oneOf",
    "anyOf",
    "allOf",
    "$defs",
    "$ref",
    "format",
    "title",
    "description",
    "default",
    "examples",
    "$schema",
    "$comment",
];

/// The formats a schema may use.
pub const FORMATS: &[&str] = &[
    "date",
    "date-time",
    "duration",
    "timezone",
    "cron",
    "field-path",
    "node-id",
];

/// The template document schema id.
pub const TEMPLATE_SCHEMA: &str = "roundly.workflows.template/v1";

const MAX_DEPTH: usize = 32;
const MAX_CHECKS: usize = 100_000;

/// One schema violation: where, which keyword and what was expected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaError {
    /// The JSON pointer.
    pub path: String,
    /// The keyword.
    pub keyword: String,
    /// What was expected.
    pub expected: String,
}

impl SchemaError {
    fn new(path: &str, keyword: &str, expected: impl Into<String>) -> Self {
        Self {
            path: path.to_owned(),
            keyword: keyword.to_owned(),
            expected: expected.into(),
        }
    }
}

/// Checks that `schema` only uses supported keywords, formats, `$ref`s and patterns.
///
/// # Errors
///
/// [`WorkflowsError::InvalidStepType`] naming the first unsupported keyword or pattern.
pub fn assert_supported(schema: &Value, type_key: &str) -> Result<(), WorkflowsError> {
    walk(
        schema,
        type_key,
        "",
        0,
        &WorkflowsConfig::current().extension_prefixes(),
    )
}

fn keyword_error(type_key: &str, keyword: &str, path: &str) -> WorkflowsError {
    WorkflowsError::InvalidStepType {
        key: type_key.to_owned(),
        problem: StepTypeProblem::Keyword {
            keyword: keyword.to_owned(),
            path: path.to_owned(),
        },
    }
}

fn walk(schema: &Value, type_key: &str, path: &str, depth: usize, extensions: &[String]) -> Result<(), WorkflowsError> {
    if depth > MAX_DEPTH {
        return Err(keyword_error(type_key, "depth", path));
    }
    let Some(map) = schema.as_object() else {
        return Ok(());
    };
    for (keyword, value) in map {
        if extensions.iter().any(|prefix| keyword.starts_with(prefix.as_str())) {
            continue;
        }
        if !KEYWORDS.contains(&keyword.as_str()) {
            return Err(keyword_error(type_key, keyword, path));
        }
        match keyword.as_str() {
            "$ref"
                if !value
                    .as_str()
                    .is_some_and(|reference| reference.starts_with("#/$defs/")) =>
            {
                return Err(keyword_error(type_key, "$ref", path));
            }
            "format" if !value.as_str().is_some_and(|format| FORMATS.contains(&format)) => {
                return Err(keyword_error(type_key, "format", path));
            }
            "pattern" if value.as_str().is_none_or(|pattern| compile(pattern).is_none()) => {
                return Err(WorkflowsError::InvalidStepType {
                    key: type_key.to_owned(),
                    problem: StepTypeProblem::Pattern {
                        path: format!("{path}/pattern"),
                    },
                });
            }
            _ => {}
        }
        match (keyword.as_str(), value) {
            ("properties" | "$defs", Value::Object(children)) => {
                for (name, child) in children {
                    if crate::php::is_array(child) {
                        walk(
                            child,
                            type_key,
                            &format!("{path}/{keyword}/{name}"),
                            depth + 1,
                            extensions,
                        )?;
                    }
                }
            }
            ("items" | "additionalProperties", child) if crate::php::is_array(child) => {
                walk(child, type_key, &format!("{path}/{keyword}"), depth + 1, extensions)?;
            }
            ("oneOf" | "anyOf" | "allOf", Value::Array(children)) => {
                for (index, child) in children.iter().enumerate() {
                    walk(
                        child,
                        type_key,
                        &format!("{path}/{keyword}/{index}"),
                        depth + 1,
                        extensions,
                    )?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn compile(pattern: &str) -> Option<regex::Regex> {
    static CACHE: LazyLock<Mutex<BTreeMap<String, Option<regex::Regex>>>> = LazyLock::new(Mutex::default);
    let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    if cache.len() > 512 {
        cache.clear();
    }
    cache
        .entry(pattern.to_owned())
        .or_insert_with(|| regex::Regex::new(pattern).ok())
        .clone()
}

/// Validates `value` against `schema` (its `$defs` over the shared ones).
#[must_use]
pub fn validate(schema: &Value, value: &Value) -> Vec<SchemaError> {
    let mut defs = shared_definitions();
    if let Some(own) = schema.get("$defs").and_then(Value::as_object) {
        for (name, def) in own {
            defs.insert(name.clone(), def.clone());
        }
    }
    let mut validator = Validator { defs, checks: 0 };
    let mut errors = Vec::new();
    validator.check(schema, value, "", 0, &mut errors);
    errors
}

struct Validator {
    defs: Map<String, Value>,
    checks: usize,
}

impl Validator {
    #[allow(clippy::too_many_lines)]
    fn check(&mut self, schema: &Value, value: &Value, path: &str, depth: usize, errors: &mut Vec<SchemaError>) {
        self.checks += 1;
        if self.checks > MAX_CHECKS || depth > MAX_DEPTH {
            errors.push(SchemaError::new(path, "bounds", "a smaller value"));
            return;
        }
        let Some(schema) = schema.as_object() else {
            return;
        };
        if let Some(reference) = schema.get("$ref").and_then(Value::as_str) {
            let name = reference.strip_prefix("#/$defs/").unwrap_or_default();
            let Some(target) = self
                .defs
                .get(name)
                .filter(|target| crate::php::is_array(target))
                .cloned()
            else {
                errors.push(SchemaError::new(path, "$ref", reference));
                return;
            };
            self.check(&target, value, path, depth + 1, errors);
        }
        if let Some(kind) = schema.get("type")
            && !matches_type(kind, value)
        {
            let expected = match kind {
                Value::Array(kinds) => kinds
                    .iter()
                    .map(|kind| kind.as_str().unwrap_or("type"))
                    .collect::<Vec<_>>()
                    .join("|"),
                Value::String(kind) => kind.clone(),
                _ => "type".to_owned(),
            };
            errors.push(SchemaError::new(path, "type", expected));
            return;
        }
        if let Some(Value::Array(allowed)) = schema.get("enum")
            && !allowed.contains(value)
        {
            let expected = allowed
                .iter()
                .map(|item| {
                    if crate::php::is_scalar(item) {
                        crate::php::string(item).unwrap_or_default()
                    } else {
                        "value".to_owned()
                    }
                })
                .collect::<Vec<_>>()
                .join("|");
            errors.push(SchemaError::new(path, "enum", expected));
        }
        if let Some(constant) = schema.get("const")
            && value != constant
        {
            let expected = if crate::php::is_scalar(constant) {
                crate::php::string(constant).unwrap_or_default()
            } else {
                "value".to_owned()
            };
            errors.push(SchemaError::new(path, "const", expected));
        }
        match value {
            Value::String(text) => check_string(schema, text, path, errors),
            Value::Number(_) => check_number(schema, value, path, errors),
            Value::Array(items) => {
                if !items.is_empty() || !schema.contains_key("properties") {
                    self.check_array(schema, items, path, depth, errors);
                }
                if items.is_empty() {
                    self.check_object(schema, &Map::new(), path, depth, errors);
                }
            }
            Value::Object(map) => {
                if map.is_empty() && !schema.contains_key("properties") {
                    self.check_array(schema, &[], path, depth, errors);
                }
                self.check_object(schema, map, path, depth, errors);
            }
            _ => {}
        }
        for keyword in ["allOf", "anyOf", "oneOf"] {
            let Some(Value::Array(branches)) = schema.get(keyword) else {
                continue;
            };
            let mut passed = 0;
            let mut collected = Vec::new();
            for branch in branches.iter().filter(|branch| crate::php::is_array(branch)) {
                let mut branch_errors = Vec::new();
                self.check(branch, value, path, depth + 1, &mut branch_errors);
                if branch_errors.is_empty() {
                    passed += 1;
                } else {
                    collected.extend(branch_errors);
                }
            }
            let ok = match keyword {
                "allOf" => collected.is_empty(),
                "anyOf" => passed > 0,
                _ => passed == 1,
            };
            if !ok {
                match (keyword, collected.into_iter().next()) {
                    ("allOf", Some(first)) => errors.push(first),
                    _ => errors.push(SchemaError::new(path, keyword, "a matching branch")),
                }
            }
        }
    }

    fn check_array(
        &mut self,
        schema: &Map<String, Value>,
        items: &[Value],
        path: &str,
        depth: usize,
        errors: &mut Vec<SchemaError>,
    ) {
        let count = items.len();
        if let Some(min) = schema.get("minItems").and_then(Value::as_u64)
            && (count as u64) < min
        {
            errors.push(SchemaError::new(path, "minItems", min.to_string()));
        }
        if let Some(max) = schema.get("maxItems").and_then(Value::as_u64)
            && (count as u64) > max
        {
            errors.push(SchemaError::new(path, "maxItems", max.to_string()));
        }
        if schema.get("uniqueItems") == Some(&Value::Bool(true)) {
            let mut seen: Vec<String> = items
                .iter()
                .map(|item| crate::support::php_json(item, crate::support::PhpJson::DEFAULT))
                .collect();
            seen.sort();
            seen.dedup();
            if seen.len() != count {
                errors.push(SchemaError::new(path, "uniqueItems", "unique items"));
            }
        }
        if let Some(item_schema) = schema.get("items").filter(|items| crate::php::is_array(items)) {
            let item_schema = item_schema.clone();
            for (index, item) in items.iter().enumerate() {
                self.check(&item_schema, item, &format!("{path}/{index}"), depth + 1, errors);
            }
        }
    }

    fn check_object(
        &mut self,
        schema: &Map<String, Value>,
        map: &Map<String, Value>,
        path: &str,
        depth: usize,
        errors: &mut Vec<SchemaError>,
    ) {
        let properties = schema
            .get("properties")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if let Some(Value::Array(required)) = schema.get("required") {
            for name in required.iter().filter_map(Value::as_str) {
                if !map.contains_key(name) {
                    errors.push(SchemaError::new(&format!("{path}/{name}"), "required", name));
                }
            }
        }
        for (key, item) in map {
            if let Some(property) = properties.get(key).filter(|property| crate::php::is_array(property)) {
                self.check(property, item, &format!("{path}/{key}"), depth + 1, errors);
                continue;
            }
            match schema.get("additionalProperties") {
                Some(Value::Bool(false)) => {
                    errors.push(SchemaError::new(
                        &format!("{path}/{key}"),
                        "additionalProperties",
                        "no additional properties",
                    ));
                }
                Some(additional) if crate::php::is_array(additional) => {
                    let additional = additional.clone();
                    self.check(&additional, item, &format!("{path}/{key}"), depth + 1, errors);
                }
                _ => {}
            }
        }
    }
}

fn matches_type(kind: &Value, value: &Value) -> bool {
    let kinds: Vec<&Value> = match kind {
        Value::Array(kinds) => kinds.iter().collect(),
        other => vec![other],
    };
    kinds.into_iter().any(|kind| match kind.as_str() {
        Some("object") => value.is_object() || value.as_array().is_some_and(Vec::is_empty),
        Some("array") => crate::php::is_list(value),
        Some("string") => value.is_string(),
        Some("integer") => value.is_i64() || value.is_u64(),
        Some("number") => value.is_number(),
        Some("boolean") => value.is_boolean(),
        Some("null") => value.is_null(),
        _ => false,
    })
}

fn check_string(schema: &Map<String, Value>, text: &str, path: &str, errors: &mut Vec<SchemaError>) {
    let length = text.chars().count() as u64;
    if let Some(min) = schema.get("minLength").and_then(Value::as_u64)
        && length < min
    {
        errors.push(SchemaError::new(path, "minLength", min.to_string()));
    }
    if let Some(max) = schema.get("maxLength").and_then(Value::as_u64)
        && length > max
    {
        errors.push(SchemaError::new(path, "maxLength", max.to_string()));
    }
    if let Some(pattern) = schema.get("pattern").and_then(Value::as_str)
        && (length > 10_000 || !compile(pattern).is_some_and(|regex| regex.is_match(text)))
    {
        errors.push(SchemaError::new(path, "pattern", pattern));
    }
    if let Some(format) = schema.get("format").and_then(Value::as_str)
        && !matches_format(format, text)
    {
        errors.push(SchemaError::new(path, "format", format));
    }
}

/// A numeric bound test: `(value, limit) -> holds`.
type Bound = fn(f64, f64) -> bool;

fn check_number(schema: &Map<String, Value>, value: &Value, path: &str, errors: &mut Vec<SchemaError>) {
    let number = value.as_f64().unwrap_or_default();
    let tests: [(&str, Bound); 4] = [
        ("minimum", |value, limit| value >= limit),
        ("maximum", |value, limit| value <= limit),
        ("exclusiveMinimum", |value, limit| value > limit),
        ("exclusiveMaximum", |value, limit| value < limit),
    ];
    for (keyword, test) in tests {
        if let Some(Value::Number(limit)) = schema.get(keyword)
            && !test(number, limit.as_f64().unwrap_or_default())
        {
            errors.push(SchemaError::new(path, keyword, crate::php::number_string(limit)));
        }
    }
    if let Some(multiple) = schema.get("multipleOf").and_then(Value::as_i64)
        && multiple > 0
        && value.as_i64().is_none_or(|int| int % multiple != 0)
    {
        errors.push(SchemaError::new(path, "multipleOf", multiple.to_string()));
    }
}

fn matches_format(format: &str, value: &str) -> bool {
    static DATE_TIME: LazyLock<Option<regex::Regex>> = LazyLock::new(|| {
        regex::Regex::new(r"^\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}(:\d{2})?(\.\d+)?(Z|[+-]\d{2}:\d{2})?$").ok()
    });
    static FIELD_PATH: LazyLock<Option<regex::Regex>> = LazyLock::new(|| {
        regex::Regex::new(
            r"^(now|(subject|owner|input|trigger)\.[a-z0-9_.]+|steps\.[a-z][a-z0-9_]*\.output(\.[A-Za-z0-9_.]+)?)$",
        )
        .ok()
    });
    let matches = |regex: &LazyLock<Option<regex::Regex>>| regex.as_ref().is_some_and(|regex| regex.is_match(value));
    match format {
        "date" => value.len() == 10 && laravel::time::civil::Date::strptime("%Y-%m-%d", value).is_ok(),
        "date-time" => matches(&DATE_TIME) && crate::time::parse(value).is_some(),
        "duration" => crate::time::IsoDuration::parse(value).is_some(),
        "timezone" => crate::time::is_zone(value),
        "cron" => crate::schedule::CronExpression::is_valid(value),
        "field-path" => matches(&FIELD_PATH),
        "node-id" => crate::graph::valid_node_id(value),
        _ => false,
    }
}

/// The definitions every config schema may `$ref`: `value`, `field`, `party`, `parties`,
/// `duration`, `condition`.
#[must_use]
pub fn shared_definitions() -> Map<String, Value> {
    let defs = json!({
        "value": {"description": "A literal, {\"ref\": \"<path>\"} or {\"relative\": <duration>}."},
        "field": {"type": "string", "format": "field-path", "maxLength": 200},
        "party": {
            "type": "object",
            "required": ["kind"],
            "properties": {
                "kind": {"enum": ["user", "field", "role", "triggered_by"]},
                "id": {"type": ["integer", "string"], "x-workflows-owner-specific": true},
                "field": {"$ref": "#/$defs/field"},
                "role": {"type": "string", "minLength": 1, "maxLength": 100}
            },
            "additionalProperties": false
        },
        "parties": {"type": "array", "items": {"$ref": "#/$defs/party"}, "minItems": 1, "maxItems": 50},
        "duration": {
            "anyOf": [
                {"type": "string", "format": "duration"},
                {
                    "type": "object",
                    "required": ["amount", "unit"],
                    "properties": {
                        "amount": {"type": "integer", "minimum": -100_000, "maximum": 100_000},
                        "unit": {"enum": ["minutes", "hours", "days", "weeks", "months", "business_minutes", "business_hours", "business_days"]},
                        "calendar": {"type": "string", "minLength": 1, "maxLength": 100}
                    },
                    "additionalProperties": false
                }
            ]
        },
        "condition": {
            "type": "object",
            "description": "A declarative condition: {\"all\"|\"any\": [...]}, {\"not\": {...}} or {\"field\", \"op\", \"value\"}."
        }
    });
    match defs {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// The graph document's JSON Schema (the export at `workflows:schema`).
#[must_use]
pub fn graph() -> Value {
    let config = WorkflowsConfig::current();
    let mut defs = shared_definitions();
    defs.insert(
        "retry".to_owned(),
        json!({
            "type": "object",
            "properties": {
                "max_attempts": {"type": "integer", "minimum": 1, "maximum": config.retry_max_attempts_cap.get()},
                "backoff": {"type": "array", "items": {"type": "integer", "minimum": 0, "maximum": 2_592_000}}
            },
            "additionalProperties": false
        }),
    );
    defs.insert(
        "escalation".to_owned(),
        json!({
            "type": "object",
            "required": ["after", "actions"],
            "properties": {
                "after": {"$ref": "#/$defs/duration"},
                "actions": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 5,
                    "items": {
                        "type": "object",
                        "required": ["type"],
                        "properties": {"type": {"enum": ["notify", "reassign", "start_workflow"]}}
                    }
                }
            },
            "additionalProperties": false
        }),
    );
    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$id": format!("https://roundly-consulting.com/schemas/{}.json", crate::graph::SCHEMA),
        "title": "Workflow graph",
        "type": "object",
        "required": ["schema", "nodes", "edges"],
        "properties": {
            "schema": {"const": crate::graph::SCHEMA},
            "settings": {
                "type": "object",
                "properties": {
                    "actor": {"enum": ["system", "on_behalf_of"], "default": "system"},
                    "timezone": {"type": "string", "description": "IANA timezone; default workflows.timezone, else app.timezone."},
                    "calendar": {"type": "string", "description": "Default business calendar (weekdays, opening_hours:<name> or a host calendar)."},
                    "limits": {"type": "object", "properties": {"max_steps": {"type": "integer", "minimum": 2, "maximum": config.max_steps.get()}}, "additionalProperties": false},
                    "retry": {"$ref": "#/$defs/retry"}
                },
                "additionalProperties": false
            },
            "nodes": {
                "type": "array",
                "maxItems": config.graph_max_nodes.get(),
                "items": {
                    "type": "object",
                    "required": ["id", "type"],
                    "properties": {
                        "id": {"type": "string", "pattern": "^[a-z][a-z0-9_]{0,63}$"},
                        "type": {"type": "string", "description": "A step catalogue key."},
                        "config": {"type": "object", "description": "Validated against the type's config schema."},
                        "retry": {"$ref": "#/$defs/retry"},
                        "escalations": {"type": "array", "maxItems": config.escalations_max_levels.get(), "items": {"$ref": "#/$defs/escalation"}},
                        "ui": {"type": "object", "description": "Free-form (position, label); ignored by the engine."}
                    },
                    "additionalProperties": false
                }
            },
            "edges": {
                "type": "array",
                "maxItems": config.graph_max_edges.get(),
                "items": {
                    "type": "object",
                    "required": ["from", "to"],
                    "properties": {
                        "from": {"type": "string"},
                        "to": {"type": "string"},
                        "outcome": {"type": "string", "description": "Required unless the source type's only outcome is next."}
                    },
                    "additionalProperties": false
                }
            }
        },
        "additionalProperties": false,
        "$defs": defs
    })
}

/// The template document's JSON Schema.
#[must_use]
pub fn template() -> Value {
    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$id": format!("https://roundly-consulting.com/schemas/{TEMPLATE_SCHEMA}.json"),
        "title": "Workflow template",
        "type": "object",
        "required": ["schema", "definition", "graph"],
        "properties": {
            "schema": {"const": TEMPLATE_SCHEMA},
            "definition": {
                "type": "object",
                "required": ["key", "name"],
                "properties": {
                    "key": {"type": "string", "pattern": "^[a-z0-9][a-z0-9._-]{0,99}$"},
                    "name": {"type": "string"},
                    "subject_type": {"type": ["string", "null"]},
                    "description": {"type": ["string", "null"]}
                }
            },
            "graph": {"$ref": crate::graph::SCHEMA},
            "review": {"type": "array"},
            "exported_at": {"type": "string", "format": "date-time"},
            "source": {"type": "object", "properties": {"checksum": {"type": "string"}}}
        }
    })
}

/// A step config schema, built property by property (the PHP `ConfigSchema`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ConfigSchema {
    additional: bool,
    properties: Map<String, Value>,
    required: Vec<String>,
}

/// Per-property options.
#[derive(Debug, Clone, Default)]
pub struct Prop {
    required: bool,
    label: Option<String>,
    description: Option<String>,
}

impl Prop {
    /// A required property.
    #[must_use]
    pub fn required() -> Self {
        Self {
            required: true,
            ..Self::default()
        }
    }

    /// An optional property.
    #[must_use]
    pub fn optional() -> Self {
        Self::default()
    }

    /// Sets the builder label (`title`).
    #[must_use]
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Sets the description.
    #[must_use]
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }
}

impl ConfigSchema {
    /// An object schema (`additional`: whether unknown keys are allowed).
    #[must_use]
    pub fn object(additional: bool) -> Self {
        Self {
            additional,
            ..Self::default()
        }
    }

    fn with(mut self, name: &str, prop: Prop, keywords: Value) -> Self {
        let mut property = Map::new();
        if let Value::Object(keywords) = keywords {
            for (key, value) in keywords {
                if !value.is_null() {
                    property.insert(key, value);
                }
            }
        }
        if let Some(label) = prop.label {
            property.insert("title".to_owned(), Value::String(label));
        }
        if let Some(description) = prop.description {
            property.insert("description".to_owned(), Value::String(description));
        }
        self.properties.insert(name.to_owned(), Value::Object(property));
        if prop.required && !self.required.iter().any(|existing| existing == name) {
            self.required.push(name.to_owned());
        }
        self
    }

    /// A string.
    #[must_use]
    pub fn string(
        self,
        name: &str,
        prop: Prop,
        min_length: Option<u64>,
        max_length: Option<u64>,
        pattern: Option<&str>,
        format: Option<&str>,
    ) -> Self {
        self.with(name, prop, json!({"type": "string", "minLength": min_length, "maxLength": max_length, "pattern": pattern, "format": format}))
    }

    /// An integer.
    #[must_use]
    pub fn integer(self, name: &str, prop: Prop, min: Option<i64>, max: Option<i64>) -> Self {
        self.with(name, prop, json!({"type": "integer", "minimum": min, "maximum": max}))
    }

    /// A number.
    #[must_use]
    pub fn number(self, name: &str, prop: Prop, min: Option<f64>, max: Option<f64>) -> Self {
        self.with(name, prop, json!({"type": "number", "minimum": min, "maximum": max}))
    }

    /// A boolean.
    #[must_use]
    pub fn boolean(self, name: &str, prop: Prop, default: Option<bool>) -> Self {
        self.with(name, prop, json!({"type": "boolean", "default": default}))
    }

    /// One of `values`.
    #[must_use]
    pub fn enumeration<V: Into<Value>>(
        self,
        name: &str,
        values: impl IntoIterator<Item = V>,
        prop: Prop,
        default: Option<Value>,
    ) -> Self {
        let values: Vec<Value> = values.into_iter().map(Into::into).collect();
        let schema = Map::from_iter([
            ("enum".to_owned(), Value::Array(values)),
            ("default".to_owned(), default.unwrap_or(Value::Null)),
        ]);
        self.with(name, prop, Value::Object(schema))
    }

    /// A list of `items` (a schema, or a type name).
    #[must_use]
    pub fn list(self, name: &str, items: Value, prop: Prop, min_items: Option<u64>, max_items: Option<u64>) -> Self {
        let items = match items {
            Value::String(kind) => json!({"type": kind}),
            other => other,
        };
        self.with(
            name,
            prop,
            json!({"type": "array", "items": items, "minItems": min_items, "maxItems": max_items}),
        )
    }

    /// A nested object.
    #[must_use]
    pub fn nested(self, name: &str, schema: &Self, prop: Prop) -> Self {
        self.with(name, prop, schema.to_value())
    }

    /// A value (literal, ref or relative).
    #[must_use]
    pub fn value(self, name: &str, prop: Prop) -> Self {
        self.reference(name, "value", prop, false)
    }

    /// A party.
    #[must_use]
    pub fn party(self, name: &str, owner_specific: bool, prop: Prop) -> Self {
        self.reference(name, "party", prop, owner_specific)
    }

    /// A list of parties.
    #[must_use]
    pub fn parties(self, name: &str, owner_specific: bool, prop: Prop) -> Self {
        self.reference(name, "parties", prop, owner_specific)
    }

    /// A duration.
    #[must_use]
    pub fn duration(self, name: &str, prop: Prop) -> Self {
        self.reference(name, "duration", prop, false)
    }

    /// A condition.
    #[must_use]
    pub fn condition(self, name: &str, prop: Prop) -> Self {
        self.reference(name, "condition", prop, false)
    }

    /// A field path.
    #[must_use]
    pub fn field(self, name: &str, prop: Prop) -> Self {
        self.reference(name, "field", prop, false)
    }

    /// A node id.
    #[must_use]
    pub fn node_id(self, name: &str, prop: Prop) -> Self {
        self.with(name, prop, json!({"type": "string", "format": "node-id"}))
    }

    fn reference(self, name: &str, definition: &str, prop: Prop, owner_specific: bool) -> Self {
        let owner_specific = owner_specific.then_some(true);
        self.with(
            name,
            prop,
            json!({"$ref": format!("#/$defs/{definition}"), "x-workflows-owner-specific": owner_specific}),
        )
    }

    /// The JSON Schema.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut schema = Map::new();
        schema.insert("type".to_owned(), Value::from("object"));
        if !self.required.is_empty() {
            schema.insert("required".to_owned(), json!(self.required));
        }
        schema.insert("additionalProperties".to_owned(), Value::Bool(self.additional));
        let properties = if self.properties.is_empty() {
            json!([])
        } else {
            Value::Object(self.properties.clone())
        };
        schema.insert("properties".to_owned(), properties);
        Value::Object(schema)
    }
}

//! The config-schema validator, as the PHP twin's `SchemaValidatorTest` and `ConfigSchemaTest`.

// The fixtures key users, companies and documents by integers: the string-key builds run
// `string_keys.rs` instead.
#![cfg(not(any(
    feature = "uuid-keys",
    feature = "ulid-keys",
    feature = "uuid-owner-keys",
    feature = "ulid-owner-keys",
    feature = "uuid-subject-keys",
    feature = "ulid-subject-keys"
)))]
// One test per PHP test, so some run long; scripted step types are async by trait.
#![allow(
    clippy::too_many_lines,
    clippy::unused_async,
    clippy::field_reassign_with_default,
    clippy::items_after_statements
)]

mod common;

use laravel::testing::prelude::*;
use serde_json::{Value, json};
use workflows_for_rust_laravel::schema::{ConfigSchema, Prop, assert_supported, validate};
use workflows_for_rust_laravel::steps::catalogue;

fn errors(schema: &Value, value: &Value) -> Vec<String> {
    validate(schema, value)
        .into_iter()
        .map(|error| format!("{} {}", error.path, error.keyword).trim().to_owned())
        .collect()
}

#[test]
fn validates_the_supported_keywords() {
    let cases: Vec<(Value, Value, Vec<&str>)> = vec![
        (json!({"type": "string"}), json!("x"), vec![]),
        (json!({"type": ["integer", "null"]}), json!(null), vec![]),
        (json!({"type": "integer"}), json!("x"), vec!["type"]),
        (json!({"type": "number"}), json!(1.5), vec![]),
        (json!({"type": "boolean"}), json!("yes"), vec!["type"]),
        (json!({"type": "object"}), json!({"a": 1}), vec![]),
        (json!({"type": "object"}), json!([]), vec![]),
        (json!({"type": "array"}), json!([1, 2]), vec![]),
        (json!({"enum": ["a", "b"]}), json!("c"), vec!["enum"]),
        (json!({"const": "same"}), json!("other"), vec!["const"]),
        (
            json!({"type": "object", "required": ["a"]}),
            json!({"b": 1}),
            vec!["/a required"],
        ),
        (
            json!({"type": "object", "properties": {"a": {"type": "integer"}}, "additionalProperties": false}),
            json!({"a": 1, "b": 2}),
            vec!["/b additionalProperties"],
        ),
        (
            json!({"type": "object", "additionalProperties": {"type": "string"}}),
            json!({"b": 2}),
            vec!["/b type"],
        ),
        (
            json!({"type": "object", "properties": {"a": {"type": "integer", "minimum": 5}}}),
            json!({"a": 1}),
            vec!["/a minimum"],
        ),
        (
            json!({"type": "array", "items": {"type": "integer"}}),
            json!([1, "x"]),
            vec!["/1 type"],
        ),
        (
            json!({"type": "array", "minItems": 2, "maxItems": 3}),
            json!([1]),
            vec!["minItems"],
        ),
        (json!({"type": "array", "maxItems": 1}), json!([1, 2]), vec!["maxItems"]),
        (
            json!({"type": "array", "uniqueItems": true}),
            json!([1, 1]),
            vec!["uniqueItems"],
        ),
        (
            json!({"type": "string", "minLength": 2, "maxLength": 3}),
            json!("x"),
            vec!["minLength"],
        ),
        (
            json!({"type": "string", "maxLength": 3}),
            json!("xxxx"),
            vec!["maxLength"],
        ),
        (
            json!({"type": "integer", "maximum": 5, "exclusiveMinimum": 1}),
            json!(1),
            vec!["exclusiveMinimum"],
        ),
        (
            json!({"type": "integer", "exclusiveMaximum": 5}),
            json!(5),
            vec!["exclusiveMaximum"],
        ),
        (json!({"type": "integer", "maximum": 5}), json!(6), vec!["maximum"]),
        (
            json!({"type": "integer", "multipleOf": 5}),
            json!(12),
            vec!["multipleOf"],
        ),
        (
            json!({"type": "string", "pattern": "^[a-z]+$"}),
            json!("ABC"),
            vec!["pattern"],
        ),
        (json!({"type": "string", "pattern": "^[a-z]+$"}), json!("abc"), vec![]),
        (
            json!({"oneOf": [{"type": "string"}, {"type": "integer"}]}),
            json!(true),
            vec!["oneOf"],
        ),
        (
            json!({"anyOf": [{"type": "string"}, {"type": "integer"}]}),
            json!(1),
            vec![],
        ),
        (
            json!({"anyOf": [{"type": "string"}, {"type": "integer"}]}),
            json!(true),
            vec!["anyOf"],
        ),
        (
            json!({"allOf": [{"type": "integer"}, {"minimum": 3}]}),
            json!(1),
            vec!["minimum"],
        ),
        (
            json!({"$ref": "#/$defs/party"}),
            json!({"kind": "nobody"}),
            vec!["/kind enum"],
        ),
        (
            json!({"$defs": {"x": {"type": "string"}}, "$ref": "#/$defs/x"}),
            json!(1),
            vec!["type"],
        ),
        (json!({"$ref": "#/$defs/nope"}), json!(1), vec!["$ref"]),
        (
            json!({"type": "string", "format": "date"}),
            json!("2026-02-30"),
            vec!["format"],
        ),
        (
            json!({"type": "string", "format": "date-time"}),
            json!("2026-11-09T10:00:00Z"),
            vec![],
        ),
        (
            json!({"type": "string", "format": "duration"}),
            json!("two days"),
            vec!["format"],
        ),
        (
            json!({"type": "string", "format": "timezone"}),
            json!("Mars/Base"),
            vec!["format"],
        ),
        (
            json!({"type": "string", "format": "cron"}),
            json!("0 9 * * 1-5"),
            vec![],
        ),
        (
            json!({"type": "string", "format": "cron"}),
            json!("nope"),
            vec!["format"],
        ),
        (
            json!({"type": "string", "format": "field-path"}),
            json!("subject.amount"),
            vec![],
        ),
        (
            json!({"type": "string", "format": "node-id"}),
            json!("Not An Id"),
            vec!["format"],
        ),
        (
            json!({"$ref": "#/$defs/duration"}),
            json!({"amount": 2, "unit": "business_days"}),
            vec![],
        ),
        (
            json!({"type": "string", "title": "T", "description": "D", "default": "x", "examples": ["x"], "x-workflows-field-types": ["decimal"]}),
            json!("x"),
            vec![],
        ),
    ];
    for (schema, value, expected) in cases {
        assert_eq!(errors(&schema, &value), expected, "{schema} / {value}");
    }
}

#[laravel::test(app = common::create)]
async fn refuses_unsupported_keywords_remote_refs_unknown_formats_and_bad_patterns(app: Application) {
    let _ = &app;
    let cases = [
        (
            json!({"type": "object", "properties": {"a": {"if": {"type": "string"}}}}),
            "if",
        ),
        (json!({"$ref": "https://example.com/schema.json"}), "$ref"),
        (json!({"type": "string", "format": "email"}), "format"),
        (json!({"type": "string", "pattern": "(unclosed"}), "pattern"),
        (
            json!({"type": "array", "items": {"patternProperties": {}}}),
            "patternProperties",
        ),
        (json!({"oneOf": [{"dependentRequired": {}}]}), "dependentRequired"),
    ];
    for (schema, keyword) in cases {
        let error = assert_supported(&schema, "acme.thing").expect_err("refused");
        assert!(error.to_string().contains(keyword), "{schema}: {error}");
    }
    assert!(
        assert_supported(
            &json!({"type": "object", "properties": {"a": {"type": "string"}}}),
            "acme.thing"
        )
        .is_ok()
    );
}

#[laravel::test(app = common::create)]
async fn bounds_validation_depth_and_work(app: Application) {
    let _ = &app;
    let schema = json!({"type": "array", "items": {"$ref": "#/$defs/deep"}, "$defs": {"deep": {"type": "array", "items": {"$ref": "#/$defs/deep"}}}});
    let mut value = json!([]);
    for _ in 0..60 {
        value = json!([value]);
    }
    assert!(errors(&schema, &value).iter().any(|error| error.ends_with("bounds")));

    let mut deep = json!({});
    for _ in 0..40 {
        deep = json!({"items": deep});
    }
    let error = assert_supported(&deep, "acme.deep").expect_err("too deep");
    assert!(error.to_string().contains("depth"), "{error}");
}

fn with_prefixes(prefixes: &'static str) -> Application {
    common::configure()
        .with_env("WORKFLOWS_SCHEMA_EXTENSION_PREFIXES", prefixes)
        .create()
}

fn opernity() -> Application {
    with_prefixes("x-opernity-,x-acme-ui-")
}

#[laravel::test(app = common::create)]
async fn refuses_an_unregistered_extension_prefix(app: Application) {
    let _ = &app;
    let schema = json!({"type": "object", "properties": {"agent": {"type": "string", "x-opernity-agent-picker": true, "x-workflows-owner-specific": true}}});
    let error = assert_supported(&schema, "acme.agent").expect_err("unregistered");
    assert!(error.to_string().contains("x-opernity-agent-picker"), "{error}");
}

#[laravel::test(app = opernity)]
async fn accepts_the_extension_prefixes_a_host_registers(app: Application) {
    let _ = &app;
    let schema = json!({"type": "object", "properties": {"agent": {"type": "string", "x-opernity-agent-picker": true, "x-workflows-owner-specific": true}}});
    assert!(assert_supported(&schema, "acme.agent").is_ok());
    assert!(
        assert_supported(
            &json!({"type": "object", "items": {"x-acme-ui-widget": "select"}}),
            "acme.agent"
        )
        .is_ok()
    );
    let error = assert_supported(&json!({"x-other-thing": 1}), "acme.agent").expect_err("other");
    assert!(error.to_string().contains("x-other-thing"));
    assert_eq!(
        validate(&schema, &json!({"agent": "a1"})),
        [] as [workflows_for_rust_laravel::schema::SchemaError; 0]
    );
    assert_eq!(
        workflows_for_rust_laravel::WorkflowsConfig::current().extension_prefixes(),
        ["x-workflows-", "x-opernity-", "x-acme-ui-"]
    );
}

fn deduplicated() -> Application {
    with_prefixes("x-opernity-, x-workflows-")
}

#[laravel::test(app = deduplicated)]
async fn reads_the_extension_prefixes_from_a_comma_list(app: Application) {
    let _ = &app;
    assert_eq!(
        workflows_for_rust_laravel::WorkflowsConfig::current().extension_prefixes(),
        ["x-workflows-", "x-opernity-"]
    );
}

#[test]
fn refuses_an_extension_prefix_that_is_not_x_dash() {
    for prefix in ["opernity-", "x-opernity", "x-", "x-Opernity-", "x--", "x-a--b-", "type"] {
        let config = workflows_for_rust_laravel::WorkflowsConfig {
            primary_key_type: workflows_for_rust_laravel::primary_key_type().to_owned(),
            key_type: workflows_for_rust_laravel::key_type().to_owned(),
            owner_key_type: Some(workflows_for_rust_laravel::owner_key_type().to_owned()),
            subject_key_type: Some(workflows_for_rust_laravel::subject_key_type().to_owned()),
            schema_extension_prefixes: vec![prefix.to_owned()],
            ..workflows_for_rust_laravel::WorkflowsConfig::default()
        };
        let error = config.validate().expect_err(prefix);
        assert!(
            error.to_string().contains("WORKFLOWS_SCHEMA_EXTENSION_PREFIXES"),
            "{prefix}: {error}"
        );
    }
    let config = workflows_for_rust_laravel::WorkflowsConfig {
        primary_key_type: workflows_for_rust_laravel::primary_key_type().to_owned(),
        key_type: workflows_for_rust_laravel::key_type().to_owned(),
        owner_key_type: Some(workflows_for_rust_laravel::owner_key_type().to_owned()),
        subject_key_type: Some(workflows_for_rust_laravel::subject_key_type().to_owned()),
        schema_extension_prefixes: vec!["x-acme-ui-".to_owned()],
        ..workflows_for_rust_laravel::WorkflowsConfig::default()
    };
    assert!(config.validate().is_ok());
}

#[test]
fn builds_config_schemas() {
    let nested = ConfigSchema::object(true).string("x", Prop::optional(), None, None, None, None);
    let schema = ConfigSchema::object(false)
        .string(
            "title",
            Prop::required().label("Title").description("The title"),
            Some(1),
            Some(200),
            Some("^[A-Za-z ]+$"),
            None,
        )
        .string("due", Prop::optional(), None, None, None, Some("date"))
        .integer("count", Prop::optional(), Some(1), Some(9))
        .number("ratio", Prop::optional(), Some(0.0), Some(1.0))
        .boolean("urgent", Prop::optional(), Some(false))
        .enumeration("priority", ["low", "high"], Prop::optional(), Some(json!("low")))
        .list("tags", json!("string"), Prop::optional(), Some(1), Some(5))
        .list("rows", json!({"type": "object"}), Prop::optional(), None, None)
        .nested("extra", &nested, Prop::optional())
        .value("amount", Prop::optional())
        .party("approver", true, Prop::optional())
        .parties("watchers", false, Prop::optional())
        .duration("wait", Prop::optional())
        .condition("when", Prop::optional())
        .field("target", Prop::optional())
        .node_id("next", Prop::optional())
        .to_value();
    assert!(assert_supported(&schema, "acme.schema").is_ok(), "{schema}");
    assert_eq!(schema["type"], json!("object"));
    assert_eq!(schema["additionalProperties"], json!(false));
    assert_eq!(schema["required"], json!(["title"]));
    assert_eq!(schema["properties"]["title"]["title"], json!("Title"));
    assert_eq!(schema["properties"]["priority"]["enum"], json!(["low", "high"]));
    assert_eq!(schema["properties"]["tags"]["items"], json!({"type": "string"}));
    assert_eq!(
        validate(&schema, &json!({"title": "x", "count": 3, "urgent": true})),
        [] as [workflows_for_rust_laravel::schema::SchemaError; 0]
    );
    assert_eq!(
        validate(&schema, &json!({"count": 0})).len(),
        2,
        "{:?}",
        validate(&schema, &json!({"count": 0}))
    );
}

fn agent_prefix() -> Application {
    with_prefixes("x-opernity-")
}

#[laravel::test(app = agent_prefix)]
async fn registers_a_host_step_type_whose_schema_uses_a_registered_prefix(app: Application) {
    let _ = &app;
    let catalogue = catalogue().await;
    catalogue.register(std::sync::Arc::new(AgentStep)).expect("registered");
    assert!(catalogue.find("opernity.agent").is_some());
}

struct AgentStep;

#[workflows_for_rust_laravel::async_trait]
impl workflows_for_rust_laravel::steps::StepType for AgentStep {
    fn key(&self) -> String {
        "opernity.agent".to_owned()
    }

    fn label(&self) -> String {
        "Agent".to_owned()
    }

    fn config_schema(&self) -> Value {
        json!({"type": "object", "properties": {"agent": {"type": "string", "x-opernity-agent-picker": true}}})
    }

    fn has_side_effects(&self) -> bool {
        false
    }

    async fn handle(
        &self,
        _context: &workflows_for_rust_laravel::steps::StepContext,
    ) -> workflows_for_rust_laravel::steps::StepOutcome {
        Ok(workflows_for_rust_laravel::steps::StepResult::complete(
            "next",
            serde_json::Map::new(),
        ))
    }
}

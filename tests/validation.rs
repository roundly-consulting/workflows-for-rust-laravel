//! Graph validation, as the PHP twin's `ValidationTest`.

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
// Fixture builders take `json!` literals by value, as they read best at the call site.
#![allow(clippy::needless_pass_by_value)]
// The test harness wants async test bodies, also where nothing is awaited.
#![allow(clippy::unused_async)]
#![allow(clippy::too_many_lines)]

mod common;

use laravel::testing::prelude::*;
use serde_json::{Value, json};
use workflows_for_rust_laravel::data::{ValidationError, ValidationReport};
use workflows_for_rust_laravel::enums::{Severity, ValidationCode};
use workflows_for_rust_laravel::workflows;

use common::{graph, node, node_with};

async fn inspect(graph: Value, subject_type: Option<&str>) -> ValidationReport {
    workflows()
        .await
        .versions()
        .validate(graph, subject_type.map(str::to_owned), None)
        .await
        .expect("validates")
}

fn codes(report: &ValidationReport) -> Vec<String> {
    report
        .errors
        .iter()
        .map(|error| match &error.node {
            Some(node) => format!("{}@{node}", error.code.as_str()),
            None => error.code.as_str().to_owned(),
        })
        .collect()
}

fn start() -> Value {
    node("start", "trigger", json!({"trigger": "manual"}))
}

fn end(id: &str) -> Value {
    node(id, "end", json!([]))
}

fn amount_gt() -> Value {
    json!({"field": "subject.amount", "op": "gt", "value": "1"})
}

fn contains_all(report: &ValidationReport, expected: &[&str]) {
    let codes = codes(report);
    for code in expected {
        assert!(codes.iter().any(|found| found == code), "{code} not in {codes:?}");
    }
}

#[laravel::test(app = common::create)]
async fn accepts_a_valid_graph(app: Application) {
    let _ = &app;
    let report = inspect(
        graph(vec![start(), end("done")], &[("start", "done", None)], Value::Null),
        Some("document"),
    )
    .await;
    assert!(report.valid());
    assert_eq!(
        report.errors,
        [] as [workflows_for_rust_laravel::data::ValidationError; 0]
    );
    assert_eq!(report.to_value()["valid"], json!(true));
}

#[laravel::test(app = common::create)]
async fn stops_at_structural_errors(app: Application) {
    let _ = &app;
    let schema = "roundly.workflows.graph/v1";
    let cases = [
        (
            json!({"schema": "v0", "nodes": [], "edges": []}),
            "invalid_schema_version",
        ),
        (
            json!({"schema": schema, "nodes": "x", "edges": []}),
            "invalid_structure",
        ),
        (
            json!({"schema": schema, "nodes": [], "edges": {"a": 1}}),
            "invalid_structure",
        ),
        (
            graph(vec![json!({"id": "Start", "type": "trigger"})], &[], Value::Null),
            "invalid_node_id",
        ),
        (graph(vec![json!("x")], &[], Value::Null), "invalid_structure"),
        (graph(vec![start(), start()], &[], Value::Null), "duplicate_node"),
        (graph(vec![json!({"id": "a"})], &[], Value::Null), "invalid_structure"),
        (
            graph(vec![json!({"id": "a", "type": "end", "config": "x"})], &[], Value::Null),
            "invalid_structure",
        ),
        (
            graph(
                vec![json!({"id": "a", "type": "end", "escalations": {"x": 1}})],
                &[],
                Value::Null,
            ),
            "invalid_structure",
        ),
        (
            graph(vec![start()], &[("start", "nowhere", None)], Value::Null),
            "dangling_edge",
        ),
        (
            json!({"schema": schema, "nodes": [start()], "edges": [{"from": "start"}]}),
            "invalid_structure",
        ),
        (
            json!({"schema": schema, "settings": "x", "nodes": [], "edges": []}),
            "invalid_structure",
        ),
    ];
    for (graph, code) in cases {
        let report = inspect(graph.clone(), Some("document")).await;
        assert!(!report.valid(), "{graph}");
        assert_eq!(report.errors[0].code.as_str(), code, "{graph}");
    }
}

fn small() -> Application {
    common::create_with(&[("WORKFLOWS_GRAPH_MAX_NODES", "2")])
}

#[laravel::test(app = small)]
async fn refuses_an_oversized_graph(app: Application) {
    let _ = &app;
    let report = inspect(
        graph(vec![start(), end("a"), end("b")], &[], Value::Null),
        Some("document"),
    )
    .await;
    assert_eq!(codes(&report), ["graph_too_large"]);
}

#[laravel::test(app = common::create)]
async fn reports_unknown_types_trigger_counts_misplaced_edges_and_a_missing_end(app: Application) {
    let _ = &app;
    let report = inspect(
        graph(
            vec![
                start(),
                node("again", "trigger", json!({"trigger": "manual"})),
                node("odd", "acme.nope", json!([])),
                end("done"),
            ],
            &[
                ("start", "done", None),
                ("again", "done", None),
                ("done", "start", None),
            ],
            Value::Null,
        ),
        Some("document"),
    )
    .await;
    contains_all(
        &report,
        &[
            "unknown_node_type@odd",
            "trigger_count@again",
            "trigger_has_incoming@start",
            "end_has_outgoing@done",
        ],
    );
    assert_eq!(
        report
            .find(ValidationCode::UnknownNodeType, Some("odd"))
            .map(|error| error.message.clone()),
        Some("The node \"odd\" has an unknown type \"acme.nope\".".to_owned())
    );
    let text = report.to_value().to_string();
    assert!(!text.contains("\\\\"), "{text}");

    let report = inspect(
        graph(
            vec![start(), node("task", "acme.create_task", json!({"title": "x"}))],
            &[("start", "task", None)],
            Value::Null,
        ),
        Some("document"),
    )
    .await;
    contains_all(&report, &["no_end"]);
}

#[laravel::test(app = common::create)]
async fn reports_adapters_whose_package_is_missing(app: Application) {
    let _ = &app;
    let report = inspect(
        graph(
            vec![
                start(),
                node(
                    "approve",
                    "approval",
                    json!({"approvers": [{"kind": "role", "role": "legal"}], "rule": "any"}),
                ),
                node("go", "transition", json!({"transition": "x"})),
                end("done"),
            ],
            &[
                ("start", "approve", None),
                ("approve", "go", Some("approved")),
                ("go", "done", Some("transitioned")),
            ],
            Value::Null,
        ),
        Some("document"),
    )
    .await;
    if !cfg!(feature = "approvals") {
        contains_all(&report, &["adapter_missing@approve"]);
        assert_eq!(
            report
                .find(ValidationCode::AdapterMissing, Some("approve"))
                .map(|error| error.params["package"].clone()),
            Some(json!("approvals-for-rust-laravel"))
        );
    }
    if !cfg!(feature = "lifecycle") {
        contains_all(&report, &["adapter_missing@go"]);
    }
    let report = inspect(
        graph(
            vec![
                node("start", "trigger", json!({"trigger": "manual", "form": "purchase"})),
                end("done"),
            ],
            &[("start", "done", None)],
            Value::Null,
        ),
        None,
    )
    .await;
    if !cfg!(feature = "forms") {
        assert!(report.has(ValidationCode::AdapterMissing, Some("start")));
    }
}

#[laravel::test(app = common::create)]
async fn validates_node_config_against_the_type_schema(app: Application) {
    let _ = &app;
    let report = inspect(
        graph(
            vec![
                start(),
                node("task", "acme.create_task", json!({"title": 7, "extra": 1})),
                end("done"),
            ],
            &[("start", "task", None), ("task", "done", None)],
            Value::Null,
        ),
        Some("document"),
    )
    .await;
    let error = report
        .find(ValidationCode::InvalidConfig, Some("task"))
        .expect("invalid config");
    assert_eq!(error.path.as_deref(), Some("/title"));
    assert_eq!(
        Value::Object(error.params.clone()),
        json!({"keyword": "type", "expected": "string"})
    );
}

#[laravel::test(app = common::create)]
async fn checks_outcome_edges(app: Application) {
    let _ = &app;
    let report = inspect(
        graph(
            vec![
                start(),
                node("check", "condition", json!({"when": amount_gt()})),
                end("done"),
            ],
            &[
                ("start", "check", None),
                ("check", "done", Some("true")),
                ("check", "done", Some("true")),
                ("check", "done", Some("maybe")),
            ],
            Value::Null,
        ),
        Some("document"),
    )
    .await;
    contains_all(
        &report,
        &[
            "missing_outcome@check",
            "duplicate_outcome@check",
            "unknown_outcome@check",
        ],
    );
    assert_eq!(
        report
            .find(ValidationCode::MissingOutcome, Some("check"))
            .map(|error| Value::Object(error.params.clone())),
        Some(json!({"outcome": "false"}))
    );
    assert!(
        inspect(
            graph(
                vec![start(), end("done")],
                &[("start", "done", Some("next"))],
                Value::Null
            ),
            Some("document")
        )
        .await
        .valid()
    );
}

#[laravel::test(app = common::create)]
async fn reports_unreachable_nodes_and_unguarded_cycles(app: Application) {
    let _ = &app;
    let report = inspect(
        graph(
            vec![
                start(),
                end("done"),
                node("orphan", "acme.create_task", json!({"title": "x"})),
                end("island"),
            ],
            &[("start", "done", None), ("orphan", "island", None)],
            Value::Null,
        ),
        Some("document"),
    )
    .await;
    contains_all(&report, &["unreachable_node@orphan", "unreachable_node@island"]);

    let task = |id: &str| node(id, "acme.create_task", json!({"title": id}));
    let report = inspect(
        graph(
            vec![
                start(),
                task("a"),
                task("b"),
                node("check", "condition", json!({"when": amount_gt()})),
                end("done"),
            ],
            &[
                ("start", "a", None),
                ("a", "b", None),
                ("b", "check", None),
                ("check", "a", Some("true")),
                ("check", "done", Some("false")),
            ],
            Value::Null,
        ),
        Some("document"),
    )
    .await;
    let error = report.find(ValidationCode::CycleWithoutBreaker, None).expect("cycle");
    assert_eq!(error.node.as_deref(), Some("a"));
    assert_eq!(error.params["nodes"], json!(["a", "b", "check"]));

    assert!(
        inspect(
            graph(
                vec![
                    start(),
                    task("a"),
                    node("wait", "delay", json!({"for": "PT1H"})),
                    node("check", "condition", json!({"when": amount_gt()})),
                    end("done"),
                ],
                &[
                    ("start", "a", None),
                    ("a", "wait", None),
                    ("wait", "check", None),
                    ("check", "a", Some("true")),
                    ("check", "done", Some("false")),
                ],
                Value::Null,
            ),
            Some("document"),
        )
        .await
        .valid()
    );
    assert!(
        inspect(
            graph(
                vec![
                    start(),
                    task("a"),
                    node("again", "loop", json!({"max": 3})),
                    end("done")
                ],
                &[
                    ("start", "a", None),
                    ("a", "again", None),
                    ("again", "a", Some("continue")),
                    ("again", "done", Some("exhausted")),
                ],
                Value::Null,
            ),
            Some("document"),
        )
        .await
        .valid()
    );
    let report = inspect(
        graph(
            vec![
                start(),
                node("a", "condition", json!({"when": amount_gt()})),
                task("b"),
                node("again", "loop", json!({"max": 2})),
                end("done"),
            ],
            &[
                ("start", "a", None),
                ("a", "b", Some("true")),
                ("b", "a", None),
                ("a", "again", Some("false")),
                ("again", "a", Some("continue")),
                ("again", "done", Some("exhausted")),
            ],
            Value::Null,
        ),
        Some("document"),
    )
    .await;
    assert_eq!(
        report
            .find(ValidationCode::CycleWithoutBreaker, None)
            .map(|error| error.params["nodes"].clone()),
        Some(json!(["a", "b"]))
    );
}

fn low_loops() -> Application {
    common::create_with(&[("WORKFLOWS_LIMITS_MAX_LOOP_ITERATIONS", "5")])
}

#[laravel::test(app = low_loops)]
async fn validates_the_loop_limit_branch_outcomes_and_delay_modes(app: Application) {
    let _ = &app;
    let report = inspect(
        graph(
            vec![
                start(),
                node("again", "loop", json!({"max": 6})),
                node(
                    "pick",
                    "branch",
                    json!({"cases": [
                        {"outcome": "big", "when": amount_gt()},
                        {"outcome": "big", "when": {"field": "subject.amount", "op": "lt", "value": "1"}},
                    ], "default": "big"}),
                ),
                node("wait", "delay", json!({"for": "PT1H", "until": "2026-12-01T00:00:00Z"})),
                node("pause", "delay", json!({"offset": "P1D", "for": "P1D"})),
                node("later", "delay", json!({"until_field": "subject.title"})),
                node("back", "delay", json!({"for": "-P1D"})),
                end("done"),
            ],
            &[
                ("start", "again", None),
                ("again", "pick", Some("continue")),
                ("again", "done", Some("exhausted")),
                ("pick", "wait", Some("big")),
                ("wait", "pause", None),
                ("pause", "later", None),
                ("later", "back", None),
                ("back", "done", None),
            ],
            Value::Null,
        ),
        Some("document"),
    )
    .await;
    contains_all(
        &report,
        &[
            "invalid_config@again",
            "invalid_config@pick",
            "invalid_config@wait",
            "invalid_config@pause",
            "invalid_value@later",
            "invalid_config@back",
        ],
    );
    let report = inspect(
        graph(
            vec![
                start(),
                node(
                    "pick",
                    "branch",
                    json!({"cases": [{"outcome": "Big", "when": amount_gt()}], "default": "other"}),
                ),
                end("done"),
            ],
            &[("start", "pick", None), ("pick", "done", Some("other"))],
            Value::Null,
        ),
        Some("document"),
    )
    .await;
    assert_eq!(
        report
            .find(ValidationCode::InvalidConfig, Some("pick"))
            .and_then(|error| error.path.clone()),
        Some("/cases/0/outcome".to_owned())
    );
}

#[laravel::test(app = common::create)]
async fn validates_the_graph_settings(app: Application) {
    let _ = &app;
    let base = || vec![start(), end("done")];
    assert_eq!(
        codes(
            &inspect(
                graph(
                    base(),
                    &[("start", "done", None)],
                    json!({"limits": {"max_steps": 500}})
                ),
                Some("document")
            )
            .await
        ),
        ["invalid_config"]
    );
    assert!(
        inspect(
            graph(base(), &[("start", "done", None)], json!({"limits": {"max_steps": 50}})),
            Some("document")
        )
        .await
        .valid()
    );
    let report = inspect(
        graph(
            base(),
            &[("start", "done", None)],
            json!({"actor": "admin", "timezone": "Mars/Base", "calendar": "opening_hours:main", "retry": {"max_attempts": 99}}),
        ),
        Some("document"),
    )
    .await;
    let found: Vec<String> = report
        .errors
        .iter()
        .map(|error| format!("{} {}", error.code.as_str(), error.path.clone().unwrap_or_default()))
        .collect();
    assert_eq!(
        found,
        [
            "invalid_config /settings/actor",
            "invalid_config /settings/timezone",
            "unknown_calendar /settings/calendar",
            "invalid_config /settings/retry",
        ]
    );
    let schedule = graph(
        vec![
            node("start", "trigger", json!({"trigger": "schedule", "cron": "0 9 * * *"})),
            end("done"),
        ],
        &[("start", "done", None)],
        json!({"actor": "on_behalf_of"}),
    );
    assert_eq!(codes(&inspect(schedule, None).await), ["actor_requires_user@start"]);
}

#[laravel::test(app = common::create)]
async fn validates_trigger_configs(app: Application) {
    let _ = &app;
    let cases = [
        (json!({"trigger": "event"}), "invalid_config"),
        (json!({"trigger": "event", "event": "Bad Key"}), "invalid_config"),
        (json!({"trigger": "webhook"}), "invalid_config"),
        (json!({"trigger": "schedule", "cron": "0 9 L * *"}), "invalid_config"),
        (json!({"trigger": "schedule"}), "invalid_cron"),
        (
            json!({"trigger": "schedule", "preset": {"every": "minutes"}}),
            "invalid_cron",
        ),
        (
            json!({"trigger": "manual", "inputs": [{"name": "a", "type": "string"}, {"name": "a", "type": "string"}]}),
            "invalid_config",
        ),
        (
            json!({"trigger": "manual", "inputs": [{"name": "a", "type": "string", "rules": ["regex:/x/"]}]}),
            "invalid_config",
        ),
        (
            json!({"trigger": "manual", "condition": {"field": "input.nope", "op": "empty"}}),
            "unknown_input",
        ),
    ];
    for (config, code) in cases {
        let report = inspect(
            graph(
                vec![node("start", "trigger", config.clone()), end("done")],
                &[("start", "done", None)],
                Value::Null,
            ),
            None,
        )
        .await;
        contains_all(&report, &[&format!("{code}@start")]);
    }
}

#[laravel::test(app = common::create)]
async fn reports_an_unknown_subject_type(app: Application) {
    let _ = &app;
    let report = inspect(
        graph(vec![start(), end("done")], &[("start", "done", None)], Value::Null),
        Some("nope"),
    )
    .await;
    assert_eq!(codes(&report), ["unknown_subject_type"]);
}

#[laravel::test(app = common::create)]
async fn validates_set_field_targets(app: Application) {
    let _ = &app;
    let cases = [
        (json!({"field": "subject.amount", "value": "1"}), "field_not_writable"),
        (
            json!({"field": "subject.approver_manager", "value": 1}),
            "field_not_writable",
        ),
        (json!({"field": "input.x", "value": 1}), "field_not_writable"),
        (json!({"field": "subject.nope", "value": 1}), "unknown_field"),
        (json!({"field": "subject.priority", "value": {"a": 1}}), "invalid_value"),
        (
            json!({"field": "subject.priority", "value": {"ref": "subject.nope"}}),
            "unknown_field",
        ),
    ];
    for (config, code) in cases {
        let report = inspect(
            graph(
                vec![start(), node("set", "set_field", config.clone()), end("done")],
                &[("start", "set", None), ("set", "done", None)],
                Value::Null,
            ),
            Some("document"),
        )
        .await;
        contains_all(&report, &[&format!("{code}@set")]);
    }
}

fn waiting(escalations: Value) -> Value {
    graph(
        vec![
            start(),
            node_with(
                "wait",
                "wait",
                json!({"event": "doc.signed"}),
                json!({"escalations": escalations}),
            ),
            end("done"),
        ],
        &[("start", "wait", None), ("wait", "done", Some("received"))],
        Value::Null,
    )
}

#[laravel::test(app = common::create)]
async fn validates_escalation_blocks(app: Application) {
    let _ = &app;
    let chase = json!([{"type": "start_workflow", "definition": "x"}]);
    let mut cases = vec![
        (json!([{"after": "soon", "actions": chase}]), "invalid_config"),
        (json!([{"after": "P1D", "actions": []}]), "invalid_config"),
        (
            json!([{"after": "P1D", "actions": [{"type": "email"}]}]),
            "invalid_config",
        ),
        (
            json!([{"after": "P1D", "actions": [{"type": "reassign", "to": [{"kind": "triggered_by"}]}]}]),
            "invalid_config",
        ),
        (
            json!([{"after": "P1D", "actions": [{"type": "start_workflow", "definition": "nope"}]}]),
            "unknown_definition",
        ),
        (
            json!([{"after": {"amount": 1, "unit": "business_days", "calendar": "nope"}, "actions": chase}]),
            "unknown_calendar",
        ),
    ];
    if !cfg!(feature = "notifications") {
        cases.push((
            json!([{"after": "P1D", "actions": [{"type": "notify"}]}]),
            "adapter_missing",
        ));
    }
    for (escalations, code) in cases {
        let report = inspect(waiting(escalations.clone()), Some("document")).await;
        contains_all(&report, &[&format!("{code}@wait")]);
    }
}

fn one_level() -> Application {
    common::create_with(&[("WORKFLOWS_ESCALATIONS_MAX_LEVELS", "1")])
}

#[laravel::test(app = one_level)]
async fn refuses_escalations_on_a_type_without_them_and_too_many_levels(app: Application) {
    let _ = &app;
    let level = json!({"after": "P1D", "actions": [{"type": "start_workflow", "definition": "x"}]});
    let report = inspect(
        graph(
            vec![
                start(),
                node_with(
                    "task",
                    "acme.create_task",
                    json!({"title": "x"}),
                    json!({"escalations": [level]}),
                ),
                end("done"),
            ],
            &[("start", "task", None), ("task", "done", None)],
            Value::Null,
        ),
        Some("document"),
    )
    .await;
    contains_all(&report, &["invalid_config@task"]);
    let report = inspect(waiting(json!([level, level])), Some("document")).await;
    contains_all(&report, &["invalid_config@wait"]);
}

#[laravel::test(app = common::create)]
async fn separates_errors_from_warnings(app: Application) {
    let _ = &app;
    let report = ValidationReport::new(vec![ValidationError::with_severity(
        ValidationCode::SelfStart,
        Some("a"),
        None,
        None,
        serde_json::Map::new(),
        Severity::Warning,
    )]);
    assert!(report.valid());
    assert_eq!(report.warnings().len(), 1);
    assert_eq!(
        report.errors_only(),
        [] as [&workflows_for_rust_laravel::data::ValidationError; 0]
    );
}

//! The graph builder, as the PHP twin's `GraphBuilderTest` (macros are PHP-only: Rust hosts
//! write an extension trait).

// One test per PHP test, so some run long; scripted step types are async by trait.
#![allow(
    clippy::too_many_lines,
    clippy::unused_async,
    clippy::field_reassign_with_default,
    clippy::items_after_statements
)]

use serde_json::{Map, Value, json};
use workflows_for_rust_laravel::enums::ConditionOperator;
use workflows_for_rust_laravel::graph::build::{
    After, DelayFor, Escalate, GraphBuilder, Input, Party, Ref, Settings, Stage, Trigger, When,
};
use workflows_for_rust_laravel::graph::encode;

fn fixture(path: &str) -> Value {
    let text = std::fs::read_to_string(format!("{}/tests/fixtures/{path}", env!("CARGO_MANIFEST_DIR")))
        .unwrap_or_else(|error| panic!("{path}: {error}"));
    serde_json::from_str(&text).unwrap_or_else(|error| panic!("{path}: {error}"))
}

fn map(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

#[test]
fn builds_the_purchase_approval_fixture_exactly() {
    let requester = || Party::field("subject.requester");
    let graph = GraphBuilder::new()
        .settings(Settings {
            actor: Some("system".into()),
            timezone: Some("Europe/Bratislava".into()),
            calendar: Some("weekdays".into()),
            ..Settings::default()
        })
        .trigger("start", Trigger::event("purchase_request.submitted", None))
        .approval(
            "approve",
            &[Party::field("subject.approver")],
            "any",
            &[],
            Some(After::business_days(5, None)),
            None,
            &[],
        )
        .escalate(
            &After::business_days(2, None),
            [
                Escalate::reassign(&[Party::field("subject.approver_manager")]),
                Escalate::notify("purchase.escalated", &[requester()]),
            ],
        )
        .transition("mark_approved", "approve", None, None)
        .notify("tell_approved", "purchase.approved", &[requester()], Map::new())
        .transition("mark_rejected", "reject", None, None)
        .notify("tell_rejected", "purchase.rejected", &[requester()], Map::new())
        .notify("tell_expired", "purchase.expired", &[requester()], Map::new())
        .end("done", None, None)
        .connect("start", "approve", &[])
        .connect("approve", "mark_approved", &["approved"])
        .connect("approve", "mark_rejected", &["rejected"])
        .connect("approve", "tell_expired", &["expired"])
        .connect("mark_approved", "tell_approved", &["transitioned"])
        .connect("tell_approved", "done", &[])
        .connect("mark_rejected", "tell_rejected", &["transitioned"])
        .chain(&["tell_rejected", "done"])
        .chain(&["tell_expired", "done"]);

    assert_eq!(
        encode(&graph.to_value()),
        encode(&fixture("workflows/purchase-approval.json"))
    );
    let parsed: Value = serde_json::from_str(&graph.to_string()).expect("json");
    assert_eq!(parsed, graph.to_value());
    assert_eq!(Value::from(graph.clone()), graph.to_value());
}

#[test]
fn builds_the_readme_graph_exactly() {
    let graph = GraphBuilder::new()
        .trigger("start", Trigger::manual([]))
        .condition("check", When::field("subject.amount").gt("500"))
        .approval(
            "approve",
            &[Party::field("subject.approver")],
            "any",
            &[],
            None,
            None,
            &[],
        )
        .end("done", None, None)
        .connect("start", "check", &[])
        .connect("check", "approve", &["true"])
        .connect("check", "done", &["false"])
        .connect("approve", "done", &["approved", "rejected", "expired"]);

    assert_eq!(
        graph.to_value(),
        json!({
            "schema": "roundly.workflows.graph/v1",
            "nodes": [
                {"id": "start", "type": "trigger", "config": {"trigger": "manual"}},
                {"id": "check", "type": "condition", "config": {"when": {"field": "subject.amount", "op": "gt", "value": "500"}}},
                {"id": "approve", "type": "approval", "config": {"approvers": [{"kind": "field", "field": "subject.approver"}], "rule": "any"}},
                {"id": "done", "type": "end"},
            ],
            "edges": [
                {"from": "start", "to": "check"},
                {"from": "check", "to": "approve", "outcome": "true"},
                {"from": "check", "to": "done", "outcome": "false"},
                {"from": "approve", "to": "done", "outcome": "approved"},
                {"from": "approve", "to": "done", "outcome": "rejected"},
                {"from": "approve", "to": "done", "outcome": "expired"},
            ],
        })
    );
}

#[test]
fn round_trips_every_fixture_graph_through_from() {
    let dir = format!("{}/tests/fixtures", env!("CARGO_MANIFEST_DIR"));
    let mut files: Vec<String> = ["workflows", "recipes"]
        .iter()
        .flat_map(|sub| {
            std::fs::read_dir(format!("{dir}/{sub}"))
                .expect("dir")
                .map(|entry| format!("{sub}/{}", entry.expect("entry").file_name().to_string_lossy()))
                .collect::<Vec<_>>()
        })
        .collect();
    files.sort();
    assert_eq!(files.len(), 6);
    for file in files {
        let document = fixture(&file);
        let graph = document
            .get("graph")
            .filter(|graph| graph.is_object())
            .cloned()
            .unwrap_or(document);
        assert_eq!(encode(&GraphBuilder::from(&graph).to_value()), encode(&graph), "{file}");
    }
}

#[test]
fn keeps_an_empty_settings_block_and_skips_junk() {
    let source = json!({
        "schema": "roundly.workflows.graph/v1",
        "settings": {},
        "nodes": [{"id": "start", "type": "trigger", "config": {"trigger": "manual"}}, {"id": "done", "type": "end"}],
        "edges": [{"from": "start", "to": "done"}],
    });
    assert_eq!(encode(&GraphBuilder::from(&source).to_value()), encode(&source));
    assert_eq!(
        GraphBuilder::from(&json!({"nodes": ["x", {"id": "a", "type": "end"}], "edges": "x"})).to_value(),
        json!({"schema": "roundly.workflows.graph/v1", "nodes": [{"id": "a", "type": "end"}], "edges": []})
    );
}

#[test]
fn renders_every_condition_operator() {
    let cases = [
        (
            ConditionOperator::Equals,
            When::field("subject.title").equals("Laptops"),
            json!({"field": "subject.title", "op": "equals", "value": "Laptops"}),
        ),
        (
            ConditionOperator::In,
            When::field("subject.department").is_in(json!(["legal", "finance"])),
            json!({"field": "subject.department", "op": "in", "value": ["legal", "finance"]}),
        ),
        (
            ConditionOperator::Gt,
            When::field("subject.amount").gt(Ref::input("limit")),
            json!({"field": "subject.amount", "op": "gt", "value": {"ref": "input.limit"}}),
        ),
        (
            ConditionOperator::Lt,
            When::field("subject.amount").lt("10"),
            json!({"field": "subject.amount", "op": "lt", "value": "10"}),
        ),
        (
            ConditionOperator::Between,
            When::field("subject.amount").between("10", "20"),
            json!({"field": "subject.amount", "op": "between", "value": ["10", "20"]}),
        ),
        (
            ConditionOperator::IsEmpty,
            When::field("subject.approver").is_empty(),
            json!({"field": "subject.approver", "op": "empty"}),
        ),
        (
            ConditionOperator::Contains,
            When::field("subject.title").contains("lap", true),
            json!({"field": "subject.title", "op": "contains", "value": "lap", "case": "insensitive"}),
        ),
        (
            ConditionOperator::Before,
            When::field("subject.due_on").before(Ref::now()),
            json!({"field": "subject.due_on", "op": "before", "value": {"ref": "now"}}),
        ),
        (
            ConditionOperator::After,
            When::field("subject.due_on").after(Ref::relative(&After::days(-7))),
            json!({"field": "subject.due_on", "op": "after", "value": {"relative": {"amount": -7, "unit": "days"}}}),
        ),
    ];
    for (operator, when, expected) in cases {
        assert_eq!(when.to_value(), expected);
        assert_eq!(expected["op"], json!(operator.as_str()));
    }
    assert_eq!(
        When::clause("subject.title", ConditionOperator::Contains, Some(json!("x")), false).to_value(),
        json!({"field": "subject.title", "op": "contains", "value": "x"})
    );
    assert_eq!(
        When::field("subject.title").contains("lap", false).to_value(),
        json!({"field": "subject.title", "op": "contains", "value": "lap"})
    );
}

#[test]
fn renders_durations_parties_refs_triggers_and_inputs() {
    assert_eq!(
        When::all([
            When::field("subject.urgent").equals(true),
            When::any([When::not(When::field("subject.title").is_empty())]),
        ])
        .to_value(),
        json!({"all": [
            {"field": "subject.urgent", "op": "equals", "value": true},
            {"any": [{"not": {"field": "subject.title", "op": "empty"}}]},
        ]})
    );
    let durations: Vec<Value> = [
        After::minutes(5),
        After::hours(2),
        After::days(1),
        After::weeks(1),
        After::months(1),
        After::business_minutes(30, None),
        After::business_hours(4, Some("office")),
        After::business_days(2, None),
        After::iso("P2D"),
    ]
    .iter()
    .map(After::to_value)
    .collect();
    assert_eq!(
        Value::Array(durations),
        json!([
            {"amount": 5, "unit": "minutes"}, {"amount": 2, "unit": "hours"}, {"amount": 1, "unit": "days"},
            {"amount": 1, "unit": "weeks"}, {"amount": 1, "unit": "months"}, {"amount": 30, "unit": "business_minutes"},
            {"amount": 4, "unit": "business_hours", "calendar": "office"}, {"amount": 2, "unit": "business_days"}, "P2D",
        ])
    );
    assert_eq!(
        Party::list(&[
            Party::user(7),
            Party::user("a-uuid"),
            Party::role("legal"),
            Party::triggered_by(),
        ]),
        json!([
            {"kind": "user", "id": 7}, {"kind": "user", "id": "a-uuid"}, {"kind": "role", "role": "legal"}, {"kind": "triggered_by"},
        ])
    );
    assert_eq!(Party::role("x").to_value(), json!({"kind": "role", "role": "x"}));
    let refs: Vec<Value> = [
        Ref::subject("amount"),
        Ref::owner("plan"),
        Ref::input("reason"),
        Ref::trigger("payload.amount"),
        Ref::step("approve", "request_id"),
        Ref::now(),
    ]
    .into_iter()
    .map(Value::from)
    .collect();
    assert_eq!(
        Value::Array(refs),
        json!([
            {"ref": "subject.amount"}, {"ref": "owner.plan"}, {"ref": "input.reason"},
            {"ref": "trigger.payload.amount"}, {"ref": "steps.approve.output.request_id"}, {"ref": "now"},
        ])
    );
    assert_eq!(
        Value::from(Trigger::manual([
            Input::string("title", Some("Title"), true, &["max:200"]),
            Input::integer("count", None, false, &[]),
            Input::decimal("amount", None, false, &[]),
            Input::boolean("urgent", None, false),
            Input::date("due", None, false, &["after:today"]),
            Input::choice("priority", &["low", "high"], Some("Priority"), false),
        ])),
        json!({"trigger": "manual", "inputs": [
            {"name": "title", "type": "string", "label": "Title", "required": true, "rules": ["max:200"]},
            {"name": "count", "type": "integer"}, {"name": "amount", "type": "decimal"}, {"name": "urgent", "type": "boolean"},
            {"name": "due", "type": "date", "rules": ["after:today"]},
            {"name": "priority", "type": "enum", "label": "Priority", "options": ["low", "high"]},
        ]})
    );
    assert_eq!(
        Value::from(Trigger::form("purchase")),
        json!({"trigger": "manual", "form": "purchase"})
    );
    assert_eq!(
        Value::from(Trigger::event(
            "doc.signed",
            Some(When::field("subject.urgent").equals(true))
        )),
        json!({"trigger": "event", "event": "doc.signed", "condition": {"field": "subject.urgent", "op": "equals", "value": true}})
    );
    assert_eq!(
        Value::from(Trigger::schedule(Some("0 9 * * 1-5"), None, Some("Europe/Bratislava"))),
        json!({"trigger": "schedule", "cron": "0 9 * * 1-5", "timezone": "Europe/Bratislava"})
    );
    assert_eq!(
        Value::from(Trigger::schedule(
            None,
            Some(json!({"every": "weekday", "at": "09:00"})),
            None
        )),
        json!({"trigger": "schedule", "preset": {"every": "weekday", "at": "09:00"}})
    );
    assert_eq!(Value::from(Trigger::webhook(None, None)), json!({"trigger": "webhook"}));
    assert_eq!(
        Value::from(Trigger::webhook(Some("header:X-Request-Id"), None)),
        json!({"trigger": "webhook", "idempotency": {"from": "header:X-Request-Id"}})
    );
    assert_eq!(
        Value::from(Trigger::webhook(None, Some(json!(12)))),
        json!({"trigger": "webhook", "endpoint": 12})
    );
    assert_eq!(
        Value::from(
            Trigger::event("doc.signed", None)
                .for_each(Some(When::field("subject.urgent").equals(true)), Some(10))
                .when(When::field("subject.title").is_empty())
        )["trigger"],
        json!("event")
    );
    assert_eq!(
        Value::from(Stage::named(Some("Board")).from([Party::role("board")]).quorum(3)),
        json!({"name": "Board", "approvers": [{"kind": "role", "role": "board"}], "rule": "quorum", "quorum": 3})
    );
    assert_eq!(
        Stage::named(None).from([Party::role("cfo")]).weighted(5).to_value(),
        json!({"approvers": [{"kind": "role", "role": "cfo"}], "rule": "weighted", "required": 5})
    );
    assert_eq!(
        Stage::named(Some("All"))
            .from([Party::role("a"), Party::role("b")])
            .unanimous()
            .to_value()["rule"],
        json!("unanimous")
    );
    assert_eq!(
        Value::from(Escalate::start_workflow("chase")),
        json!({"type": "start_workflow", "definition": "chase"})
    );
}

#[test]
fn writes_every_built_in_step_type() {
    let at = "2026-12-01T09:00:00Z".parse().expect("instant");
    let graph = GraphBuilder::new()
        .settings(Settings {
            max_steps: Some(50),
            retry: Some((4, vec![10, 20])),
            ..Settings::default()
        })
        .branch("route", [("big", When::field("subject.amount").gt("100"))], "small")
        .set_field("mark", "subject.priority", Ref::input("priority"))
        .transition("approve", "approve", Some("purchase"), Some("ok"))
        .delay("pause", DelayFor::After(After::hours(1)))
        .delay("until", DelayFor::Until(at))
        .delay("iso", DelayFor::Iso("PT2H".into()))
        .delay_until_field("due", "subject.due_on", Some(After::days(-1)))
        .delay_until_field("due2", "subject.due_on", None)
        .wait_for_event("signed", "doc.signed", "any", Some(After::days(3)), None)
        .wait_for_event("plain", "doc.signed", "subject", None, None)
        .wait_for_event(
            "filtered",
            "doc.signed",
            "subject",
            None,
            Some(When::field("trigger.by").equals("Ada")),
        )
        .wait_until(
            "ready",
            When::field("subject.urgent").equals(true),
            Some(After::minutes(15)),
            Some(After::days(1)),
        )
        .wait_until("bare", When::field("subject.urgent").equals(true), None, None)
        .r#loop("again", 3)
        .start_workflow(
            "child",
            "helper",
            Some(json!({"field": "subject.requester"})),
            map(json!({"reason": "x"})),
            true,
        )
        .start_workflow("same", "helper", Some(json!("same")), Map::new(), false)
        .approval(
            "board",
            &[],
            "any",
            &[Stage::named(Some("Board")).from([Party::role("board")]).any()],
            None,
            Some("board"),
            &[],
        )
        .approval(
            "own",
            &[Party::role("cfo")],
            "any",
            &[],
            None,
            None,
            &[Party::triggered_by(), Party::field("subject.requester")],
        )
        .notify("tell", "doc.ready", &[Party::triggered_by()], map(json!({"n": 1})))
        .webhook(
            "send",
            12,
            "doc.ready",
            map(json!({"priority": Value::from(Ref::input("priority"))})),
        )
        .webhook("ping", "erp", "doc.ping", Map::new())
        .end("fail", Some("failed"), Some("No budget"))
        .to_value();

    assert_eq!(
        graph["settings"],
        json!({"limits": {"max_steps": 50}, "retry": {"max_attempts": 4, "backoff": [10, 20]}})
    );
    let configs: Map<String, Value> = graph["nodes"]
        .as_array()
        .expect("nodes")
        .iter()
        .map(|node| (node["id"].as_str().expect("id").to_owned(), node["config"].clone()))
        .collect();
    assert_eq!(
        Value::Object(configs),
        json!({
            "route": {"cases": [{"outcome": "big", "when": {"field": "subject.amount", "op": "gt", "value": "100"}}], "default": "small"},
            "mark": {"field": "subject.priority", "value": {"ref": "input.priority"}},
            "approve": {"transition": "approve", "lifecycle": "purchase", "reason": "ok"},
            "pause": {"for": {"amount": 1, "unit": "hours"}},
            "until": {"until": "2026-12-01T09:00:00+00:00"},
            "iso": {"for": "PT2H"},
            "due": {"until_field": "subject.due_on", "offset": {"amount": -1, "unit": "days"}},
            "due2": {"until_field": "subject.due_on"},
            "signed": {"event": "doc.signed", "match": "any", "timeout": {"amount": 3, "unit": "days"}},
            "plain": {"event": "doc.signed"},
            "filtered": {"event": "doc.signed", "where": {"field": "trigger.by", "op": "equals", "value": "Ada"}},
            "ready": {"condition": {"field": "subject.urgent", "op": "equals", "value": true}, "poll": {"amount": 15, "unit": "minutes"}, "timeout": {"amount": 1, "unit": "days"}},
            "bare": {"condition": {"field": "subject.urgent", "op": "equals", "value": true}},
            "again": {"max": 3},
            "child": {"definition": "helper", "subject": {"field": "subject.requester"}, "input": {"reason": "x"}, "wait": true},
            "same": {"definition": "helper"},
            "board": {"stages": [{"name": "Board", "approvers": [{"kind": "role", "role": "board"}], "rule": "any"}], "preset": "board"},
            "own": {"approvers": [{"kind": "role", "role": "cfo"}], "rule": "any", "exclude": [{"kind": "triggered_by"}, {"kind": "field", "field": "subject.requester"}]},
            "tell": {"notification": "doc.ready", "recipients": [{"kind": "triggered_by"}], "data": {"n": 1}},
            "send": {"endpoint": 12, "event": "doc.ready", "payload": {"priority": {"ref": "input.priority"}}},
            "ping": {"endpoint": "erp", "event": "doc.ping"},
            "fail": {"status": "failed", "reason": "No budget"},
        })
    );
}

#[test]
fn adds_one_edge_per_outcome_and_chains_outcome_less_edges() {
    assert_eq!(
        GraphBuilder::new()
            .connect("a", "b", &["x", "y"])
            .connect("a", "c", &[])
            .to_value()["edges"],
        json!([
            {"from": "a", "to": "b", "outcome": "x"},
            {"from": "a", "to": "b", "outcome": "y"},
            {"from": "a", "to": "c"},
        ])
    );
    assert_eq!(
        GraphBuilder::new().chain(&["a", "b", "c"]).chain(&["d"]).to_value()["edges"],
        json!([{"from": "a", "to": "b"}, {"from": "b", "to": "c"}])
    );
}

#[test]
fn applies_retry_escalate_and_ui_to_the_last_node() {
    let nodes = GraphBuilder::new()
        .node("task", "acme.create_task", map(json!({"title": "x"})))
        .retry(5, Some(vec![30, 60]))
        .ui(10, 20, Some("Task"))
        .approval("ok", &[Party::role("legal")], "any", &[], None, None, &[])
        .retry(2, None)
        .ui(1, 2, None)
        .escalate(&After::days(1), [Escalate::notify("x", &[Party::role("legal")])])
        .escalate(&After::days(2), [Escalate::reassign(&[Party::role("cfo")])])
        .to_value()["nodes"]
        .clone();

    assert_eq!(
        nodes[0],
        json!({"id": "task", "type": "acme.create_task", "config": {"title": "x"}, "retry": {"max_attempts": 5, "backoff": [30, 60]}, "ui": {"x": 10, "y": 20, "label": "Task"}})
    );
    assert_eq!(nodes[1]["retry"], json!({"max_attempts": 2}));
    assert_eq!(nodes[1]["ui"], json!({"x": 1, "y": 2}));
    assert_eq!(
        nodes[1]["escalations"],
        json!([
            {"after": {"amount": 1, "unit": "days"}, "actions": [{"type": "notify", "notification": "x", "recipients": [{"kind": "role", "role": "legal"}]}]},
            {"after": {"amount": 2, "unit": "days"}, "actions": [{"type": "reassign", "to": [{"kind": "role", "role": "cfo"}]}]},
        ])
    );
}

#[test]
#[should_panic(expected = "needs a node")]
fn refuses_retry_before_any_node() {
    let _ = GraphBuilder::new().retry(2, None);
}

#[test]
#[should_panic(expected = "needs a node")]
fn refuses_escalate_before_any_node() {
    let _ = GraphBuilder::new().escalate(&After::days(1), []);
}

#[test]
#[should_panic(expected = "needs a node")]
fn refuses_ui_before_any_node() {
    let _ = GraphBuilder::new().ui(1, 1, None);
}

#[test]
#[should_panic(expected = "needs a node")]
fn refuses_ui_after_removing_the_last_node() {
    let _ = GraphBuilder::new()
        .end("done", None, None)
        .remove("done")
        .ui(1, 1, None);
}

#[test]
fn removes_a_node_with_its_edges() {
    let graph = GraphBuilder::new()
        .trigger("start", Trigger::manual([]))
        .end("a", None, None)
        .end("b", None, None)
        .chain(&["start", "a", "b"])
        .remove("a");
    let value = graph.to_value();
    let ids: Vec<&str> = value["nodes"]
        .as_array()
        .expect("nodes")
        .iter()
        .filter_map(|node| node["id"].as_str())
        .collect();
    assert_eq!(ids, ["start", "b"]);
    assert_eq!(value["edges"], json!([]));
    assert_eq!(
        graph.ui(3, 4, None).to_value()["nodes"][1]["ui"],
        json!({"x": 3, "y": 4})
    );
}

#[test]
fn keeps_duplicate_node_ids_for_the_validator() {
    let graph = GraphBuilder::new()
        .trigger("start", Trigger::manual([]))
        .end("start", None, None)
        .connect("start", "start", &[]);
    let value = graph.to_value();
    assert_eq!(value["nodes"][0]["id"], json!("start"));
    assert_eq!(value["nodes"][1]["id"], json!("start"));
    assert_ne!(
        workflows_for_rust_laravel::graph::structure(&value),
        [] as [workflows_for_rust_laravel::data::ValidationError; 0]
    );
}

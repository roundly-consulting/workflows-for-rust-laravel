//! The condition interpreter, as the PHP twin's `Feature/ConditionsTest` and
//! `Unit/EvaluatorTest`: every operator, groups, malformed clauses, null and empty, decimals,
//! dates in the version timezone, parties, and clause validation with its limits.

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

use std::cmp::Ordering;
use std::collections::BTreeMap;

use laravel::model::update;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value, json};
use workflows_for_rust_laravel::conditions;
use workflows_for_rust_laravel::enums::{FieldType, ValidationCode};
use workflows_for_rust_laravel::subjects::host;
use workflows_for_rust_laravel::values::{Outputs, Resolved, ValueScope};
use workflows_for_rust_laravel::workflows;

use common::{Company, Document, company, document, graph, node, r, user};

fn now() -> Timestamp {
    "2026-11-09T10:00:00Z".parse().expect("instant")
}

fn clause(field: &str, op: &str, value: Value) -> Value {
    json!({"field": field, "op": op, "value": value})
}

fn bare(field: &str, op: &str) -> Value {
    json!({"field": field, "op": op})
}

#[derive(Default)]
struct Holds<'a> {
    subject: Option<&'a Document>,
    input: Value,
    timezone: Option<&'a str>,
    owner: Option<&'a Company>,
    starter: Option<ModelRef>,
}

/// The PHP `holds`: a document scope with a `task` output and typed `urgent`/`note` inputs.
async fn holds(condition: &Value, with: Holds<'_>) -> bool {
    let subjects = workflows().await.subjects();
    let mut scope = ValueScope::empty(now(), with.timezone.unwrap_or("UTC"));
    scope.subject = with.subject.map(|subject| host(subject.clone()));
    scope.subject_type = subjects.find("document").await;
    if let Some(owner) = with.owner {
        scope.owner = Some(r(owner));
        scope.owner_model = Some(host(owner.clone()));
        scope.owner_type = subjects.find("company").await;
    }
    scope.input = with.input.as_object().cloned().unwrap_or_default();
    scope.trigger = json!({"plan": "gold"}).as_object().cloned().unwrap_or_default();
    let mut outputs = BTreeMap::new();
    outputs.insert(
        "task".to_owned(),
        json!({"task_id": 7}).as_object().cloned().unwrap_or_default(),
    );
    scope.outputs = Outputs::new(outputs);
    scope.starter = with.starter;
    scope.input_types = BTreeMap::from([
        ("urgent".to_owned(), FieldType::Boolean),
        ("note".to_owned(), FieldType::String),
    ]);
    let Value::Object(condition) = condition else {
        return false;
    };
    conditions::evaluate(condition, &scope).await.unwrap_or(false)
}

/// The PHP unit `scopeOf`: typed inputs, a trigger, no subject.
fn scope_of(input: Value, types: &[(&str, FieldType)], trigger: Value, timezone: &str) -> ValueScope {
    let mut scope = ValueScope::empty(now(), timezone);
    scope.input = input.as_object().cloned().unwrap_or_default();
    scope.trigger = trigger.as_object().cloned().unwrap_or_default();
    scope.input_types = types.iter().map(|(name, kind)| ((*name).to_owned(), *kind)).collect();
    scope
}

async fn evaluates(condition: &Value, scope: &ValueScope) -> bool {
    let Value::Object(condition) = condition else {
        return false;
    };
    conditions::evaluate(condition, scope).await.unwrap_or(false)
}

fn report(failures: &[String]) {
    assert!(failures.is_empty(), "mismatches:\n{}", failures.join("\n"));
}

#[laravel::test(app = common::create)]
async fn evaluates_every_operator_against_registered_fields(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let requester = user("Rita").await?;
    let acme = company("Acme").await?;
    let mut doc = document(Some(&acme)).await?;
    update!(doc {
        amount: Some(60_000.0),
        priority: Some("high".to_owned()),
        department: Some("legal".to_owned()),
        urgent: Some(true),
        due_on: Some("2026-11-12T08:00:00Z".parse::<Timestamp>().expect("instant")),
        requester_id: Some(requester.id),
        title: Some("Quarterly Report".to_owned())
    })
    .await?;
    let cases = [
        ("gt", clause("subject.amount", "gt", json!("50000")), true),
        ("gt int literal", clause("subject.amount", "gt", json!(50000)), true),
        ("lt", clause("subject.amount", "lt", json!("50000")), false),
        ("equals decimal", clause("subject.amount", "equals", json!(60000)), true),
        (
            "between inclusive",
            clause("subject.amount", "between", json!(["60000", "70000"])),
            true,
        ),
        (
            "between outside",
            clause("subject.amount", "between", json!(["1", "2"])),
            false,
        ),
        (
            "in",
            clause("subject.department", "in", json!(["legal", "finance"])),
            true,
        ),
        ("not in", clause("subject.department", "in", json!(["sales"])), false),
        (
            "equals string",
            clause("subject.priority", "equals", json!("high")),
            true,
        ),
        ("contains", clause("subject.title", "contains", json!("Report")), true),
        (
            "contains is case-sensitive",
            clause("subject.title", "contains", json!("report")),
            false,
        ),
        (
            "contains insensitive",
            json!({"field": "subject.title", "op": "contains", "value": "report", "case": "insensitive"}),
            true,
        ),
        ("boolean", clause("subject.urgent", "equals", json!(true)), true),
        ("input", clause("input.urgent", "equals", json!(true)), true),
        ("input contains", clause("input.note", "contains", json!("ell")), true),
        ("trigger ref", clause("trigger.plan", "equals", json!("gold")), true),
        (
            "ref value",
            clause("subject.priority", "equals", json!({"ref": "trigger.plan"})),
            false,
        ),
        (
            "step output",
            clause("steps.task.output.task_id", "equals", json!(7)),
            true,
        ),
        (
            "date before relative",
            clause("subject.due_on", "before", json!({"relative": "P7D"})),
            true,
        ),
        (
            "date after literal",
            clause("subject.due_on", "after", json!("2026-11-11")),
            true,
        ),
        (
            "date equals",
            clause("subject.due_on", "equals", json!("2026-11-12")),
            true,
        ),
        (
            "party equals triggered_by",
            clause("subject.requester", "equals", json!({"kind": "triggered_by"})),
            true,
        ),
        ("party empty", bare("subject.approver", "empty"), true),
        (
            "all",
            json!({"all": [clause("subject.amount", "gt", json!("50000")), clause("subject.department", "equals", json!("legal"))]}),
            true,
        ),
        (
            "any",
            json!({"any": [clause("subject.amount", "lt", json!("1")), clause("subject.department", "equals", json!("legal"))]}),
            true,
        ),
        (
            "not",
            json!({"not": clause("subject.department", "equals", json!("legal"))}),
            false,
        ),
        (
            "nested",
            json!({"all": [{"any": [clause("input.urgent", "equals", json!(false)), {"not": clause("subject.priority", "equals", json!("low"))}]}]}),
            true,
        ),
        ("unknown op", clause("subject.amount", "matches", json!(".*")), false),
    ];
    let mut failures = Vec::new();
    for (label, condition, expected) in cases {
        let held = holds(
            &condition,
            Holds {
                subject: Some(&doc),
                input: json!({"urgent": true, "note": "hello"}),
                starter: Some(r(&requester)),
                ..Holds::default()
            },
        )
        .await;
        if held != expected {
            failures.push(format!("{label}: {held} != {expected}"));
        }
    }
    report(&failures);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn compares_null_as_false_except_for_empty(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let doc = document(None).await?;
    let cases = [
        ("equals", json!("1"), false),
        ("gt", json!("1"), false),
        ("lt", json!("1"), false),
        ("in", json!(["1"]), false),
        ("between", json!(["0", "9"]), false),
        ("contains", json!("1"), false),
    ];
    let mut failures = Vec::new();
    for (op, value, expected) in cases {
        let held = holds(
            &clause("subject.amount", op, value),
            Holds {
                subject: Some(&doc),
                ..Holds::default()
            },
        )
        .await;
        if held != expected {
            failures.push(format!("{op}: {held}"));
        }
    }
    report(&failures);
    assert!(
        holds(
            &bare("subject.amount", "empty"),
            Holds {
                subject: Some(&doc),
                ..Holds::default()
            }
        )
        .await
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn treats_empty_strings_and_lists_as_empty(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let mut doc = document(None).await?;
    update!(doc {
        priority: Some(String::new())
    })
    .await?;
    assert!(
        holds(
            &bare("subject.priority", "empty"),
            Holds {
                subject: Some(&doc),
                ..Holds::default()
            }
        )
        .await
    );
    assert!(
        holds(
            &bare("input.note", "empty"),
            Holds {
                input: json!({"note": []}),
                ..Holds::default()
            }
        )
        .await
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn compares_decimals_exactly_and_refuses_exponents(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let mut doc = document(None).await?;
    update!(doc { amount: Some(50_000.0) }).await?;
    let with = || Holds {
        subject: Some(&doc),
        ..Holds::default()
    };
    assert!(holds(&clause("subject.amount", "equals", json!("50000")), with()).await);
    assert!(!holds(&clause("subject.amount", "equals", json!("1e5")), with()).await);
    assert!(holds(&clause("subject.amount", "gt", json!("49999.999")), with()).await);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn compares_dates_in_the_version_timezone(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let mut doc = document(None).await?;
    update!(doc {
        due_on: Some("2026-11-11T23:30:00Z".parse::<Timestamp>().expect("instant"))
    })
    .await?;
    let zone = |timezone| Holds {
        subject: Some(&doc),
        timezone: Some(timezone),
        ..Holds::default()
    };
    assert!(holds(&clause("subject.due_on", "equals", json!("2026-11-11")), zone("UTC")).await);
    assert!(
        holds(
            &clause("subject.due_on", "equals", json!("2026-11-12")),
            zone("Europe/Bratislava")
        )
        .await
    );
    assert!(
        !holds(
            &clause("subject.due_on", "before", json!("2026-11-12")),
            zone("Europe/Bratislava")
        )
        .await
    );
    assert!(
        holds(
            &clause("subject.due_on", "after", json!("2026-11-11")),
            zone("Europe/Bratislava")
        )
        .await
    );
    Ok(())
}

fn check(field: &str) -> Value {
    graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node(
                "check",
                "condition",
                json!({"when": clause(field, "equals", json!("gold"))}),
            ),
            node("done", "end", json!([])),
        ],
        &[
            ("start", "check", None),
            ("check", "done", Some("true")),
            ("check", "done", Some("false")),
        ],
        Value::Null,
    )
}

#[laravel::test(app = common::create)]
async fn never_reads_an_unregistered_attribute_and_validates_owner_fields(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let mut doc = document(None).await?;
    update!(doc {
        secret: Some("top".to_owned())
    })
    .await?;
    assert!(
        !holds(
            &clause("subject.secret", "equals", json!("top")),
            Holds {
                subject: Some(&doc),
                ..Holds::default()
            }
        )
        .await
    );
    let versions = workflows().await.versions();
    let secret = graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node(
                "check",
                "condition",
                json!({"when": clause("subject.secret", "equals", json!("top"))}),
            ),
            node("done", "end", json!([])),
        ],
        &[
            ("start", "check", None),
            ("check", "done", Some("true")),
            ("check", "done", Some("false")),
        ],
        Value::Null,
    );
    assert!(
        versions
            .validate(secret, Some("document".to_owned()), None)
            .await?
            .has(ValidationCode::UnknownField, Some("check"))
    );

    let mut acme = company("Acme").await?;
    update!(acme {
        plan: Some("gold".to_owned())
    })
    .await?;
    assert!(
        versions
            .validate(check("owner.plan"), Some("document".to_owned()), Some(r(&acme)))
            .await?
            .valid()
    );
    assert!(
        versions
            .validate(check("owner.nope"), Some("document".to_owned()), Some(r(&acme)))
            .await?
            .has(ValidationCode::UnknownField, None)
    );
    assert!(
        versions
            .validate(check("owner.plan"), Some("document".to_owned()), None)
            .await?
            .has(ValidationCode::UnknownField, None)
    );
    let mine = document(Some(&acme)).await?;
    assert!(
        holds(
            &clause("owner.plan", "equals", json!("gold")),
            Holds {
                subject: Some(&mine),
                owner: Some(&acme),
                ..Holds::default()
            }
        )
        .await
    );
    Ok(())
}

async fn condition_errors(when: Value, inputs: Value) -> Vec<String> {
    let report = workflows()
        .await
        .versions()
        .validate(
            graph(
                vec![
                    node("start", "trigger", json!({"trigger": "manual", "inputs": inputs})),
                    node("task", "acme.create_task", json!({"title": "x"})),
                    node("check", "condition", json!({"when": when})),
                    node("done", "end", json!([])),
                ],
                &[
                    ("start", "task", None),
                    ("task", "check", None),
                    ("check", "done", Some("true")),
                    ("check", "done", Some("false")),
                ],
                Value::Null,
            ),
            Some("document".to_owned()),
            None,
        )
        .await
        .expect("validates");
    report
        .errors
        .iter()
        .map(|error| error.code.as_str().to_owned())
        .collect()
}

#[laravel::test(app = common::create)]
async fn validates_condition_clauses(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let cases: Vec<(&str, Value, &[&str])> = vec![
        ("valid", clause("subject.amount", "gt", json!("1")), &[]),
        (
            "operator not allowed",
            clause("subject.amount", "contains", json!("1")),
            &["operator_not_allowed"],
        ),
        (
            "bool op",
            clause("subject.urgent", "gt", json!(true)),
            &["operator_not_allowed"],
        ),
        (
            "wrong literal",
            clause("subject.amount", "gt", json!("many")),
            &["invalid_value"],
        ),
        (
            "bool literal",
            clause("subject.urgent", "equals", json!("yes")),
            &["invalid_value"],
        ),
        (
            "enum option",
            clause("subject.department", "equals", json!("it")),
            &["invalid_value"],
        ),
        (
            "date literal",
            clause("subject.due_on", "before", json!("someday")),
            &["invalid_value"],
        ),
        (
            "relative on decimal",
            clause("subject.amount", "gt", json!({"relative": "P1D"})),
            &["invalid_value"],
        ),
        ("missing value", bare("subject.amount", "gt"), &["invalid_value"]),
        (
            "between needs two",
            clause("subject.amount", "between", json!(["1"])),
            &["invalid_value"],
        ),
        (
            "in needs a list",
            clause("subject.priority", "in", json!("high")),
            &["invalid_value"],
        ),
        (
            "unknown input",
            clause("input.missing", "equals", json!(true)),
            &["unknown_input"],
        ),
        ("declared input", clause("input.urgent", "equals", json!(true)), &[]),
        (
            "ancestor output",
            clause("steps.task.output.task_id", "equals", json!(1)),
            &[],
        ),
        (
            "non-ancestor output",
            clause("steps.done.output.x", "equals", json!(1)),
            &["invalid_reference"],
        ),
        (
            "unknown root",
            clause("model.secret", "equals", json!(1)),
            &["unknown_field"],
        ),
        (
            "bad ref",
            clause("subject.priority", "equals", json!({"ref": "subject.nope"})),
            &["unknown_field"],
        ),
        ("bad shape", json!({"field": "subject.amount"}), &["invalid_config"]),
        ("empty group", json!({"all": []}), &["invalid_config"]),
        (
            "mixed group",
            json!({"all": [clause("subject.amount", "gt", json!("1"))], "any": []}),
            &["invalid_config"],
        ),
        (
            "not with extra",
            json!({"not": clause("subject.amount", "gt", json!("1")), "x": 1}),
            &["invalid_config"],
        ),
        (
            "party value",
            clause("subject.requester", "equals", json!({"kind": "triggered_by"})),
            &[],
        ),
    ];
    let mut failures = Vec::new();
    for (label, when, expected) in cases {
        let codes = condition_errors(when, json!([{"name": "urgent", "type": "boolean"}])).await;
        if codes != expected {
            failures.push(format!("{label}: {codes:?} != {expected:?}"));
        }
    }
    report(&failures);
    Ok(())
}

fn tight() -> Application {
    common::create_with(&[
        ("WORKFLOWS_CONDITIONS_MAX_DEPTH", "2"),
        ("WORKFLOWS_CONDITIONS_MAX_CLAUSES", "2"),
    ])
}

#[laravel::test(app = tight)]
async fn enforces_the_condition_depth_and_clause_limits(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let gt = || clause("subject.amount", "gt", json!("1"));
    assert!(
        condition_errors(json!({"all": [{"any": [gt()]}]}), json!([]))
            .await
            .contains(&"condition_too_complex".to_owned())
    );
    assert!(
        condition_errors(json!({"all": [gt(), gt(), gt()]}), json!([]))
            .await
            .contains(&"condition_too_complex".to_owned())
    );
    assert_eq!(
        condition_errors(json!({"all": [gt()]}), json!([])).await,
        [] as [std::string::String; 0]
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn handles_the_edge_shapes_of_each_operator(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let requester = user("Rita").await?;
    let mut doc = document(None).await?;
    update!(doc {
        requester_id: Some(requester.id),
        due_on: Some("2026-11-12T08:00:00Z".parse::<Timestamp>().expect("instant"))
    })
    .await?;
    let cases = [
        (
            "list contains",
            clause("input.tags", "contains", json!("b")),
            json!({"tags": ["a", "b"]}),
            true,
        ),
        (
            "list lacks",
            clause("input.tags", "contains", json!("z")),
            json!({"tags": ["a", "b"]}),
            false,
        ),
        (
            "contains empty needle",
            clause("input.note", "contains", json!("")),
            json!({}),
            false,
        ),
        (
            "between malformed",
            clause("input.count", "between", json!(["1"])),
            json!({"count": 5}),
            false,
        ),
        (
            "in malformed",
            clause("input.count", "in", json!("x")),
            json!({"count": 5}),
            false,
        ),
        (
            "party not a model",
            clause("input.note", "equals", json!({"kind": "triggered_by"})),
            json!({}),
            false,
        ),
        (
            "date bad literal",
            clause("subject.due_on", "after", json!("someday")),
            json!({}),
            false,
        ),
        (
            "date iso literal",
            clause("subject.due_on", "before", json!("2026-11-13T09:00:00+00:00")),
            json!({}),
            true,
        ),
        (
            "bool vs string",
            clause("input.flag", "equals", json!("yes")),
            json!({"flag": true}),
            false,
        ),
        (
            "scalar vs list",
            clause("input.note", "equals", json!(["a"])),
            json!({}),
            false,
        ),
        (
            "string ordering",
            clause("input.code", "gt", json!("a")),
            json!({"code": "b"}),
            true,
        ),
        ("all with junk", json!({"all": "nope"}), json!({}), true),
        ("any with junk", json!({"any": ["nope"]}), json!({}), false),
        ("not of junk", json!({"not": "nope"}), json!({}), false),
    ];
    let mut failures = Vec::new();
    for (label, condition, extra, expected) in cases {
        let mut input = json!({"urgent": true, "note": "hello"});
        if let (Some(input), Value::Object(extra)) = (input.as_object_mut(), extra) {
            input.extend(extra);
        }
        let held = holds(
            &condition,
            Holds {
                subject: Some(&doc),
                input,
                starter: Some(r(&requester)),
                ..Holds::default()
            },
        )
        .await;
        if held != expected {
            failures.push(format!("{label}: {held} != {expected}"));
        }
    }
    report(&failures);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn compares_a_party_with_a_stored_key(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let requester = user("Rita").await?;
    let mut doc = document(None).await?;
    update!(doc {
        requester_id: Some(requester.id)
    })
    .await?;
    let with = || Holds {
        subject: Some(&doc),
        ..Holds::default()
    };
    assert!(
        holds(
            &clause("subject.requester", "equals", json!(requester.id.to_string())),
            with()
        )
        .await
    );
    assert!(
        !holds(
            &clause("subject.requester", "equals", json!(requester.id + 1000)),
            with()
        )
        .await
    );
    Ok(())
}

// The PHP `Unit/EvaluatorTest`.

#[laravel::test(app = common::create)]
async fn needs_every_child_of_all_and_one_child_of_any(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let scope = scope_of(json!({"n": 5}), &[("n", FieldType::Integer)], Value::Null, "UTC");
    let on = |op: &str, value: i64| clause("input.n", op, json!(value));
    let cases = [
        ("all, one false", json!({"all": [on("gt", 1), on("gt", 9)]}), false),
        ("all, every true", json!({"all": [on("gt", 1), on("lt", 9)]}), true),
        ("any, one true", json!({"any": [on("gt", 1)]}), true),
        ("any, first false", json!({"any": [on("gt", 9), on("gt", 1)]}), true),
        ("any, none true", json!({"any": [on("gt", 9)]}), false),
        (
            "any next to a clause",
            json!({"any": [on("gt", 9)], "field": "input.n", "op": "equals", "value": 5}),
            false,
        ),
    ];
    let mut failures = Vec::new();
    for (label, condition, expected) in cases {
        if evaluates(&condition, &scope).await != expected {
            failures.push(label.to_owned());
        }
    }
    report(&failures);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn is_false_for_a_clause_it_cannot_read(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let scope = scope_of(
        json!({"s": "abc", "amount": null}),
        &[("amount", FieldType::Decimal)],
        Value::Null,
        "UTC",
    );
    for condition in [
        json!({"field": 5, "op": "equals", "value": 5}),
        clause("input.s", "resembles", json!("abc")),
        clause("input.amount", "equals", json!(0)),
    ] {
        assert!(!evaluates(&condition, &scope).await, "{condition}");
    }
    Ok(())
}

#[laravel::test(app = common::create)]
async fn compares_numbers_by_the_declared_field_type(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let scope = scope_of(json!({"n": 5}), &[("n", FieldType::Integer)], Value::Null, "UTC");
    let cases = [
        ("lt holds", clause("input.n", "lt", json!(9)), true),
        ("lt fails", clause("input.n", "lt", json!(5)), false),
        (
            "in, only a greater candidate",
            clause("input.n", "in", json!([3])),
            false,
        ),
        ("in, a match", clause("input.n", "in", json!([3, 5])), true),
        ("between, inside", clause("input.n", "between", json!([1, 9])), true),
        (
            "between, the upper bound",
            clause("input.n", "between", json!([1, 5])),
            true,
        ),
        (
            "between, the lower bound",
            clause("input.n", "between", json!([5, 9])),
            true,
        ),
        ("between, below", clause("input.n", "between", json!([6, 9])), false),
        ("between, above", clause("input.n", "between", json!([1, 4])), false),
        (
            "between, an unreadable lower bound",
            clause("input.n", "between", json!(["abc", 9])),
            false,
        ),
        (
            "between, an unreadable upper bound",
            clause("input.n", "between", json!([1, "abc"])),
            false,
        ),
        (
            "gt a missing ref",
            clause("input.n", "gt", json!({"ref": "input.missing"})),
            false,
        ),
    ];
    let mut failures = Vec::new();
    for (label, condition, expected) in cases {
        if evaluates(&condition, &scope).await != expected {
            failures.push(label.to_owned());
        }
    }
    report(&failures);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn compares_scalars_and_refuses_what_it_cannot_compare(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let scope = scope_of(Value::Null, &[], Value::Null, "UTC");
    let j = |value: Value| Resolved::Json(value);
    let none = [
        ("no right side", j(json!(5)), Resolved::Null, Some(FieldType::Integer)),
        (
            "a party that is not a model",
            j(json!(5)),
            j(json!(5)),
            Some(FieldType::Party),
        ),
        ("a boolean and a string", j(json!(true)), j(json!("1")), None),
        ("two different booleans", j(json!(true)), j(json!(false)), None),
        ("an array", j(json!([1])), j(json!("a")), None),
    ];
    let mut failures = Vec::new();
    for (label, left, right, kind) in none {
        if conditions::compare(&left, &right, kind, &scope).is_some() {
            failures.push(format!("{label}: comparable"));
        }
    }
    let ordered = [
        ("decimals as numbers", json!("10"), json!("9"), Ordering::Greater),
        ("decimals, smaller", json!("9"), json!("10"), Ordering::Less),
        (
            "a word and a number as text",
            json!("abc"),
            json!("5"),
            Ordering::Greater,
        ),
        ("a number and a word as text", json!(5), json!("abc"), Ordering::Less),
        (
            "a word and an integer as text",
            json!("abc"),
            json!(5),
            Ordering::Greater,
        ),
        ("equal booleans", json!(true), json!(true), Ordering::Equal),
    ];
    for (label, left, right, expected) in ordered {
        let got = conditions::compare(&j(left), &j(right), None, &scope);
        if got != Some(expected) {
            failures.push(format!("{label}: {got:?}"));
        }
    }
    report(&failures);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn matches_contains_on_lists_and_strings(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let cases = [
        ("a list holding the integer", json!([1, 2]), json!(2), false, true),
        (
            "a list holding the string of it",
            json!([1, 2]),
            json!("2"),
            false,
            true,
        ),
        ("a list without it", json!([1, 2]), json!(3), false, false),
        ("a null item never matches", json!([null]), json!(""), false, false),
        (
            "a string holding an integer",
            json!("Room 101"),
            json!(101),
            false,
            true,
        ),
        (
            "insensitive, holding an integer",
            json!("Room 101"),
            json!(1),
            true,
            true,
        ),
        ("insensitive, a miss", json!("Room 101"), json!("hall"), true, false),
        ("an empty needle", json!("Room"), json!(""), false, false),
        ("a false needle", json!("Room"), json!(false), false, false),
        ("a number is not a string", json!(123), json!("2"), false, false),
    ];
    let mut failures = Vec::new();
    for (label, left, right, insensitive, expected) in cases {
        let mut condition = clause("trigger.value", "contains", right);
        if insensitive {
            condition["case"] = json!("insensitive");
        }
        let scope = scope_of(Value::Null, &[], json!({"value": left}), "UTC");
        if evaluates(&condition, &scope).await != expected {
            failures.push(label.to_owned());
        }
    }
    report(&failures);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn compares_parties_by_model_or_key(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let ada = user("Ada").await?;
    let eve = user("Eve").await?;
    let mut scope = scope_of(Value::Null, &[], Value::Null, "UTC");
    scope.starter = Some(r(&ada));
    let party = Some(FieldType::Party);
    let model = |reference: ModelRef| Resolved::Model(reference);
    assert_eq!(
        conditions::compare(&model(r(&ada)), &Resolved::Json(json!(ada.id)), party, &scope),
        Some(Ordering::Equal)
    );
    assert_eq!(
        conditions::compare(
            &model(r(&ada)),
            &Resolved::Json(json!(ada.id.to_string())),
            party,
            &scope
        ),
        Some(Ordering::Equal)
    );
    assert_eq!(
        conditions::compare(&model(r(&ada)), &Resolved::Json(json!(eve.id)), party, &scope),
        None
    );
    let triggered = Resolved::Json(json!({"kind": "triggered_by"}));
    assert_eq!(
        conditions::compare(&model(r(&ada)), &triggered, party, &scope),
        Some(Ordering::Equal)
    );
    assert_eq!(conditions::compare(&model(r(&eve)), &triggered, party, &scope), None);
    let role = Resolved::Json(json!({"kind": "role", "role": "legal"}));
    assert_eq!(conditions::compare(&model(r(&ada)), &role, party, &scope), None);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn compares_dates_as_calendar_days_and_datetimes_as_instants(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let cases = [
        (
            "datetime, same day, earlier time",
            "equals",
            json!("2026-11-09 18:00"),
            json!("2026-11-09 10:00"),
            FieldType::Datetime,
            "UTC",
            false,
        ),
        (
            "datetime before",
            "before",
            json!("2026-11-09 18:00"),
            json!("2026-11-09 10:00"),
            FieldType::Datetime,
            "UTC",
            true,
        ),
        (
            "datetime not after",
            "after",
            json!("2026-11-09 18:00"),
            json!("2026-11-09 10:00"),
            FieldType::Datetime,
            "UTC",
            false,
        ),
        (
            "datetime after",
            "after",
            json!("2026-11-09 08:00"),
            json!("2026-11-09 10:00"),
            FieldType::Datetime,
            "UTC",
            true,
        ),
        (
            "a raw date equals its day",
            "equals",
            json!("2026-11-09"),
            json!("2026-11-09"),
            FieldType::Date,
            "UTC",
            true,
        ),
        (
            "a date before",
            "before",
            json!("2026-11-10"),
            json!("2026-11-09"),
            FieldType::Date,
            "UTC",
            true,
        ),
        (
            "a date against a number",
            "equals",
            json!(5),
            json!("2026-11-09"),
            FieldType::Date,
            "UTC",
            false,
        ),
    ];
    let mut failures = Vec::new();
    for (label, op, right, value, kind, timezone, expected) in cases {
        let scope = scope_of(json!({"at": value}), &[("at", kind)], Value::Null, timezone);
        if evaluates(&clause("input.at", op, right), &scope).await != expected {
            failures.push(label.to_owned());
        }
    }
    report(&failures);
    let scope = scope_of(Value::Null, &[], json!({"value": "abc"}), "UTC");
    assert!(evaluates(&clause("trigger.value", "equals", json!("abc")), &scope).await);
    let _ = Map::<String, Value>::new();
    Ok(())
}

/// A26: paths, `contains` and zones read as PHP's `Arr::get`, `is_array` and
/// `listIdentifiers` do.
#[laravel::test(app = common::create)]
async fn reads_paths_maps_and_zones_as_php(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let trigger = json!({"a": {"b.c": 1}, "list": [10, 20], "tags": {"x": "vip"}, "a.b": 2});
    let scope = scope_of(json!({}), &[], trigger, "UTC");
    let present = |field: &str| json!({"not": {"field": field, "op": "empty"}});
    // A dotted key matches whole at the top only; a list index is a plain decimal.
    assert!(evaluates(&present("trigger.a.b"), &scope).await);
    assert!(!evaluates(&present("trigger.a.b.c"), &scope).await);
    assert!(evaluates(&present("trigger.list.1"), &scope).await);
    assert!(!evaluates(&present("trigger.list.01"), &scope).await);
    assert!(!evaluates(&present("trigger.list.+1"), &scope).await);
    // A map's values count for `contains`.
    assert!(
        evaluates(
            &json!({"field": "trigger.tags", "op": "contains", "value": "vip"}),
            &scope
        )
        .await
    );
    // Only canonical IANA names.
    for zone in ["europe/london", "US/Eastern", "Etc/UTC"] {
        assert!(!workflows_for_rust_laravel::time::is_zone(zone), "{zone}");
    }
    assert!(workflows_for_rust_laravel::time::is_zone("Europe/London"));
    Ok(())
}

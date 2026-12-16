//! Templates and version diffs, as the PHP twin's `Feature/TemplatesTest` and `Feature/DiffTest`.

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
#![allow(clippy::too_many_lines)]

mod common;

use std::collections::BTreeMap;

use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Value, json};
use workflows_for_rust_laravel::data::ReviewFlag;
use workflows_for_rust_laravel::enums::ValidationCode;
use workflows_for_rust_laravel::models::WorkflowVersion;
use workflows_for_rust_laravel::{WorkflowsError, workflows};

use common::{company, graph, node, node_with, published, r, review_graph, simple};

fn freeze(app: &Application) {
    app.travel_to("2026-11-04T10:00:00Z".parse::<Timestamp>().expect("instant"));
}

fn by_id(graph: &Value) -> BTreeMap<String, Value> {
    graph["nodes"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|node| (node["id"].as_str().unwrap_or_default().to_owned(), node))
        .collect()
}

#[laravel::test(app = common::create)]
async fn remaps_every_node_id_and_rewrites_references_through_the_map(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let acme = company("Acme").await?;
    published("helper", simple(), Some(r(&acme)), Some("document")).await?;
    published("review", review_graph(7), Some(r(&acme)), Some("document")).await?;
    let workflows = workflows().await;
    let template = workflows.definition("review", Some(r(&acme))).export(None).await?;
    let result = workflows
        .versions()
        .import(template.clone(), Some(r(&acme)), None)
        .await?;
    let map = &result.id_map;
    let mut keys: Vec<_> = map.keys().cloned().collect();
    keys.sort();
    let mut expected = vec!["start", "task", "review", "check", "child", "later", "done"];
    expected.sort_unstable();
    assert_eq!(keys, expected);
    for id in map.values() {
        assert!(
            id.len() == 12 && id.starts_with("n_") && id[2..].chars().all(|c| matches!(c, 'a'..='z' | '2'..='7')),
            "{id}"
        );
    }
    let nodes = by_id(&result.version.graph);
    assert_eq!(
        nodes[&map["check"]]["config"]["when"]["field"],
        json!(format!("steps.{}.output.task_id", map["task"]))
    );
    assert_eq!(nodes[&map["review"]]["config"]["after"], json!(map["task"]));
    let edges: Vec<String> = result.version.graph["edges"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|edge| {
            format!(
                "{}>{}",
                edge["from"].as_str().unwrap_or_default(),
                edge["to"].as_str().unwrap_or_default()
            )
        })
        .collect();
    assert!(edges.contains(&format!("{}>{}", map["start"], map["task"])));
    assert!(edges.contains(&format!("{}>{}", map["review"], map["check"])));
    assert_eq!(result.definition.key, "review-2");
    assert_ne!(result.version.checksum, template.checksum);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn clears_and_flags_owner_specific_values_and_blocks_publish_until_resolved(
    app: Application,
) -> laravel::Result<()> {
    freeze(&app);
    let acme = company("Acme").await?;
    let globex = company("Globex").await?;
    published("helper", simple(), Some(r(&acme)), Some("document")).await?;
    published("review", review_graph(7), Some(r(&acme)), Some("document")).await?;
    let workflows = workflows().await;
    let template = workflows.definition("review", Some(r(&acme))).export(None).await?;
    let rendered = workflows_for_rust_laravel::resources::template(&template);
    assert_eq!(
        rendered["review"],
        json!([{"node": "review", "path": "/config/reviewer", "reason": "owner_specific"}])
    );
    assert!(rendered.get("owner").is_none());
    let result = workflows.versions().import(template, Some(r(&globex)), None).await?;
    let flags: Vec<String> = result
        .flags
        .iter()
        .map(|flag| format!("{} {}", flag.path, flag.reason))
        .collect();
    assert!(
        flags.contains(&"/config/reviewer owner_specific".to_owned()),
        "{flags:?}"
    );
    assert!(flags.contains(&"/config/definition definition".to_owned()), "{flags:?}");
    let review = result.id_map["review"].clone();
    let child = result.id_map["child"].clone();
    let nodes = by_id(&result.version.graph);
    assert_eq!(nodes[&review]["config"]["reviewer"], Value::Null);
    assert_eq!(nodes[&child]["config"]["definition"], Value::Null);
    assert_eq!(result.definition.key, "review");
    let handle = workflows.definition("review", Some(r(&globex)));
    let error = handle.publish(None).await.expect_err("unresolved");
    assert!(
        error
            .validation_report()
            .is_some_and(|report| report.has(ValidationCode::UnresolvedImportReference, Some(&review)))
    );
    // Editing the flagged value clears its flag; the other is dismissed.
    let mut graph = result.version.graph.clone();
    for node in graph["nodes"].as_array_mut().into_iter().flatten() {
        if node["id"] == json!(review) {
            node["config"]["reviewer"] = json!(9);
        }
    }
    published("helper", simple(), Some(r(&globex)), Some("document")).await?;
    handle.edit(graph, None).await?;
    handle.resolve_flag(child, "/config/definition").await?;
    assert_eq!(handle.draft().await?.and_then(|draft| draft.review_flags), None);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn flags_owner_calendars_and_user_parties(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let template = json!({
        "schema": "roundly.workflows.template/v1",
        "definition": {"key": "flow", "name": "Flow", "subject_type": "document", "description": null},
        "graph": graph(
            vec![
                node("start", "trigger", json!({"trigger": "manual"})),
                node_with(
                    "wait",
                    "wait",
                    json!({"event": "doc.signed"}),
                    json!({"escalations": [{"after": "P1D", "actions": [{"type": "reassign", "to": [{"kind": "user", "id": 5}]}]}]}),
                ),
                node("done", "end", json!([])),
            ],
            &[("start", "wait", None), ("wait", "done", Some("received"))],
            Value::Null,
        ),
    });
    let acme = company("Acme").await?;
    let result = workflows()
        .await
        .versions()
        .import_value(&template, Some(r(&acme)), Some("imported".into()))
        .await?;
    let paths: Vec<_> = result.flags.iter().map(|flag| flag.path.clone()).collect();
    assert_eq!(paths, ["/escalations/0/actions/0/to/0/id"]);
    assert_eq!(result.definition.key, "imported");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn refuses_an_invalid_template(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let acme = company("Acme").await?;
    for payload in [
        json!({"schema": "nope"}),
        json!({"schema": "roundly.workflows.template/v1", "definition": {"key": "x", "name": "X", "subject_type": "nope"}, "graph": graph(vec![], &[], Value::Null)}),
        json!({"schema": "roundly.workflows.template/v1", "definition": {"key": "x", "name": "X"}, "graph": {"schema": "nope"}}),
    ] {
        let error = workflows()
            .await
            .versions()
            .import_value(&payload, Some(r(&acme)), None)
            .await
            .expect_err("invalid");
        assert!(matches!(error, WorkflowsError::InvalidTemplate { .. }), "{error:?}");
    }
    Ok(())
}

#[laravel::test(app = common::create)]
async fn exports_a_chosen_version_and_refuses_one_that_does_not_exist(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("flow", simple(), None, Some("document")).await?;
    let handle = workflows().await.definition("flow", None);
    assert_eq!(handle.export(Some(1)).await?.key, "flow");
    assert!(matches!(
        handle.export(Some(5)).await,
        Err(WorkflowsError::NoVersion { .. })
    ));
    assert_eq!(
        workflows().await.schema().template()["properties"]["schema"]["const"],
        json!("roundly.workflows.template/v1")
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn carries_review_flags_as_review_flag_values(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let acme = company("Acme").await?;
    published("helper", simple(), Some(r(&acme)), Some("document")).await?;
    published("review", review_graph(7), Some(r(&acme)), Some("document")).await?;
    let workflows = workflows().await;
    let template = workflows.definition("review", Some(r(&acme))).export(None).await?;
    assert_eq!(template.review.len(), 1);
    assert!(template.review[0].is("review", "/config/reviewer"));
    let globex = company("Globex").await?;
    let imported = workflows.versions().import(template, Some(r(&globex)), None).await?;
    assert_ne!(
        imported.version.flags(),
        [] as [workflows_for_rust_laravel::data::ReviewFlag; 0]
    );
    assert!(ReviewFlag::from_value(&json!({"node": 1})).is_none());
    assert_eq!(
        ReviewFlag::from_value(&json!({"node": "a", "path": "/x"})).map(|flag| flag.reason),
        Some("owner_specific".to_owned())
    );
    Ok(())
}

async fn current(key: &str) -> laravel::Result<WorkflowVersion> {
    let definition = workflows().await.definition(key, None).model().await?;
    Ok(WorkflowVersion::query()
        .filter(
            WorkflowVersion::id.eq(definition
                .current_version_id
                .unwrap_or_else(workflows_for_rust_laravel::unsaved_id)),
        )
        .first()
        .await?
        .expect("version"))
}

#[laravel::test(app = common::create)]
async fn diffs_two_versions_structurally(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let v1 = graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node_with(
                "task",
                "acme.create_task",
                json!({"title": "one"}),
                json!({"ui": {"x": 1}}),
            ),
            node("old", "acme.create_task", json!({"title": "old"})),
            node("done", "end", json!([])),
        ],
        &[("start", "task", None), ("task", "old", None), ("old", "done", None)],
        Value::Null,
    );
    let v2 = graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node_with(
                "task",
                "acme.create_task",
                json!({"title": "two"}),
                json!({"ui": {"x": 2}, "retry": {"max_attempts": 2}}),
            ),
            node(
                "check",
                "condition",
                json!({"when": {"field": "subject.amount", "op": "gt", "value": "1"}}),
            ),
            node("done", "end", json!([])),
        ],
        &[
            ("start", "task", None),
            ("task", "check", None),
            ("check", "done", Some("true")),
            ("check", "done", Some("false")),
        ],
        json!({"timezone": "Europe/Bratislava"}),
    );
    published("flow", v1, None, Some("document")).await?;
    let from = current("flow").await?;
    let handle = workflows().await.definition("flow", None);
    handle.edit(v2, None).await?;
    let to = handle.publish(None).await?;
    let diff = workflows().await.versions().diff(from, to).await?;
    assert!(!diff.identical);
    assert_eq!(diff.nodes_added, ["check"]);
    assert_eq!(diff.nodes_removed, ["old"]);
    assert_eq!(diff.nodes_changed[0].node, "task");
    assert_eq!(diff.nodes_changed[0].config_changes, ["/title"]);
    assert!(diff.nodes_changed[0].retry_changed);
    assert_eq!(diff.nodes_moved, ["task"]);
    assert!(
        diff.edges_added
            .iter()
            .any(|edge| edge.to_value() == json!({"from": "task", "to": "check", "outcome": null}))
    );
    assert_eq!(diff.settings_changes, ["/timezone"]);
    assert_eq!(diff.to_value()["nodes"]["added"], json!(["check"]));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn reports_relabelled_edges_and_identical_versions(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let base = |outcome: &str| {
        let other = if outcome == "true" { "false" } else { "true" };
        graph(
            vec![
                node("start", "trigger", json!({"trigger": "manual"})),
                node(
                    "check",
                    "condition",
                    json!({"when": {"field": "subject.amount", "op": "gt", "value": "1"}}),
                ),
                node("a", "end", json!([])),
                node("b", "end", json!([])),
            ],
            &[
                ("start", "check", None),
                ("check", "a", Some(outcome)),
                ("check", "b", Some(other)),
            ],
            Value::Null,
        )
    };
    published("flow", base("true"), None, Some("document")).await?;
    let v1 = current("flow").await?;
    let handle = workflows().await.definition("flow", None);
    handle.edit(base("false"), None).await?;
    let v2 = handle.publish(None).await?;
    let versions = workflows().await.versions();
    let diff = versions.diff(v1.clone(), v2).await?;
    let relabelled: Vec<_> = diff
        .edges_relabelled
        .iter()
        .map(|change| {
            (
                change.from.clone(),
                change.to.clone(),
                change.before.clone(),
                change.after.clone(),
            )
        })
        .collect();
    assert_eq!(
        relabelled,
        [
            (
                "check".to_owned(),
                "a".to_owned(),
                Some("true".to_owned()),
                Some("false".to_owned())
            ),
            (
                "check".to_owned(),
                "b".to_owned(),
                Some("false".to_owned()),
                Some("true".to_owned())
            ),
        ]
    );
    assert!(versions.diff(v1.clone(), v1).await?.identical);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn refuses_to_diff_versions_of_different_definitions(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("a", simple(), None, Some("document")).await?;
    published("b", simple(), None, Some("document")).await?;
    let a = current("a").await?;
    let b = current("b").await?;
    assert!(matches!(
        workflows().await.versions().diff(a, b).await,
        Err(WorkflowsError::InvalidDiff)
    ));
    Ok(())
}

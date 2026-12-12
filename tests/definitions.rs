//! Definitions and versions: drafts, publishing, retiring, restoring, validation, diffs,
//! overlays, templates, file sync and dry runs.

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

mod common;

use std::collections::BTreeMap;

use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Value, json};
use workflows_for_rust_laravel::enums::{DefinitionStatus, ValidationCode};
use workflows_for_rust_laravel::workflows;

use common::{graph, node, published};

fn freeze(app: &Application) {
    app.travel_to(
        "2026-11-04T10:00:00Z"
            .parse::<Timestamp>()
            .unwrap_or(Timestamp::UNIX_EPOCH),
    );
}

fn broken(nodes: Vec<Value>, edges: &[(&str, &str, Option<&str>)]) -> Value {
    graph(nodes, edges, Value::Null)
}

#[laravel::test(app = common::create)]
async fn a_definition_moves_through_its_lifecycle(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let workflows = workflows().await;
    let definition = workflows
        .definitions()
        .create("flow", "Flow", Some("document".into()), None)
        .await?;
    assert_eq!(definition.status, DefinitionStatus::Draft);
    assert!(workflows.definitions().exists("flow", None).await?);
    assert!(
        workflows
            .definitions()
            .create("flow", "Again", None, None)
            .await
            .is_err()
    );

    let handle = workflows.definition("flow", None);
    let draft = handle.edit(common::simple(), None).await?;
    assert!(handle.draft().await?.is_some());
    assert!(handle.validate().await?.valid());
    // A stale checksum is refused.
    assert!(handle.edit(common::simple(), Some("stale".into())).await.is_err());
    let first = handle.publish(None).await?;
    assert_eq!(first.number, 1);
    assert_eq!(draft.id, first.id);

    let waiting = common::escalating_wait().await?;
    handle.edit(waiting.clone(), None).await?;
    handle.discard_draft().await?;
    assert!(handle.draft().await?.is_none());
    handle.edit(waiting, None).await?;
    let second = handle.publish(None).await?;
    assert_eq!(handle.versions().await?.len(), 2);
    assert!(handle.version(1).await?.is_some());

    let diff = workflows.versions().diff(first.clone(), second.clone()).await?;
    assert!(!diff.identical);
    assert!(diff.nodes_added.contains(&"wait".to_owned()));
    let overlay = workflows.versions().overlay(second.clone()).await?;
    assert_eq!(overlay.version, 2);

    let retired = handle.retire().await?;
    assert_eq!(retired.status, DefinitionStatus::Retired);
    let active = handle.activate().await?;
    assert_eq!(active.status, DefinitionStatus::Active);
    let rotated = handle.rotate_webhook().await?;
    assert_eq!(rotated.key, "flow");
    assert_eq!(workflows.definitions().all(None).await?.len(), 2);
    Ok(())
}

#[allow(clippy::too_many_lines)] // one case per validation code, as the PHP twin's test
#[laravel::test(app = common::create)]
async fn validation_reports_every_broken_rule(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let workflows = workflows().await;
    let cases: Vec<(Value, ValidationCode)> = vec![
        (
            json!({"schema": "nope", "nodes": [], "edges": []}),
            ValidationCode::InvalidSchemaVersion,
        ),
        (
            broken(
                vec![
                    node("start", "trigger", json!({"trigger": "manual"})),
                    node("x", "nope", json!({})),
                    node("done", "end", json!([])),
                ],
                &[("start", "x", None), ("x", "done", None)],
            ),
            ValidationCode::UnknownNodeType,
        ),
        (
            broken(
                vec![
                    node("start", "trigger", json!({"trigger": "manual"})),
                    node("done", "end", json!([])),
                    node("done", "end", json!([])),
                ],
                &[("start", "done", None)],
            ),
            ValidationCode::DuplicateNode,
        ),
        (
            broken(
                vec![
                    node("start", "trigger", json!({"trigger": "manual"})),
                    node("done", "end", json!([])),
                ],
                &[("start", "nowhere", None)],
            ),
            ValidationCode::DanglingEdge,
        ),
        (
            broken(
                vec![
                    node("start", "trigger", json!({"trigger": "manual"})),
                    node("x", "acme.spy", json!({})),
                ],
                &[("start", "x", None)],
            ),
            ValidationCode::NoEnd,
        ),
        (
            broken(
                vec![
                    node("start", "trigger", json!({"trigger": "manual"})),
                    node("lost", "acme.spy", json!({})),
                    node("done", "end", json!([])),
                ],
                &[("start", "done", None), ("lost", "done", None)],
            ),
            ValidationCode::UnreachableNode,
        ),
        (
            broken(
                vec![
                    node("start", "trigger", json!({"trigger": "manual"})),
                    node(
                        "check",
                        "condition",
                        json!({"when": {"field": "subject.nope", "op": "equals", "value": 1}}),
                    ),
                    node("done", "end", json!([])),
                ],
                &[
                    ("start", "check", None),
                    ("check", "done", Some("true")),
                    ("check", "done", Some("false")),
                ],
            ),
            ValidationCode::UnknownField,
        ),
        (
            broken(
                vec![
                    node("start", "trigger", json!({"trigger": "manual"})),
                    node("mark", "set_field", json!({"field": "subject.amount", "value": 1})),
                    node("done", "end", json!([])),
                ],
                &[("start", "mark", None), ("mark", "done", None)],
            ),
            ValidationCode::FieldNotWritable,
        ),
        (
            broken(
                vec![
                    node("start", "trigger", json!({"trigger": "manual"})),
                    node(
                        "check",
                        "condition",
                        json!({"when": {"field": "subject.title", "op": "equals", "value": "x"}}),
                    ),
                    node("done", "end", json!([])),
                ],
                &[("start", "check", None), ("check", "done", Some("true"))],
            ),
            ValidationCode::MissingOutcome,
        ),
        (
            broken(
                vec![
                    node("start", "trigger", json!({"trigger": "manual"})),
                    node(
                        "kick",
                        "start_workflow",
                        json!({"definition": "missing", "wait": false}),
                    ),
                    node("done", "end", json!([])),
                ],
                &[("start", "kick", None), ("kick", "done", Some("started"))],
            ),
            ValidationCode::UnknownDefinition,
        ),
        (
            broken(
                vec![
                    node("start", "trigger", json!({"trigger": "schedule"})),
                    node("done", "end", json!([])),
                ],
                &[("start", "done", None)],
            ),
            ValidationCode::InvalidCron,
        ),
        (
            broken(
                vec![
                    node("start", "trigger", json!({"trigger": "manual"})),
                    node(
                        "wait",
                        "delay",
                        json!({"for": {"amount": 1, "unit": "business_days", "calendar": "nope"}}),
                    ),
                    node("done", "end", json!([])),
                ],
                &[("start", "wait", None), ("wait", "done", None)],
            ),
            ValidationCode::UnknownCalendar,
        ),
        (
            broken(
                vec![
                    node("start", "trigger", json!({"trigger": "manual"})),
                    node("t", "transition", json!({"transition": "approve"})),
                    node("done", "end", json!([])),
                ],
                &[("start", "t", None), ("t", "done", None)],
            ),
            ValidationCode::AdapterMissing,
        ),
    ];
    // With the lifecycle bridge the `transition` step has its adapter.
    let cases = cases
        .into_iter()
        .filter(|(_, code)| !(cfg!(feature = "lifecycle") && *code == ValidationCode::AdapterMissing));
    for (graph, code) in cases {
        let report = workflows
            .versions()
            .validate(graph.clone(), Some("document".into()), None)
            .await?;
        assert!(!report.valid(), "{code:?} should fail: {graph}");
        assert!(
            report.has(code, None),
            "{code:?} not in {:?}",
            report.errors.iter().map(|error| error.code).collect::<Vec<_>>()
        );
        for error in &report.errors {
            assert!(
                error
                    .to_value()
                    .get("message")
                    .is_some_and(|message| message.as_str().is_some_and(|text| !text.is_empty()))
            );
        }
    }
    let report = workflows
        .versions()
        .validate(common::review_graph(7), Some("document".into()), None)
        .await?;
    // The review graph is sound apart from its child workflow, which this test never creates.
    let codes: Vec<ValidationCode> = report.errors.iter().map(|error| error.code).collect();
    assert_eq!(codes, vec![ValidationCode::UnknownDefinition]);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn templates_export_and_import_with_review_flags(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let acme = common::company("Acme").await?;
    let beta = common::company("Beta").await?;
    published("helper", common::simple(), Some(common::r(&acme)), Some("document")).await?;
    published(
        "review",
        common::review_graph(7),
        Some(common::r(&acme)),
        Some("document"),
    )
    .await?;
    let workflows = workflows().await;
    let template = workflows
        .definition("review", Some(common::r(&acme)))
        .export(None)
        .await?;
    let imported = workflows
        .versions()
        .import(template.clone(), Some(common::r(&beta)), Some("copied".into()))
        .await?;
    assert_eq!(imported.definition.key, "copied");
    assert_ne!(imported.flags, [] as [workflows_for_rust_laravel::data::ReviewFlag; 0]);
    let flag = &imported.flags[0];
    let resolved = workflows
        .definition("copied", Some(common::r(&beta)))
        .resolve_flag(flag.node.clone(), flag.path.clone())
        .await?;
    assert_eq!(resolved.definition_id, imported.definition.id);

    let payload = workflows_for_rust_laravel::resources::template(&template);
    let again = workflows
        .versions()
        .import_value(&payload, Some(common::r(&beta)), Some("again".into()))
        .await?;
    assert_eq!(again.definition.key, "again");
    assert!(
        workflows
            .versions()
            .import_value(&json!({"schema": "nope"}), None, None)
            .await
            .is_err()
    );

    let owners = workflows.owners().export(common::r(&acme)).await?;
    assert_eq!(owners.definitions.len(), 2);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn dry_runs_walk_the_graph_without_side_effects(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let flow = graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node(
                "check",
                "condition",
                json!({"when": {"field": "subject.amount", "op": "gt", "value": "100"}}),
            ),
            node("task", "acme.create_task", json!({"title": "Big"})),
            node("wait", "wait", json!({"event": "doc.signed", "timeout": "P1D"})),
            node("done", "end", json!([])),
        ],
        &[
            ("start", "check", None),
            ("check", "task", Some("true")),
            ("check", "done", Some("false")),
            ("task", "wait", None),
            ("wait", "done", Some("received")),
            ("wait", "done", Some("timed_out")),
        ],
        Value::Null,
    );
    published("flow", flow, None, Some("document")).await?;
    let workflows = workflows().await;
    let mut sample = serde_json::Map::new();
    sample.insert("amount".into(), json!(500));
    let pending = workflows.definition("flow", None).dry_run(None).await?.sample(sample);
    let result = pending.run().await?;
    assert!(result.valid);
    assert_eq!(result.actions.len(), 1);
    assert_eq!(common::steps::Task::query().count().await?, 0);

    let mut assume = BTreeMap::new();
    assume.insert("wait".to_owned(), "timed_out".to_owned());
    let assumed = workflows
        .definition("flow", None)
        .dry_run(None)
        .await?
        .assume(assume)
        .run()
        .await?;
    assert_eq!(assumed.ended_at.as_deref(), Some("done"));

    let tree = workflows
        .definition("flow", None)
        .dry_run(None)
        .await?
        .explore()
        .await?;
    assert_ne!(tree.paths(), [] as [&workflows_for_rust_laravel::data::DryRunResult; 0]);
    assert!(tree.to_value().is_object());
    Ok(())
}

#[laravel::test(app = common::create)]
async fn sync_reads_definitions_from_files(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let dir = std::env::temp_dir().join(format!("workflows-sync-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let file = json!({
        "schema": "roundly.workflows.template/v1",
        "definition": {"key": "synced", "name": "Synced", "subject_type": "document", "description": null},
        "graph": common::simple(),
    });
    std::fs::write(
        dir.join("synced.json"),
        serde_json::to_vec_pretty(&file).unwrap_or_default(),
    )?;
    let workflows = workflows().await;
    let dry = workflows
        .definitions()
        .sync(Some(dir.clone()), None, true, true)
        .await?;
    assert!(dry.dry_run);
    assert!(!workflows.definitions().exists("synced", None).await?);
    let report = workflows
        .definitions()
        .sync(Some(dir.clone()), None, true, false)
        .await?;
    assert_eq!(report.definitions.len(), 1);
    assert!(workflows.definitions().exists("synced", None).await?);
    let again = workflows
        .definitions()
        .sync(Some(dir.clone()), None, true, false)
        .await?;
    assert_eq!(again.definitions.len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn the_catalogue_subjects_calendars_and_schemas_are_listed(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let workflows = workflows().await;
    assert!(workflows.catalogue().has("acme.spy").await);
    assert!(workflows.catalogue().find("trigger").await.is_some());
    assert!(workflows.catalogue().all().await.len() >= 13);
    assert!(
        workflows
            .catalogue()
            .register(std::sync::Arc::new(common::steps::SpyStep))
            .await
            .is_ok()
    );
    assert!(workflows.subjects().find("document").await.is_some());
    assert_eq!(workflows.subjects().all().await.len(), 2);
    let exported = workflows.subjects().export("document", None).await?;
    assert_eq!(exported.key, "document");
    assert!(workflows.calendars().names().await.contains(&"weekdays".to_owned()));
    assert!(workflows.calendars().find("weekdays", None, None).await.is_ok());
    assert!(workflows.calendars().find("nope", None, None).await.is_err());
    assert!(workflows.schema().graph().is_object());
    assert!(workflows.schema().template().is_object());
    assert!(!workflows.schema().definitions().is_empty());
    Ok(())
}

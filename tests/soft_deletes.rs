//! Trashed instances are gone to the engine, as PHP's `SoftDeletes` scope hides them: a waiting
//! parent fails over a trashed child, and cancelling skips trashed instances.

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

use std::sync::Arc;

use laravel::model::update;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Map, Value, json};
use workflows_for_rust_laravel::async_trait;
use workflows_for_rust_laravel::enums::InstanceStatus;
use workflows_for_rust_laravel::models::{StepRun, WorkflowInstance};
use workflows_for_rust_laravel::steps::{StepContext, StepOutcome, StepResult, StepType};
use workflows_for_rust_laravel::workflows;

use common::{graph, node, published};

/// Trashes its own instance (a host deleting the run while it works).
struct TrashSelf;

#[async_trait]
impl StepType for TrashSelf {
    fn key(&self) -> String {
        "acme.trash_self".to_owned()
    }

    fn label(&self) -> String {
        "Trash self".to_owned()
    }

    fn config_schema(&self) -> Value {
        json!({"type": "object", "additionalProperties": true})
    }

    fn has_side_effects(&self) -> bool {
        true
    }

    async fn handle(&self, context: &StepContext) -> StepOutcome {
        WorkflowInstance::query()
            .filter(WorkflowInstance::id.eq(context.instance().id))
            .update_values(laravel::db::Values::new().set("deleted_at", workflows_for_rust_laravel::time::now()))
            .await?;
        Ok(StepResult::complete("next", Map::new()))
    }
}

fn app() -> Application {
    common::configure_with(common::provider().step(Arc::new(TrashSelf))).create()
}

fn flow(nodes: Vec<Value>, edges: &[(&str, &str, Option<&str>)]) -> Value {
    let mut all = vec![node("start", "trigger", json!({"trigger": "manual"}))];
    all.extend(nodes);
    graph(all, edges, Value::Null)
}

async fn parent_and_child(child_nodes: Vec<Value>, child_edges: &[(&str, &str, Option<&str>)]) -> laravel::Result<()> {
    published("child", flow(child_nodes, child_edges), None, None).await?;
    published(
        "parent",
        flow(
            vec![
                node("kick", "start_workflow", json!({"definition": "child", "wait": true})),
                node("ok", "end", json!([])),
                node("lost", "end", json!([])),
            ],
            &[
                ("start", "kick", None),
                ("kick", "ok", Some("completed")),
                ("kick", "ok", Some("cancelled")),
                ("kick", "lost", Some("failed")),
            ],
        ),
        None,
        None,
    )
    .await?;
    Ok(())
}

async fn start(key: &str) -> laravel::Result<WorkflowInstance> {
    workflows()
        .await
        .definition(key, None)
        .start(None)
        .dispatch()
        .await?
        .instance
        .ok_or_else(|| laravel::Error::msg("not started"))
}

async fn child_of(parent: &WorkflowInstance) -> laravel::Result<WorkflowInstance> {
    WorkflowInstance::query()
        .filter(WorkflowInstance::parent_instance_id.eq(parent.id))
        .first()
        .await?
        .ok_or_else(|| laravel::Error::msg("no child"))
}

async fn fresh(instance: &WorkflowInstance) -> laravel::Result<WorkflowInstance> {
    WorkflowInstance::query()
        .filter(WorkflowInstance::id.eq(instance.id))
        .first()
        .await?
        .ok_or_else(|| laravel::Error::msg("gone"))
}

#[laravel::test(app = app)]
async fn a_parent_fails_over_a_trashed_child(app: Application) -> laravel::Result<()> {
    app.travel_to("2026-11-02T09:00:00Z".parse::<Timestamp>().expect("instant"));
    // The child trashes itself and stays active: the parent's probe finds it trashed.
    parent_and_child(
        vec![
            node("trash", "acme.trash_self", json!([])),
            node("wait", "wait", json!({"event": "never"})),
            node("done", "end", json!([])),
        ],
        &[
            ("start", "trash", None),
            ("trash", "wait", None),
            ("wait", "done", Some("received")),
        ],
    )
    .await?;
    let parent = start("parent").await?;
    let nodes: Vec<String> = StepRun::query()
        .filter(StepRun::instance_id.eq(parent.id))
        .pluck(StepRun::node_id)
        .await?;
    assert!(nodes.contains(&"lost".to_owned()), "{nodes:?}");
    Ok(())
}

#[laravel::test(app = app)]
async fn cancelling_skips_trashed_instances(app: Application) -> laravel::Result<()> {
    app.travel_to("2026-11-02T09:00:00Z".parse::<Timestamp>().expect("instant"));
    parent_and_child(
        vec![
            node("wait", "wait", json!({"event": "never"})),
            node("done", "end", json!([])),
        ],
        &[("start", "wait", None), ("wait", "done", Some("received"))],
    )
    .await?;
    let parent = start("parent").await?;
    let mut child = child_of(&parent).await?;
    update!(child {
        deleted_at: Some(workflows_for_rust_laravel::time::now())
    })
    .await?;
    let instances = workflows().await.instances();
    assert!(instances.cancel(fresh(&child).await?, None).await.is_err());
    instances.cancel(fresh(&parent).await?, None).await?;
    assert_eq!(fresh(&parent).await?.status, InstanceStatus::Cancelled);
    assert_eq!(fresh(&child).await?.status, InstanceStatus::Waiting);
    Ok(())
}

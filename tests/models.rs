//! The models: factories build every row, and the helpers read their columns.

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

use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Map, json};
use workflows_for_rust_laravel::data::DryRunData;
use workflows_for_rust_laravel::models::{
    StepRun, WorkflowDefinition, WorkflowDryRun, WorkflowEscalation, WorkflowIdempotencyKey, WorkflowInstance,
    WorkflowVersion, WorkflowWait,
};
use workflows_for_rust_laravel::subjects::host;
use workflows_for_rust_laravel::workflows;

use common::{document, published, r, user};

fn freeze(app: &Application) {
    app.travel_to("2026-11-04T10:00:00Z".parse::<Timestamp>().expect("instant"));
}

#[laravel::test(app = common::create)]
async fn factories_build_every_row(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let definition = WorkflowDefinition::factory().create().await?;
    assert!(definition.owner().is_none());
    let version = WorkflowVersion::factory().create().await?;
    assert_eq!(version.flags(), [] as [workflows_for_rust_laravel::data::ReviewFlag; 0]);
    let _ = (version.parsed_graph(), version.settings_map());
    let instance = WorkflowInstance::factory().create().await?;
    assert!(instance.owner().is_none() && instance.starter().is_none());
    assert!(instance.input().is_empty() && instance.trigger().is_empty());
    let run = StepRun::factory().create().await?;
    assert!(run.error().is_none() && run.details().is_none());
    let _ = run.output_map();
    let wait = WorkflowWait::factory().create().await?;
    let escalation = WorkflowEscalation::factory().create().await?;
    let key = WorkflowIdempotencyKey::factory().create().await?;
    let dry_run = WorkflowDryRun::factory().create().await?;
    let printed = format!("{definition:?}{version:?}{instance:?}{run:?}{wait:?}{escalation:?}{key:?}{dry_run:?}");
    assert_ne!(printed, "");
    assert_eq!(WorkflowWait::query().count().await?, 1);
    assert_eq!(WorkflowEscalation::query().count().await?, 1);
    assert_eq!(WorkflowIdempotencyKey::query().count().await?, 1);
    assert_eq!(WorkflowDryRun::query().count().await?, 1);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn an_instance_reads_its_trigger_payload(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("flow", common::simple(), None, Some("document")).await?;
    let rita = user("Rita").await?;
    let mut input = Map::new();
    input.insert("note".into(), json!("hi"));
    let instance = workflows()
        .await
        .definition("flow", None)
        .start(Some(host(document(None).await?)))
        .input(input)
        .by(Some(r(&rita)))
        .dispatch()
        .await?
        .instance
        .expect("instance");
    assert_eq!(instance.input().get("note"), Some(&json!("hi")));
    assert!(instance.trigger().is_empty());
    assert_eq!(instance.starter(), Some(r(&rita)));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn dry_runs_through_the_data_builder(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let definition = published("flow", common::simple(), None, Some("document")).await?;
    let rita = user("Rita").await?;
    let doc = document(None).await?;
    let graph = common::simple();
    let data = DryRunData::new(definition.clone(), graph.clone())
        .version(
            definition
                .current_version_id
                .unwrap_or_else(workflows_for_rust_laravel::unsaved_id),
        )
        .subject(&doc)
        .input(Map::new())
        .event("doc.signed", Map::new())
        .payload(Map::new())
        .assume("task", "next")
        .at("2026-11-05T10:00:00Z".parse::<Timestamp>().expect("instant"))
        .log(false)
        .requester(Some(r(&rita)));
    assert!(format!("{data:?}").contains("flow"));
    let result = workflows().await.api().dry_run(data).await?;
    assert!(result.valid);
    let sampled = DryRunData::new(definition, graph)
        .subject_model(None)
        .sample(Map::new());
    assert!(workflows().await.api().dry_run(sampled).await?.valid);
    Ok(())
}

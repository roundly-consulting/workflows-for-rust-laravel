//! JSON resources, as the PHP twin's `Feature/ResourcesTest`: references without class names,
//! swappable per role, deleted subjects, opaque messages, details with waits and escalations.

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

use std::sync::Arc;

use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::reference::{ModelRef, RenderReference};
use serde_json::{Value, json};
use workflows_for_rust_laravel::subjects::host;
use workflows_for_rust_laravel::testing::travel_and_wake;
use workflows_for_rust_laravel::{WorkflowsError, resources, workflows};

use common::{company, document, graph, node, published, r, user};

fn freeze(app: &Application) {
    app.travel_to("2026-11-04T10:00:00Z".parse::<Timestamp>().expect("instant"));
}

fn resource_flow(spy: Value) -> Value {
    graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node("spy", "acme.spy", spy),
            node("done", "end", json!([])),
        ],
        &[("start", "spy", None), ("spy", "done", None)],
        Value::Null,
    )
}

#[laravel::test(app = common::create)]
async fn renders_an_instance_and_its_step_log_with_references(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let acme = company("Acme").await?;
    published("flow", resource_flow(json!([])), Some(r(&acme)), Some("document")).await?;
    let rita = user("Rita").await?;
    let instance = workflows()
        .await
        .definition("flow", Some(r(&acme)))
        .start(Some(host(document(Some(&acme)).await?)))
        .by(Some(r(&rita)))
        .dispatch()
        .await?
        .instance
        .expect("instance");
    let detail = workflows().await.instances().detail(instance.clone()).await?;
    let rendered = resources::instance(&instance, Some(&detail)).await?;
    assert_eq!(rendered["id"], json!(instance.ulid));
    assert_eq!(rendered["definition"], json!("flow"));
    assert_eq!(rendered["version"], json!(1));
    assert_eq!(rendered["status"]["value"], json!("completed"));
    assert_eq!(
        rendered["subject"],
        json!({"id": instance.subject_id, "type": "document"})
    );
    assert_eq!(rendered["subject_type"], json!("document"));
    assert_eq!(rendered["owner"], json!({"id": acme.id, "type": "company"}));
    assert_eq!(rendered["trigger"], json!({"type": "manual", "key": null}));
    assert_eq!(rendered["started_by"], json!({"id": rita.id, "type": "user"}));
    assert_eq!(rendered["failure"], Value::Null);
    assert_eq!(rendered["steps"].as_array().map(Vec::len), Some(3));
    // Without the detail: no step log, waits or escalations.
    let plain = resources::instance(&instance, None).await?;
    for key in ["steps", "waits", "escalations"] {
        assert!(plain.get(key).is_none(), "{key}");
    }
    Ok(())
}

#[laravel::test(app = common::create)]
async fn renders_a_deleted_subject_from_its_stored_reference(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("flow", resource_flow(json!([])), None, Some("document")).await?;
    let doc = document(None).await?;
    let instance = common::start("flow", &doc).await?;
    let id = doc.id;
    doc.delete().await?;
    let rendered = resources::instance(&instance, None).await?;
    assert_eq!(rendered["subject"], json!({"id": id, "type": "document"}));
    assert_eq!(rendered["owner"], Value::Null);
    Ok(())
}

/// A host's richer reference: the name next to the id.
struct Named;

#[async_trait]
impl RenderReference for Named {
    async fn render(&self, role: &str, references: &[ModelRef]) -> laravel::Result<Vec<Value>> {
        Ok(references
            .iter()
            .map(|reference| {
                if role == resources::USER_ROLE {
                    json!({"id": reference.id, "name": format!("{}#{}", reference.kind, reference.id)})
                } else {
                    json!({"id": reference.id, "type": reference.kind})
                }
            })
            .collect())
    }
}

#[laravel::test(app = common::create)]
async fn renders_each_role_through_the_hosts_renderer(app: Application) -> laravel::Result<()> {
    freeze(&app);
    app.swap_as(Arc::new(Named) as Arc<dyn RenderReference>);
    let acme = company("Acme").await?;
    published("flow", resource_flow(json!([])), Some(r(&acme)), Some("document")).await?;
    let handle = workflows().await.definition("flow", Some(r(&acme)));
    handle.edit(resource_flow(json!({"mode": "ok"})), None).await?;
    let pia = user("Pia").await?;
    handle.publish(Some(r(&pia))).await?;
    let rita = user("Rita").await?;
    let instance = handle
        .start(Some(host(document(Some(&acme)).await?)))
        .by(Some(r(&rita)))
        .dispatch()
        .await?
        .instance
        .expect("instance");
    let rendered = resources::instance(&instance, None).await?;
    assert!(rendered["started_by"].get("name").is_some());
    assert!(rendered["started_by"].get("type").is_none());
    assert_eq!(rendered["owner"], json!({"id": acme.id, "type": "company"}));
    let version = handle.version(2).await?.expect("v2");
    assert_eq!(
        resources::version(&version).await?["published_by"],
        json!({"id": pia.id, "name": format!("user#{}", pia.id)})
    );
    Ok(())
}

fn one_attempt() -> Application {
    common::create_with(&[("WORKFLOWS_RETRY_MAX_ATTEMPTS", "1")])
}

#[laravel::test(app = one_attempt)]
async fn never_renders_an_unknown_exception_message(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("flow", resource_flow(json!({"mode": "throw"})), None, Some("document")).await?;
    let instance = common::start("flow", &document(None).await?).await?;
    travel_and_wake(&app, 24.hours()).await?;
    let run = workflows()
        .await
        .instances()
        .steps(&instance)
        .await?
        .into_iter()
        .find(|run| run.node_id == "spy")
        .expect("spy");
    assert!(
        run.error_message
            .clone()
            .unwrap_or_default()
            .contains("App\\Models\\User")
    );
    let rendered = resources::step_run(&run);
    assert_eq!(
        rendered["error"],
        json!({"code": "exception", "message": "The step failed unexpectedly.", "retryable": run.error_retryable, "details": null})
    );
    assert!(!serde_json::to_string(&rendered)?.contains("App"));
    let fresh = workflows()
        .await
        .instances()
        .find(&instance.ulid)
        .await?
        .expect("instance");
    assert!(!serde_json::to_string(&resources::instance(&fresh, None).await?)?.contains("App"));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn maps_an_owner_mismatch_to_a_404(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let acme = company("Acme").await?;
    published("flow", resource_flow(json!([])), Some(r(&acme)), Some("document")).await?;
    let globex = company("Globex").await?;
    let error = workflows()
        .await
        .definition("flow", Some(r(&acme)))
        .start(Some(host(document(Some(&globex)).await?)))
        .dispatch()
        .await
        .expect_err("mismatch");
    assert!(matches!(error, WorkflowsError::SubjectOwnerMismatch));
    assert_eq!(error.status(), 404);
    assert!(!error.to_string().contains("Globex"));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn renders_definitions_versions_diffs_reports_templates_and_catalogue_exports(
    app: Application,
) -> laravel::Result<()> {
    freeze(&app);
    let acme = company("Acme").await?;
    published("flow", resource_flow(json!([])), Some(r(&acme)), Some("document")).await?;
    let workflows = workflows().await;
    let handle = workflows.definition("flow", Some(r(&acme)));
    handle.edit(resource_flow(json!({"mode": "ok"})), None).await?;
    let definition = handle.model().await?;
    let v1 = handle.version(1).await?.expect("v1");
    let draft = handle.draft().await?.expect("draft");
    let rendered = resources::definition(&definition).await?;
    assert_eq!(rendered["key"], json!("flow"));
    assert_eq!(rendered["subject_type"], json!("document"));
    assert_eq!(rendered["status"]["value"], json!("active"));
    assert_eq!(rendered["owner"], json!({"id": acme.id, "type": "company"}));
    assert_eq!(rendered["current_version"], json!(1));
    assert_eq!(rendered["draft"], json!(true));
    let version = resources::version(&v1).await?;
    assert_eq!(version["number"], json!(1));
    assert_eq!(version["actor"]["value"], json!("system"));
    assert_eq!(version["published_by"], Value::Null);
    let diff = resources::version_diff(&workflows.versions().diff(v1, draft).await?);
    assert!(diff.as_object().is_some_and(|diff| !diff.is_empty()));
    assert_eq!(
        resources::validation_report(&handle.validate().await?)["valid"],
        json!(true)
    );
    let template = resources::template(&handle.export(None).await?);
    assert!(template.get("graph").is_some());
    let catalogue = workflows.catalogue().export().await;
    assert_ne!(
        catalogue.types,
        [] as [workflows_for_rust_laravel::data::CatalogueEntry; 0]
    );
    assert!(resources::catalogue_entry(&catalogue.types[0]).is_object());
    let subject = resources::subject_type(&workflows.subjects().export("document", None).await?);
    assert!(subject.get("fields").is_some());
    let text = serde_json::to_string(&[template, subject])?;
    assert!(!text.contains("\\\\"));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn publishes_the_graph_and_template_json_schemas(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let schema = workflows().await.schema();
    let graph = schema.graph();
    let template = schema.template();
    assert_eq!(graph["$schema"], json!("https://json-schema.org/draft/2020-12/schema"));
    assert_eq!(graph["required"], json!(["schema", "nodes", "edges"]));
    assert_eq!(template["type"], json!("object"));
    assert!(!schema.definitions().is_empty());
    Ok(())
}

#[laravel::test(app = common::create)]
async fn renders_pending_waits_and_the_next_escalation_of_an_instance(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published("flow", common::escalating_wait().await?, None, Some("document")).await?;
    let instance = common::start("flow", &document(None).await?).await?;
    let detail = workflows().await.instances().detail(instance.clone()).await?;
    let rendered = resources::instance(&instance, Some(&detail)).await?;
    let mut kinds: Vec<_> = rendered["waits"]
        .as_array()
        .map_or_default(|waits| waits.iter().map(|wait| wait["kind"]["value"].clone()).collect());
    kinds.sort_by_key(ToString::to_string);
    assert_eq!(kinds, [json!("event"), json!("timeout")]);
    for key in ["kind", "due_at", "event", "status"] {
        assert!(rendered["waits"][0].get(key).is_some(), "{key}");
    }
    assert_eq!(rendered["escalations"].as_array().map(Vec::len), Some(1));
    assert_eq!(rendered["escalations"][0]["level"], json!(1));
    assert_eq!(rendered["escalations"][0]["fired_at"], Value::Null);
    assert_eq!(rendered["escalations"][0]["status"]["value"], json!("pending"));
    let nodes: Vec<_> = rendered["steps"]
        .as_array()
        .map_or_default(|steps| steps.iter().map(|step| step["node"].clone()).collect());
    assert_eq!(nodes, [json!("start"), json!("wait")]);
    for escalation in &detail.escalations {
        assert!(resources::escalation(escalation).is_object());
    }
    Ok(())
}

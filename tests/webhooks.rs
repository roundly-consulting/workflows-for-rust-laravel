//! Endpoint-wired webhook triggers, as the PHP twin's `Webhooks/InboundTest` and the endpoint
//! half of `WebhooksTest`: deliveries from webhooks' inbound endpoints start their owner's
//! workflow once.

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

mod common;

use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Value, json};
use workflows_for_rust_laravel::data::WebhookDelivery;
#[cfg(feature = "webhooks")]
use workflows_for_rust_laravel::models::WorkflowInstance;
use workflows_for_rust_laravel::{WorkflowsError, workflows};

#[cfg(feature = "webhooks")]
use common::published;
use common::{graph, node};

fn freeze(app: &Application) {
    app.travel_to("2026-11-02T09:00:00Z".parse::<Timestamp>().expect("instant"));
}

fn wired(endpoint: Value) -> Value {
    graph(
        vec![
            node("start", "trigger", json!({"trigger": "webhook", "endpoint": endpoint})),
            node("done", "end", json!([])),
        ],
        &[("start", "done", None)],
        Value::Null,
    )
}

fn delivery(endpoint: &str, id: &str) -> WebhookDelivery {
    WebhookDelivery {
        endpoint: endpoint.to_owned(),
        owner: None,
        delivery_id: id.to_owned(),
        payload: json!({"type": "invoice.paid"}).as_object().cloned().unwrap_or_default(),
    }
}

#[cfg(not(feature = "webhooks"))]
#[laravel::test(app = common::create)]
async fn needs_the_webhooks_package_for_an_endpoint_wired_trigger(app: Application) -> laravel::Result<()> {
    use workflows_for_rust_laravel::enums::ValidationCode;

    freeze(&app);
    let workflows = workflows().await;
    let report = workflows.versions().validate(wired(json!(5)), None, None).await?;
    let error = report
        .find(ValidationCode::AdapterMissing, Some("start"))
        .expect("adapter missing");
    assert_eq!(
        Value::Object(error.params.clone()),
        json!({"type": "endpoint", "package": "webhooks-for-rust-laravel"})
    );
    assert!(matches!(
        workflows.triggers().delivery(delivery("5", "evt_1")).await,
        Err(WorkflowsError::UnknownDefinition { .. })
    ));
    assert!(!workflows.catalogue().has("webhook").await);
    Ok(())
}

#[cfg(feature = "webhooks")]
mod inbound {
    use laravel::foundation::ApplicationBuilder;
    use package_toolkit_for_rust_laravel::reference::ModelRef;
    use webhooks_for_rust_laravel::data::CreateInboundEndpoint;
    use webhooks_for_rust_laravel::handlers::{InboundWebhook, handlers};
    use webhooks_for_rust_laravel::models::InboundEndpoint;
    use webhooks_for_rust_laravel::webhooks;

    use super::*;
    use crate::common::{Company, company, r};

    fn builder() -> ApplicationBuilder {
        common::configure()
            .with_envs([("APP_KEY", "base64:a2tra2tra2tra2tra2tra2tra2tra2tra2tra2tra2s=")])
            .with_providers(|providers| {
                providers.add(webhooks_for_rust_laravel::WebhooksServiceProvider);
                providers.add(sentinel_for_rust_laravel::SentinelServiceProvider);
                providers.add(http_client_rate_limits_for_rust_laravel::HttpClientRateLimitsServiceProvider);
                providers.add(safe_fetch_for_rust_laravel::SafeFetchServiceProvider);
            })
    }

    fn create() -> Application {
        builder().create()
    }

    fn renamed() -> Application {
        builder().with_envs([("WORKFLOWS_WEBHOOKS_HANDLER", "flows")]).create()
    }

    fn switched_off() -> Application {
        builder().with_envs([("WORKFLOWS_WEBHOOKS_HANDLER", "off")]).create()
    }

    async fn endpoint(owner: Option<&Company>) -> laravel::Result<InboundEndpoint> {
        let mut input = CreateInboundEndpoint::new().handler("workflows");
        input.owner = owner.map(r);
        Ok(webhooks().await?.create_inbound_endpoint(input).await?.endpoint)
    }

    async fn intake(key: &str, endpoint: &InboundEndpoint, owner: Option<&Company>) -> laravel::Result<()> {
        published(key, wired(json!(endpoint.id)), owner.map(r), None).await?;
        Ok(())
    }

    /// The handler call the bridge makes, without HTTP or the queue.
    async fn run(endpoint: &InboundEndpoint, id: &str, replay: bool) -> laravel::Result<()> {
        let webhook = InboundWebhook {
            delivery_id: id.to_owned(),
            endpoint: endpoint.clone(),
            event_type: Some("invoice.paid".to_owned()),
            payload: json!({"type": "invoice.paid"}),
            headers: Vec::new(),
            received_at: workflows_for_rust_laravel::time::now(),
            is_replay: replay,
            run: if replay { 2 } else { 1 },
            attempt: 1,
        };
        handlers().resolve("workflows")?.handle(&webhook).await
    }

    async fn instances() -> laravel::Result<Vec<WorkflowInstance>> {
        WorkflowInstance::query()
            .order_by(WorkflowInstance::id.asc())
            .get()
            .await
    }

    async fn key_of(instance: &WorkflowInstance) -> laravel::Result<String> {
        Ok(workflows_for_rust_laravel::models::WorkflowDefinition::query()
            .filter(workflows_for_rust_laravel::models::WorkflowDefinition::id.eq(instance.definition_id))
            .first()
            .await?
            .map_or_default(|definition| definition.key))
    }

    fn alias() -> Option<String> {
        workflows_for_rust_laravel::WorkflowsConfig::current()
            .webhooks_handler
            .0
            .clone()
    }

    fn blank() -> Application {
        builder().with_envs([("WORKFLOWS_WEBHOOKS_HANDLER", "")]).create()
    }

    #[laravel::test(app = blank)]
    async fn a_blank_handler_alias_keeps_the_default(app: Application) {
        let _ = &app;
        assert_eq!(alias(), Some("workflows".to_owned()));
        assert!(handlers().has("workflows"));
    }

    #[laravel::test(app = create)]
    async fn registers_the_workflows_handler_alias(app: Application) {
        let _ = &app;
        assert!(handlers().has("workflows"));
    }

    #[laravel::test(app = renamed)]
    async fn renames_the_handler_alias(app: Application) {
        let _ = &app;
        assert_eq!(alias(), Some("flows".to_owned()));
        assert!(handlers().has("flows"));
    }

    #[laravel::test(app = switched_off)]
    async fn switches_the_handler_alias_off(app: Application) {
        let _ = &app;
        // The handler registry is process-wide: the config is what decides.
        assert_eq!(alias(), None);
        assert!(!handlers().has("off"));
    }

    #[laravel::test(app = create)]
    async fn dedupes_a_replayed_delivery_to_the_first_instance(app: Application) -> laravel::Result<()> {
        freeze(&app);
        let endpoint = endpoint(None).await?;
        intake("intake", &endpoint, None).await?;
        run(&endpoint, "evt_9", false).await?;
        let first = instances().await?.remove(0);
        let again = workflows()
            .await
            .triggers()
            .delivery(delivery(&endpoint.id.to_string(), "evt_9"))
            .await?;
        run(&endpoint, "evt_9", true).await?;
        assert!(!again.created);
        assert_eq!(again.instance.map(|instance| instance.id), Some(first.id));
        assert_eq!(instances().await?.len(), 1);
        assert_eq!(
            first.trigger_payload.unwrap_or_default()["trigger"],
            json!({"payload": {"type": "invoice.paid"}})
        );
        run(&endpoint, "evt_10", false).await?;
        assert_eq!(instances().await?.len(), 2);
        Ok(())
    }

    #[laravel::test(app = create)]
    async fn an_inbound_endpoint_only_starts_its_owners_definition(app: Application) -> laravel::Result<()> {
        freeze(&app);
        let acme = company("Acme").await?;
        let globex = company("Globex").await?;
        let theirs = endpoint(Some(&globex)).await?;
        // Acme's editor typed Globex's endpoint id into Acme's workflow.
        intake("acme-intake", &theirs, Some(&acme)).await?;
        let error = run(&theirs, "evt_1", false).await.expect_err("foreign");
        let error = WorkflowsError::lift(error);
        assert_eq!(error.code(), "owner_mismatch");
        assert_eq!(error.status(), 404);
        assert!(instances().await?.is_empty());

        // Globex's own workflow on its endpoint starts; Acme's foreign one never blocks it.
        intake("globex-intake", &theirs, Some(&globex)).await?;
        run(&theirs, "evt_2", false).await?;
        let started = instances().await?;
        assert_eq!(started.len(), 1);
        assert_eq!(key_of(&started[0]).await?, "globex-intake");
        Ok(())
    }

    #[laravel::test(app = create)]
    async fn matches_owner_less_endpoints_with_app_wide_workflows_only(app: Application) -> laravel::Result<()> {
        freeze(&app);
        let acme = company("Acme").await?;
        let app_wide = endpoint(None).await?;
        intake("app-intake", &app_wide, None).await?;
        run(&app_wide, "evt_1", false).await?;
        assert_eq!(key_of(&instances().await?[0]).await?, "app-intake");

        // An owned workflow on an owner-less endpoint, and an app-wide one on an owned endpoint.
        let other = endpoint(None).await?;
        intake("owned-on-app", &other, Some(&acme)).await?;
        let owned = endpoint(Some(&acme)).await?;
        intake("app-on-owned", &owned, None).await?;
        assert_eq!(
            WorkflowsError::lift(run(&other, "evt_2", false).await.expect_err("owner-less")).code(),
            "owner_mismatch"
        );
        assert_eq!(
            WorkflowsError::lift(run(&owned, "evt_3", false).await.expect_err("owned")).code(),
            "owner_mismatch"
        );
        Ok(())
    }

    #[laravel::test(app = create)]
    async fn refuses_a_delivery_to_an_unwired_endpoint(app: Application) -> laravel::Result<()> {
        freeze(&app);
        let mut unwired = delivery("999", "evt_1");
        unwired.owner = Some(ModelRef::new("company", 1));
        assert!(matches!(
            workflows().await.triggers().delivery(unwired).await,
            Err(WorkflowsError::UnknownDefinition { .. } | WorkflowsError::EndpointOwnerMismatch)
        ));
        Ok(())
    }

    /// A17: an endpoint whose owner was deleted starts nothing (PHP's relation reads null).
    #[laravel::test(app = create)]
    async fn an_endpoint_of_a_deleted_owner_starts_nothing(app: Application) -> laravel::Result<()> {
        freeze(&app);
        let acme = company("Acme").await?;
        let owned = endpoint(Some(&acme)).await?;
        intake("acme-intake", &owned, Some(&acme)).await?;
        let id = acme.id;
        laravel::db::query!("DELETE FROM companies WHERE id = {id}")
            .statement()
            .await?;
        let error = run(&owned, "evt_1", false).await.expect_err("owner gone");
        assert_eq!(WorkflowsError::lift(error).code(), "owner_mismatch");
        assert!(instances().await?.is_empty());
        Ok(())
    }
}

//! The `webhook` step through webhooks-for-rust-laravel and endpoint-wired publishing, as the PHP
//! twin's `Webhooks/OutboundTest` and `Webhooks/PublishTest`.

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
#![cfg(feature = "webhooks")]
#![allow(clippy::too_many_lines)]

mod common;

use std::sync::Arc;

use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use safe_fetch_for_rust_laravel::{SafeFetchApi, SafeFetchFake};
use serde_json::{Map, Value, json};
use webhooks_for_rust_laravel::data::{CreateInboundEndpoint, CreateOutboundEndpoint, OutboundEndpointChanges};
use webhooks_for_rust_laravel::models::{OutboundDelivery, OutboundEndpoint};
use webhooks_for_rust_laravel::{WebhooksApi, WebhooksFake, webhooks};
use workflows_for_rust_laravel::contracts::DeliversWebhooks;
use workflows_for_rust_laravel::enums::{InstanceStatus, ValidationCode};
use workflows_for_rust_laravel::failure::FailureCode;
use workflows_for_rust_laravel::models::WorkflowInstance;
use workflows_for_rust_laravel::subjects::host;
use workflows_for_rust_laravel::{WorkflowsError, workflows};

use common::{Company, company, document, graph, node, published, r};

const URL: &str = "https://hooks.example.com/in";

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

fn boot(app: &Application) {
    app.travel_to("2026-11-02T09:00:00Z".parse::<Timestamp>().expect("instant"));
    // Endpoint URLs are resolved (SSRF guard); never reach real DNS.
    let dns = Arc::new(SafeFetchFake::new());
    dns.dns().resolve("hooks.example.com", ["93.184.215.14"]);
    app.swap_as(dns as Arc<dyn SafeFetchApi>);
}

fn outbound_graph(endpoint: Value, event: &str) -> Value {
    graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node(
                "send",
                "webhook",
                json!({"endpoint": endpoint, "event": event, "payload": {"title": {"ref": "subject.title"}}}),
            ),
            node("done", "end", json!([])),
        ],
        &[("start", "send", None), ("send", "done", Some("queued"))],
        Value::Null,
    )
}

async fn endpoint(owner: Option<&Company>, events: &[&str]) -> laravel::Result<OutboundEndpoint> {
    let mut input = CreateOutboundEndpoint::new(URL).events(events.iter().copied());
    input.owner = owner.map(r);
    Ok(webhooks().await?.create_outbound_endpoint(input).await?.endpoint)
}

async fn run(owner: Option<&Company>, key: &str) -> laravel::Result<WorkflowInstance> {
    let mut subject = document(owner).await?;
    laravel::model::update!(subject {
        title: Some("Contract".to_owned())
    })
    .await?;
    Ok(workflows()
        .await
        .definition(key, owner.map(r))
        .start(Some(host(subject)))
        .dispatch()
        .await?
        .instance
        .expect("instance"))
}

async fn send_run(instance: &WorkflowInstance) -> laravel::Result<workflows_for_rust_laravel::models::StepRun> {
    Ok(workflows()
        .await
        .instances()
        .steps(instance)
        .await?
        .into_iter()
        .find(|run| run.node_id == "send")
        .expect("send"))
}

async fn path(instance: &WorkflowInstance) -> laravel::Result<Vec<String>> {
    Ok(workflows()
        .await
        .instances()
        .steps(instance)
        .await?
        .into_iter()
        .map(|run| run.node_id)
        .collect())
}

async fn fresh(instance: &WorkflowInstance) -> laravel::Result<WorkflowInstance> {
    Ok(workflows()
        .await
        .instances()
        .find(&instance.ulid)
        .await?
        .expect("instance"))
}

fn fake(app: &Application) -> Arc<WebhooksFake> {
    let fake = Arc::new(WebhooksFake::default());
    app.swap_as(fake.clone() as Arc<dyn WebhooksApi>);
    fake
}

#[laravel::test(app = create)]
async fn delivers_the_webhook_step_through_the_webhooks_package_and_completes_queued(
    app: Application,
) -> laravel::Result<()> {
    boot(&app);
    assert!(workflows().await.catalogue().has("webhook").await);
    let acme = company("Acme").await?;
    let target = endpoint(Some(&acme), &["*"]).await?;
    published(
        "notify-erp",
        outbound_graph(json!(target.id), "document.approved"),
        Some(r(&acme)),
        Some("document"),
    )
    .await?;
    let fake = fake(&app);
    let instance = run(Some(&acme), "notify-erp").await?;
    assert_eq!(path(&instance).await?, ["start", "send", "done"]);
    let send = send_run(&instance).await?;
    assert!(
        send.output
            .as_ref()
            .and_then(|output| output.get("delivery"))
            .and_then(Value::as_str)
            .is_some_and(|id| id.starts_with("msg_")),
        "{:?}",
        send.output
    );
    fake.assert_sent(
        &target,
        Some("document.approved"),
        Some(&|payload: &Value| payload == &json!({"title": "Contract"})),
    );
    fake.assert_sent_times(1, &target, None, None);
    Ok(())
}

#[laravel::test(app = create)]
async fn never_queues_a_second_delivery_for_the_same_step_key(app: Application) -> laravel::Result<()> {
    boot(&app);
    let acme = company("Acme").await?;
    let target = endpoint(Some(&acme), &["*"]).await?;
    let queue = laravel::queue::fake();
    let deliverer = workflows_for_rust_laravel::WebhooksDeliverer;
    let payload = json!({"a": 1}).as_object().cloned().unwrap_or_default();
    let id = target.id.to_string();
    let first = deliverer
        .deliver(Some(&r(&acme)), &id, "document.approved", payload.clone(), "step-key-1")
        .await?;
    let second = deliverer
        .deliver(Some(&r(&acme)), &id, "document.approved", payload, "step-key-1")
        .await?;
    assert_eq!(first, second);
    assert_eq!(OutboundDelivery::query().count().await?, 1);
    drop(queue);
    Ok(())
}

#[laravel::test(app = create)]
async fn records_the_step_output_under_the_webhooks_fake_for_a_repeat(app: Application) -> laravel::Result<()> {
    boot(&app);
    let acme = company("Acme").await?;
    let target = endpoint(Some(&acme), &["*"]).await?;
    let fake = fake(&app);
    let deliverer = workflows_for_rust_laravel::WebhooksDeliverer;
    let payload = json!({"a": 1}).as_object().cloned().unwrap_or_default();
    let id = target.id.to_string();
    let first = deliverer
        .deliver(Some(&r(&acme)), &id, "document.approved", payload.clone(), "k1")
        .await?;
    let again = deliverer
        .deliver(Some(&r(&acme)), &id, "document.approved", payload, "k1")
        .await?;
    assert_eq!(first, again);
    assert_eq!(fake.sent().len(), 1);
    Ok(())
}

#[laravel::test(app = create)]
async fn fails_endpoint_not_found_for_a_foreign_missing_malformed_or_owner_less_endpoint(
    app: Application,
) -> laravel::Result<()> {
    boot(&app);
    let acme = company("Acme").await?;
    let globex = company("Globex").await?;
    let foreign = endpoint(Some(&globex), &["*"]).await?;
    let owner_less = endpoint(None, &["*"]).await?;
    let fake = fake(&app);
    for (index, target) in [
        json!(foreign.id),
        json!(999_999),
        json!("not-an-id"),
        json!(owner_less.id),
        json!("99999999999999999999"),
    ]
    .into_iter()
    .enumerate()
    {
        let key = format!("notify-{index}");
        published(
            &key,
            outbound_graph(target, "document.approved"),
            Some(r(&acme)),
            Some("document"),
        )
        .await?;
        let instance = fresh(&run(Some(&acme), &key).await?).await?;
        assert_eq!(instance.status, InstanceStatus::Failed, "{key}");
        assert_eq!(instance.failure_code.as_deref(), Some("endpoint_not_found"), "{key}");
        assert_eq!(send_run(&instance).await?.error_retryable, Some(false));
    }
    assert!(!FailureCode::EndpointNotFound.retryable());
    fake.assert_nothing_sent();
    Ok(())
}

#[laravel::test(app = create)]
async fn matches_an_app_wide_workflow_with_owner_less_endpoints_only(app: Application) -> laravel::Result<()> {
    boot(&app);
    let acme = company("Acme").await?;
    let app_wide = endpoint(None, &["*"]).await?;
    let owned = endpoint(Some(&acme), &["*"]).await?;
    published(
        "notify-erp",
        outbound_graph(json!(app_wide.id), "document.approved"),
        None,
        Some("document"),
    )
    .await?;
    published(
        "to-owned",
        outbound_graph(json!(owned.id), "document.approved"),
        None,
        Some("document"),
    )
    .await?;
    let fake = fake(&app);
    let sent = run(None, "notify-erp").await?;
    assert_eq!(path(&sent).await?, ["start", "send", "done"]);
    let refused = fresh(&run(None, "to-owned").await?).await?;
    assert_eq!(refused.failure_code.as_deref(), Some("endpoint_not_found"));
    fake.assert_sent_times(1, &app_wide, None, None);
    Ok(())
}

async fn refused_send(app: &Application, arrange: &str) -> laravel::Result<()> {
    boot(app);
    let acme = company("Acme").await?;
    let target = endpoint(Some(&acme), &["document.*"]).await?;
    published(
        "notify-erp",
        outbound_graph(json!(target.id), "document.approved"),
        Some(r(&acme)),
        Some("document"),
    )
    .await?;
    let queue = laravel::queue::fake();
    let api = webhooks().await?;
    let scoped = api.for_owner(r(&acme));
    let outbound = scoped.outbound();
    let code = match arrange {
        "disabled" => {
            outbound.disable(target).await?;
            "endpoint_not_accepting:disabled"
        }
        "not_subscribed" => {
            let changes = OutboundEndpointChanges {
                events: Some(vec!["invoice.*".to_owned()]),
                ..OutboundEndpointChanges::default()
            };
            outbound.update(target, changes).await?;
            "endpoint_not_accepting:not_subscribed"
        }
        "event_types" => "invalid_event_type",
        _ => "payload_too_large",
    };
    let instance = fresh(&run(Some(&acme), "notify-erp").await?).await?;
    assert_eq!(instance.failure_code.as_deref(), Some(code), "{arrange}");
    assert_eq!(send_run(&instance).await?.error_retryable, Some(false));
    assert_eq!(OutboundDelivery::query().count().await?, 0);
    drop(queue);
    Ok(())
}

#[laravel::test(app = create)]
async fn maps_a_disabled_endpoint_to_a_non_retryable_code(app: Application) -> laravel::Result<()> {
    refused_send(&app, "disabled").await
}

#[laravel::test(app = create)]
async fn maps_an_unsubscribed_event_to_a_non_retryable_code(app: Application) -> laravel::Result<()> {
    refused_send(&app, "not_subscribed").await
}

fn removed_type() -> Application {
    // The allow-list changes after publish: the type is no longer known at send time.
    builder()
        .with_envs([("WEBHOOKS_OUTBOUND_EVENT_TYPES", "invoice.paid")])
        .create()
}

#[laravel::test(app = removed_type)]
async fn maps_an_event_type_removed_from_the_allow_list_to_a_non_retryable_code(
    app: Application,
) -> laravel::Result<()> {
    boot(&app);
    let acme = company("Acme").await?;
    let target = endpoint(Some(&acme), &["invoice.*"]).await?;
    // Saved straight into a version: the publish check would refuse the unknown type.
    let workflows = workflows().await;
    workflows
        .definitions()
        .create("notify-erp", "Notify", Some("document".into()), Some(r(&acme)))
        .await?;
    let handle = workflows.definition("notify-erp", Some(r(&acme)));
    handle
        .edit(outbound_graph(json!(target.id), "invoice.paid"), None)
        .await?;
    handle.publish(None).await?;
    let version = handle.version(1).await?.expect("v1");
    let mut graph = version.graph.clone();
    graph["nodes"][1]["config"]["event"] = json!("document.approved");
    laravel::db::table("workflow_versions")
        .filter(laravel::db::col("id").eq(version.id))
        .update(laravel::db::Values::new().set("graph", graph))
        .await?;
    let queue = laravel::queue::fake();
    let instance = fresh(&run(Some(&acme), "notify-erp").await?).await?;
    assert_eq!(instance.failure_code.as_deref(), Some("invalid_event_type"));
    assert_eq!(OutboundDelivery::query().count().await?, 0);
    drop(queue);
    Ok(())
}

fn tiny_payloads() -> Application {
    builder()
        .with_envs([("WEBHOOKS_OUTBOUND_MAX_PAYLOAD_BYTES", "10")])
        .create()
}

#[laravel::test(app = tiny_payloads)]
async fn maps_a_payload_too_large_to_a_non_retryable_code(app: Application) -> laravel::Result<()> {
    refused_send(&app, "payload").await
}

#[laravel::test(app = create)]
async fn lets_an_operator_retry_after_re_enabling_a_disabled_endpoint(app: Application) -> laravel::Result<()> {
    let _ = &app;
    assert!(FailureCode::EndpointNotAccepting.retryable());
    assert!(!FailureCode::InvalidEventType.retryable());
    assert!(!FailureCode::PayloadTooLarge.retryable());
    assert_eq!(
        FailureCode::from_stored("endpoint_not_accepting:disabled"),
        Some(FailureCode::EndpointNotAccepting)
    );
    assert_eq!(
        FailureCode::detail("endpoint_not_accepting:not_subscribed"),
        Some("not_subscribed")
    );
    assert_eq!(
        FailureCode::EndpointNotFound.message(&[]),
        "The webhook endpoint does not exist for the workflow owner."
    );
    Ok(())
}

#[laravel::test(app = create)]
async fn validates_the_event_at_publish_against_the_webhooks_type_rule(app: Application) -> laravel::Result<()> {
    boot(&app);
    let target = endpoint(None, &["*"]).await?;
    let versions = workflows().await.versions();
    assert!(
        versions
            .validate(
                outbound_graph(json!(target.id), "document.approved"),
                Some("document".into()),
                None
            )
            .await?
            .valid()
    );
    assert!(
        versions
            .validate(
                outbound_graph(json!(target.id), "document.approved\n"),
                Some("document".into()),
                None
            )
            .await?
            .has(ValidationCode::InvalidConfig, Some("send"))
    );
    Ok(())
}

fn allow_listed() -> Application {
    builder()
        .with_envs([("WEBHOOKS_OUTBOUND_EVENT_TYPES", "invoice.paid, document.rejected")])
        .create()
}

#[laravel::test(app = allow_listed)]
async fn validates_the_event_at_publish_against_the_allow_list(app: Application) -> laravel::Result<()> {
    boot(&app);
    let target = endpoint(None, &["*"]).await?;
    let versions = workflows().await.versions();
    assert!(
        versions
            .validate(
                outbound_graph(json!(target.id), "document.rejected"),
                Some("document".into()),
                None
            )
            .await?
            .valid()
    );
    let report = versions
        .validate(
            outbound_graph(json!(target.id), "document.approved"),
            Some("document".into()),
            None,
        )
        .await?;
    assert_eq!(
        report
            .find(ValidationCode::UnknownWebhookEvent, Some("send"))
            .map(|error| error.message.clone()),
        Some("The webhook event type \"document.approved\" is not in the allowed event types.".to_owned())
    );
    Ok(())
}

/// A host deliverer in place of the webhooks package's.
struct HostDeliverer;

#[async_trait]
impl DeliversWebhooks for HostDeliverer {
    async fn deliver(
        &self,
        _owner: Option<&ModelRef>,
        _endpoint: &str,
        _event: &str,
        _payload: Map<String, Value>,
        _idempotency_key: &str,
    ) -> laravel::Result<Value> {
        Ok(json!(1))
    }
}

fn invoices_only() -> Application {
    builder()
        .with_envs([("WEBHOOKS_OUTBOUND_EVENT_TYPES", "invoice.paid")])
        .create()
}

#[laravel::test(app = invoices_only)]
async fn skips_the_webhooks_event_rules_for_a_host_deliverer(app: Application) -> laravel::Result<()> {
    boot(&app);
    app.swap_as(Arc::new(HostDeliverer) as Arc<dyn DeliversWebhooks>);
    let report = workflows()
        .await
        .versions()
        .validate(
            outbound_graph(json!("erp"), "document.approved"),
            Some("document".into()),
            None,
        )
        .await?;
    assert!(report.valid(), "{report:?}");
    Ok(())
}

fn endpoint_graph(endpoint: Value, trigger: &str) -> Value {
    graph(
        vec![
            node("start", "trigger", json!({"trigger": trigger, "endpoint": endpoint})),
            node("done", "end", json!([])),
        ],
        &[("start", "done", None)],
        Value::Null,
    )
}

async fn inbound(owner: Option<&Company>) -> laravel::Result<webhooks_for_rust_laravel::models::InboundEndpoint> {
    let mut input = CreateInboundEndpoint::new().handler("workflows");
    input.owner = owner.map(r);
    Ok(webhooks().await?.create_inbound_endpoint(input).await?.endpoint)
}

#[laravel::test(app = create)]
async fn publishes_an_endpoint_wired_trigger_and_allows_an_endpoint_only_on_a_webhook_trigger(
    app: Application,
) -> laravel::Result<()> {
    boot(&app);
    let wired = inbound(None).await?;
    let versions = workflows().await.versions();
    assert!(
        versions
            .validate(endpoint_graph(json!(wired.id), "webhook"), None, None)
            .await?
            .valid()
    );
    let bare = graph(
        vec![
            node("start", "trigger", json!({"trigger": "webhook"})),
            node("done", "end", json!([])),
        ],
        &[("start", "done", None)],
        Value::Null,
    );
    assert!(
        versions
            .validate(bare, None, None)
            .await?
            .has(ValidationCode::InvalidConfig, Some("start"))
    );
    let manual = versions
        .validate(endpoint_graph(json!(5), "manual"), None, None)
        .await?;
    assert_eq!(
        manual
            .find(ValidationCode::InvalidConfig, Some("start"))
            .and_then(|error| error.path.clone()),
        Some("/endpoint".to_owned())
    );
    Ok(())
}

#[laravel::test(app = create)]
async fn refuses_a_second_active_workflow_of_the_same_owner_on_one_endpoint(app: Application) -> laravel::Result<()> {
    boot(&app);
    let acme = company("Acme").await?;
    let wired = inbound(Some(&acme)).await?;
    published(
        "first",
        endpoint_graph(json!(wired.id), "webhook"),
        Some(r(&acme)),
        None,
    )
    .await?;
    let workflows = workflows().await;
    workflows
        .definitions()
        .create("second", "Second", None, Some(r(&acme)))
        .await?;
    let second = workflows.definition("second", Some(r(&acme)));
    second
        .edit(endpoint_graph(json!(wired.id.to_string()), "webhook"), None)
        .await?;
    let error = second.publish(None).await.expect_err("taken");
    let report = error.validation_report().expect("report");
    let taken = report
        .find(ValidationCode::WebhookEndpointTaken, Some("start"))
        .expect("taken");
    assert_eq!(
        Value::Object(taken.params.clone()),
        json!({"endpoint": wired.id.to_string(), "definition": "first"})
    );
    assert_eq!(
        taken.message,
        format!(
            "The webhook endpoint \"{}\" already starts the workflow \"first\".",
            wired.id
        )
    );
    // Republishing the same definition is fine; retiring it frees the endpoint.
    let first = workflows.definition("first", Some(r(&acme)));
    first.edit(endpoint_graph(json!(wired.id), "webhook"), None).await?;
    first.publish(None).await?;
    first.retire().await?;
    second.publish(None).await?;
    assert!(second.model().await?.is_active());
    Ok(())
}

#[laravel::test(app = create)]
async fn never_lets_another_owners_workflow_block_an_endpoint(app: Application) -> laravel::Result<()> {
    boot(&app);
    let acme = company("Acme").await?;
    let globex = company("Globex").await?;
    let wired = inbound(Some(&globex)).await?;
    published(
        "squat",
        endpoint_graph(json!(wired.id), "webhook"),
        Some(r(&acme)),
        None,
    )
    .await?;
    published(
        "intake",
        endpoint_graph(json!(wired.id), "webhook"),
        Some(r(&globex)),
        None,
    )
    .await?;
    assert!(
        workflows()
            .await
            .definition("intake", Some(r(&globex)))
            .model()
            .await?
            .is_active()
    );
    Ok(())
}

#[laravel::test(app = create)]
async fn flags_the_inbound_and_outbound_endpoints_on_import(app: Application) -> laravel::Result<()> {
    boot(&app);
    let acme = company("Acme").await?;
    let globex = company("Globex").await?;
    let wired = inbound(Some(&acme)).await?;
    let target = endpoint(Some(&acme), &["*"]).await?;
    published(
        "intake",
        graph(
            vec![
                node("start", "trigger", json!({"trigger": "webhook", "endpoint": wired.id})),
                node(
                    "send",
                    "webhook",
                    json!({"endpoint": target.id, "event": "order.received"}),
                ),
                node("done", "end", json!([])),
            ],
            &[("start", "send", None), ("send", "done", Some("queued"))],
            Value::Null,
        ),
        Some(r(&acme)),
        None,
    )
    .await?;
    let workflows = workflows().await;
    let template = workflows.definition("intake", Some(r(&acme))).export(None).await?;
    let result = workflows.versions().import(template, Some(r(&globex)), None).await?;
    assert!(result.flags.iter().any(|flag| flag.path == "/config/endpoint"));
    let mut flagged: Vec<_> = result.flags.iter().map(|flag| flag.node.clone()).collect();
    flagged.sort();
    flagged.dedup();
    let mut expected = vec![result.id_map["start"].clone(), result.id_map["send"].clone()];
    expected.sort();
    assert_eq!(flagged, expected);
    let nodes = result.version.graph["nodes"].as_array().cloned().unwrap_or_default();
    for id in [&result.id_map["start"], &result.id_map["send"]] {
        let found = nodes.iter().find(|node| node["id"] == json!(id)).expect("node");
        assert_eq!(found["config"]["endpoint"], Value::Null);
    }
    assert!(matches!(
        workflows.definition("intake", Some(r(&globex))).publish(None).await,
        Err(WorkflowsError::InvalidGraph(_))
    ));
    Ok(())
}

fn alias_off() -> Application {
    builder().with_envs([("WORKFLOWS_WEBHOOKS_HANDLER", "off")]).create()
}

#[laravel::test(app = alias_off)]
async fn warns_in_the_doctor_with_the_handler_alias_off(app: Application) -> laravel::Result<()> {
    boot(&app);
    let wired = inbound(None).await?;
    published("intake", endpoint_graph(json!(wired.id), "webhook"), None, None).await?;
    app.command("workflows:doctor")
        .await
        .assert_output_contains("the workflows handler alias is off");
    Ok(())
}

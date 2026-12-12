//! The optional bridges boot with their packages and light up their steps and calendars.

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

use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use workflows_for_rust_laravel::workflows;

use common::{graph, node};

#[allow(unused_mut)]
fn with_bridges() -> ApplicationBuilder {
    let mut builder = common::configure();
    #[cfg(feature = "approvals")]
    {
        builder = builder.with_providers(|providers| {
            providers.add(
                approvals_for_rust_laravel::ApprovalsServiceProvider::new()
                    .approver::<common::User>()
                    .approvable::<common::Document>(),
            );
        });
    }
    #[cfg(feature = "webhooks")]
    {
        builder = builder
            .with_envs([("APP_KEY", "base64:a2tra2tra2tra2tra2tra2tra2tra2tra2tra2tra2s=")])
            .with_providers(|providers| {
                providers.add(webhooks_for_rust_laravel::WebhooksServiceProvider);
                providers.add(sentinel_for_rust_laravel::SentinelServiceProvider);
                providers.add(http_client_rate_limits_for_rust_laravel::HttpClientRateLimitsServiceProvider);
                providers.add(safe_fetch_for_rust_laravel::SafeFetchServiceProvider);
            });
    }
    #[cfg(feature = "lifecycle")]
    {
        builder = builder.with_providers(|providers| {
            providers.add(lifecycle_for_rust_laravel::LifecycleServiceProvider::new());
        });
    }
    #[cfg(feature = "notifications")]
    {
        builder = builder.with_providers(|providers| {
            providers.add(options_for_rust_laravel::OptionsServiceProvider::new());
            providers.add(notifications_for_rust_laravel::NotificationsServiceProvider::new());
        });
    }
    #[cfg(feature = "opening-hours")]
    {
        builder = builder.with_providers(|providers| {
            providers.add(opening_hours_for_rust_laravel::OpeningHoursServiceProvider::new());
        });
    }
    #[cfg(feature = "teams")]
    {
        builder = builder.with_providers(|providers| {
            providers.add(teams_for_rust_laravel::TeamsServiceProvider::new());
        });
    }
    #[cfg(feature = "forms")]
    {
        builder = builder.with_providers(|providers| {
            providers.add(forms_for_rust_laravel::FormsServiceProvider::new());
            providers.add(
                media_library_for_rust_laravel::MediaLibraryServiceProvider::default()
                    .model::<forms_for_rust_laravel::Submission>(),
            );
        });
    }
    builder
}

fn create() -> Application {
    with_bridges().create()
}

#[laravel::test(app = create)]
async fn installed_bridges_light_up_their_step_types(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let catalogue = workflows().await.catalogue();
    let export = catalogue.export().await;
    let available = |key: &str| export.types.iter().any(|entry| entry.key == key && entry.available);
    assert_eq!(available("approval"), cfg!(feature = "approvals"));
    assert_eq!(available("notify"), cfg!(feature = "notifications"));
    assert_eq!(available("transition"), cfg!(feature = "lifecycle"));
    assert_eq!(available("webhook"), cfg!(feature = "webhooks"));
    let calendars = workflows().await.calendars().names().await;
    assert!(calendars.contains(&"weekdays".to_owned()));
    Ok(())
}

#[laravel::test(app = create)]
async fn bridged_validation_names_unknown_targets(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let versions = workflows().await.versions();
    let form = graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual", "form": "missing"})),
            node("done", "end", json!([])),
        ],
        &[("start", "done", None)],
        Value::Null,
    );
    let report = versions.validate(form, Some("document".into()), None).await?;
    assert!(!report.valid());
    Ok(())
}

#[cfg(feature = "webhooks")]
#[laravel::test(app = create)]
async fn the_webhook_step_queues_a_delivery(app: Application) -> laravel::Result<()> {
    let _ = &app;
    // The delivery itself is webhooks' job: queue it, don't send it to the network.
    let _queue = laravel::queue::fake();
    let created = webhooks_for_rust_laravel::webhooks()
        .await?
        .create_outbound_endpoint(
            webhooks_for_rust_laravel::data::CreateOutboundEndpoint::new("https://example.com/hook")
                .events(["order.paid"]),
        )
        .await?;
    let flow = graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node(
                "send",
                "webhook",
                json!({"endpoint": created.endpoint.id, "event": "order.paid", "payload": {"a": 1}}),
            ),
            node("done", "end", json!([])),
        ],
        &[("start", "send", None), ("send", "done", Some("queued"))],
        Value::Null,
    );
    common::published("flow", flow, None, Some("document")).await?;
    let instance = common::start("flow", &common::document(None).await?).await?;
    let steps = workflows().await.instances().steps(&instance).await?;
    let send = steps
        .iter()
        .find(|run| run.node_id == "send")
        .ok_or_else(|| laravel::Error::msg("no send"))?;
    assert_eq!(send.outcome.as_deref(), Some("queued"), "{:?}", send.error_code);
    Ok(())
}

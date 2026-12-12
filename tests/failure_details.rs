//! Failure details, as the PHP twin's `Feature/FailureDetailsTest`: kept on the attempt, the
//! instance, the read API and the events; capped, redacted, repaired and refused when not JSON.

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
#![allow(clippy::too_many_lines)]

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use laravel::event;
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use serde_json::{Map, Value, json};
use workflows_for_rust_laravel::enums::InstanceStatus;
use workflows_for_rust_laravel::events::{InstanceFailed, StepFailed};
use workflows_for_rust_laravel::failure::{is_secret, normalise_details};
use workflows_for_rust_laravel::models::WorkflowInstance;
use workflows_for_rust_laravel::steps::{StepContext, StepError, StepResult};
use workflows_for_rust_laravel::testing::{FakedSteps, Scripted, assert_failed_with, travel_and_wake};
use workflows_for_rust_laravel::{WorkflowsError, resources, workflows};

use common::{company, document, graph, node, published, r, user};

fn freeze(app: &Application) {
    app.travel_to("2026-11-04T10:00:00Z".parse::<Timestamp>().expect("instant"));
}

fn agent_run() -> Map<String, Value> {
    json!({"run_id": "01JD9Z3Q4M7X2K8N5P6R0S1T2V", "stop_reason": "max_turns", "usage": {"input_tokens": 1200, "output_tokens": 80}})
        .as_object()
        .cloned()
        .unwrap_or_default()
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn agent_graph() -> Value {
    graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node("agent", "acme.spy", json!([])),
            node("done", "end", json!([])),
        ],
        &[("start", "agent", None), ("agent", "done", None)],
        Value::Null,
    )
}

async fn agent_flow() -> laravel::Result<WorkflowInstance> {
    published("agent", agent_graph(), None, Some("document")).await?;
    let by = user("Ada").await?;
    workflows()
        .await
        .definition("agent", None)
        .start(Some(workflows_for_rust_laravel::subjects::host(document(None).await?)))
        .by(Some(r(&by)))
        .dispatch()
        .await?
        .instance
        .ok_or_else(|| laravel::Error::msg("not started"))
}

async fn fresh(instance: &WorkflowInstance) -> laravel::Result<WorkflowInstance> {
    workflows()
        .await
        .instances()
        .find(&instance.ulid)
        .await?
        .ok_or_else(|| laravel::Error::msg("gone"))
}

async fn script(steps: &mut FakedSteps, script: Scripted) -> laravel::Result<()> {
    steps.fake("acme.spy", script, None).await?;
    Ok(())
}

#[laravel::test(app = common::create)]
async fn keeps_a_returned_failures_details_everywhere(app: Application) -> laravel::Result<()> {
    keeps_details(&app, true).await
}

#[laravel::test(app = common::create)]
async fn keeps_a_thrown_failures_details_everywhere(app: Application) -> laravel::Result<()> {
    keeps_details(&app, false).await
}

async fn keeps_details(app: &Application, returned: bool) -> laravel::Result<()> {
    freeze(app);
    let events = event::fake().only::<StepFailed>().only::<InstanceFailed>();
    let mut steps = FakedSteps::new();
    script(
        &mut steps,
        Scripted::With(Arc::new(move |_: &StepContext| {
            if returned {
                Ok(StepResult::fail(
                    "agent_run_failed",
                    "The agent stopped.",
                    Some(agent_run()),
                )?)
            } else {
                Err(StepError::failed("agent_run_failed", "The agent stopped.").with_details(agent_run())?)
            }
        })),
    )
    .await?;
    let instance = fresh(&agent_flow().await?).await?;
    assert_failed_with(&instance, "agent_run_failed", Some(&agent_run())).await;
    assert_eq!(instance.details(), Some(agent_run()));
    let workflows = workflows().await;
    let run = workflows
        .instances()
        .steps(&instance)
        .await?
        .into_iter()
        .find(|run| run.node_id == "agent")
        .expect("agent run");
    assert_eq!(run.details(), Some(agent_run()));
    let detail = workflows.instances().detail(instance.clone()).await?;
    let rendered = resources::instance(&instance, Some(&detail)).await?;
    assert_eq!(
        rendered["failure"],
        json!({"code": "agent_run_failed", "message": "The agent stopped.", "node": "agent", "details": agent_run()})
    );
    assert_eq!(
        rendered["steps"][1]["error"],
        json!({"code": "agent_run_failed", "message": "The agent stopped.", "retryable": false, "details": agent_run()})
    );
    assert_eq!(
        resources::step_run(&run)["error"]["details"],
        Value::Object(agent_run())
    );
    events.assert_dispatched_where::<StepFailed>(|event| event.details == Some(agent_run()) && !event.will_retry);
    events.assert_dispatched_where::<InstanceFailed>(|event| {
        event.details == Some(agent_run()) && event.code == "agent_run_failed"
    });
    steps.restore();
    Ok(())
}

fn retry_three() -> Application {
    common::create_with(&[("WORKFLOWS_RETRY_JITTER", "0")])
}

#[laravel::test(app = retry_three)]
async fn keeps_the_details_of_each_retryable_attempt_and_the_last_one_on_the_instance(
    app: Application,
) -> laravel::Result<()> {
    freeze(&app);
    let events = event::fake().only::<StepFailed>().only::<InstanceFailed>();
    let attempt = Arc::new(AtomicUsize::new(0));
    let mut steps = FakedSteps::new();
    let counter = Arc::clone(&attempt);
    script(
        &mut steps,
        Scripted::With(Arc::new(move |_: &StepContext| {
            let n = counter.fetch_add(1, Ordering::SeqCst) + 1;
            Err(
                StepError::retryable("agent_busy", "The agent is busy.", None).with_details(object(
                    json!({"run_id": format!("run-{n}"), "stop_reason": "rate_limited"}),
                ))?,
            )
        })),
    )
    .await?;
    let instance = agent_flow().await?;
    let running = fresh(&instance).await?;
    assert_eq!(running.status, InstanceStatus::Running);
    assert!(running.details().is_none());
    travel_and_wake(&app, 5.minutes()).await?;
    travel_and_wake(&app, 15.minutes()).await?;
    let last = object(json!({"run_id": "run-3", "stop_reason": "rate_limited"}));
    assert_failed_with(&instance, "agent_busy", Some(&last)).await;
    let runs: Vec<_> = workflows()
        .await
        .instances()
        .steps(&instance)
        .await?
        .into_iter()
        .filter(|run| run.node_id == "agent")
        .map(|run| run.details())
        .collect();
    assert_eq!(
        runs,
        (1..=3)
            .map(|n| Some(object(
                json!({"run_id": format!("run-{n}"), "stop_reason": "rate_limited"})
            )))
            .collect::<Vec<_>>()
    );
    events.assert_dispatched_where::<StepFailed>(|event| event.will_retry);
    events.assert_dispatched_where::<InstanceFailed>(|event| event.details == Some(last.clone()));
    steps.restore();
    Ok(())
}

#[laravel::test(app = common::create)]
async fn leaves_a_failure_without_details_null_everywhere(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let events = event::fake().only::<StepFailed>().only::<InstanceFailed>();
    published(
        "flow",
        graph(
            vec![
                node("start", "trigger", json!({"trigger": "manual"})),
                node("spy", "acme.spy", json!({"mode": "fail"})),
                node("done", "end", json!([])),
            ],
            &[("start", "spy", None), ("spy", "done", None)],
            Value::Null,
        ),
        None,
        Some("document"),
    )
    .await?;
    let instance = fresh(&common::start("flow", &document(None).await?).await?).await?;
    assert_failed_with(&instance, "refused", None).await;
    assert!(instance.details().is_none());
    assert!(instance.failure_details.is_none());
    let workflows = workflows().await;
    let run = workflows
        .instances()
        .steps(&instance)
        .await?
        .into_iter()
        .find(|run| run.node_id == "spy")
        .expect("spy");
    assert!(run.error_details.is_none());
    let detail = workflows.instances().detail(instance.clone()).await?;
    let rendered = resources::instance(&instance, Some(&detail)).await?;
    assert_eq!(
        rendered["failure"],
        json!({"code": "refused", "message": "Refused.", "node": "spy", "details": null})
    );
    assert_eq!(
        rendered["steps"][1]["error"],
        json!({"code": "refused", "message": "Refused.", "retryable": false, "details": null})
    );
    events.assert_dispatched_where::<StepFailed>(|event| event.details.is_none());
    events.assert_dispatched_where::<InstanceFailed>(|event| event.details.is_none());
    Ok(())
}

#[test]
fn treats_empty_details_as_no_details_and_redacts_secrets() {
    assert!(normalise_details(Some(Map::new())).expect("empty").is_none());
    assert!(normalise_details(None).expect("none").is_none());
    let redacted = normalise_details(Some(object(json!({
        "run_id": "r1",
        "api_key": "sk-live-1",
        "request": {"headers": {"Authorization": "Bearer abc", "X-Api-Key": "k", "accept": "json"}, "cookies": {"a": "b"}},
        "attempts": [{"accessToken": "t1", "status": 401}, {"refresh_token": "t2", "status": 401}],
        "usage": {"input_tokens": 10, "token_count": 11, "max_tokens": 12},
        "password": {"nested": "gone"},
    }))))
    .expect("valid")
    .expect("some");
    assert_eq!(
        Value::Object(redacted),
        json!({
            "run_id": "r1",
            "api_key": "[redacted]",
            "request": {"headers": {"Authorization": "[redacted]", "X-Api-Key": "[redacted]", "accept": "json"}, "cookies": "[redacted]"},
            "attempts": [{"accessToken": "[redacted]", "status": 401}, {"refresh_token": "[redacted]", "status": 401}],
            "usage": {"input_tokens": 10, "token_count": 11, "max_tokens": 12},
            "password": "[redacted]",
        })
    );
    let mut deep = json!({"leaf": true});
    for _ in 0..32 {
        deep = json!({"level": deep});
    }
    assert!(matches!(
        normalise_details(Some(object(deep))),
        Err(WorkflowsError::InvalidFailureDetails { .. })
    ));
}

#[test]
fn names_a_key_a_secret_by_its_words() {
    let secrets = [
        "password",
        "db_password",
        "passwd",
        "client_secret",
        "clientSecret",
        "credentials",
        "Set-Cookie",
        "authorization",
        "token",
        "access_token",
        "ACCESS_TOKEN",
        "idToken",
        "api_key",
        "apiKey",
        "APIKEY",
        "x-api-key",
        "private_key",
        "secretKey",
        "basic_auth",
        "session_id",
        "otp",
        "dsn",
    ];
    let plain = [
        "run_id",
        "stop_reason",
        "input_tokens",
        "tokens",
        "token_count",
        "key",
        "cache_key",
        "idempotency_key",
        "author",
        "authored_by",
        "model",
        "agent_id",
        "",
        "---",
    ];
    let wrong: Vec<_> = secrets
        .iter()
        .filter(|key| !is_secret(key))
        .chain(plain.iter().filter(|key| is_secret(key)))
        .collect();
    assert!(wrong.is_empty(), "misjudged: {wrong:?}");
}

fn capped() -> Application {
    common::create_with(&[("WORKFLOWS_FAILURE_DETAILS_MAX_BYTES", "256")])
}

#[laravel::test(app = capped)]
async fn truncates_oversized_details_to_a_marker_at_runtime(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let details = object(json!({"run_id": "r1", "transcript": "a".repeat(400)}));
    let bytes = serde_json::to_string(&details).unwrap_or_default().len();
    let mut steps = FakedSteps::new();
    let returned = details.clone();
    script(
        &mut steps,
        Scripted::With(Arc::new(move |_: &StepContext| {
            Ok(StepResult::fail(
                "agent_run_failed",
                "The agent stopped.",
                Some(returned.clone()),
            )?)
        })),
    )
    .await?;
    let instance = agent_flow().await?;
    assert_failed_with(
        &instance,
        "agent_run_failed",
        Some(&object(json!({"truncated": true, "bytes": bytes}))),
    )
    .await;
    steps.restore();
    Ok(())
}

#[laravel::test(app = common::create)]
async fn repairs_and_clears_details_on_a_retry(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let attempt = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&attempt);
    let mut steps = FakedSteps::new();
    script(
        &mut steps,
        Scripted::With(Arc::new(move |_: &StepContext| {
            if counter.fetch_add(1, Ordering::SeqCst) == 0 {
                Ok(StepResult::fail(
                    "agent_run_failed",
                    "The agent stopped.",
                    Some(agent_run()),
                )?)
            } else {
                Ok(StepResult::fail("refused", "Refused.", None)?)
            }
        })),
    )
    .await?;
    let instance = fresh(&agent_flow().await?).await?;
    assert_eq!(instance.details(), Some(agent_run()));
    workflows().await.instances().retry(instance.clone()).await?;
    let retried = fresh(&instance).await?;
    assert_failed_with(&retried, "refused", None).await;
    assert!(retried.failure_details.is_none());
    steps.restore();
    Ok(())
}

#[laravel::test(app = common::create)]
async fn keeps_failure_details_out_of_the_owner_export(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let acme = company("Acme").await?;
    published("agent", agent_graph(), Some(r(&acme)), Some("document")).await?;
    let mut steps = FakedSteps::new();
    script(
        &mut steps,
        Scripted::Result(Box::new(StepResult::fail(
            "agent_run_failed",
            "The agent stopped.",
            Some(object(json!({"run_id": "export-run-77", "stop_reason": "max_turns"}))),
        )?)),
    )
    .await?;
    common::start_owned("agent", &document(Some(&acme)).await?, &acme).await?;
    let export = serde_json::to_string(&workflows().await.owners().export(r(&acme)).await?.to_value())?;
    assert!(export.contains("agent_run_failed"));
    assert!(!export.contains("export-run-77"));
    assert!(!export.contains("max_turns"));
    assert!(!export.contains("details"));
    steps.restore();
    Ok(())
}

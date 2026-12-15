//! Escalations, as the PHP twin's `EscalationsTest`: level timing, cancellation with the step,
//! retries of a failing action and permanent refusals.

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

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use laravel::event;
use laravel::model::update;
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use serde_json::{Map, Value, json};
use workflows_for_rust_laravel::data::ValidationError;
use workflows_for_rust_laravel::enums::{EscalationStatus, InstanceStatus};
use workflows_for_rust_laravel::events::{EscalationFailed, EscalationTriggered};
use workflows_for_rust_laravel::jobs::FireEscalationJob;
use workflows_for_rust_laravel::models::{WorkflowEscalation, WorkflowInstance};
use workflows_for_rust_laravel::steps::{StepContext, StepError, ValidationScope};
use workflows_for_rust_laravel::testing::travel_and_wake;
use workflows_for_rust_laravel::{EscalationAction, async_trait, escalation_actions, workflows};

use common::{graph, node, node_with, published};

fn at(app: &Application, instant: &str) {
    app.travel_to(instant.parse::<Timestamp>().expect("instant"));
}

fn escalating(levels: Value) -> Value {
    graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node_with(
                "wait",
                "wait",
                json!({"event": "doc.signed"}),
                json!({"escalations": levels}),
            ),
            node("done", "end", json!([])),
        ],
        &[("start", "wait", None), ("wait", "done", Some("received"))],
        Value::Null,
    )
}

async fn chaser() -> laravel::Result<()> {
    published(
        "chase",
        graph(
            vec![
                node("start", "trigger", json!({"trigger": "manual"})),
                node("spy", "acme.spy", json!([])),
                node("done", "end", json!([])),
            ],
            &[("start", "spy", None), ("spy", "done", None)],
            Value::Null,
        ),
        None,
        None,
    )
    .await?;
    Ok(())
}

fn chase(after: Value) -> Value {
    json!({"after": after, "actions": [{"type": "start_workflow", "definition": "chase"}]})
}

async fn start() -> laravel::Result<WorkflowInstance> {
    workflows()
        .await
        .definition("flow", None)
        .start(None)
        .dispatch()
        .await?
        .instance
        .ok_or_else(|| laravel::Error::msg("not started"))
}

async fn escalations() -> laravel::Result<Vec<WorkflowEscalation>> {
    WorkflowEscalation::query()
        .order_by(WorkflowEscalation::id.asc())
        .get()
        .await
}

async fn children(instance: &WorkflowInstance) -> laravel::Result<usize> {
    Ok(WorkflowInstance::query()
        .filter(WorkflowInstance::parent_instance_id.eq(instance.id))
        .get()
        .await?
        .len())
}

async fn status(instance: &WorkflowInstance) -> laravel::Result<InstanceStatus> {
    Ok(workflows()
        .await
        .instances()
        .find(&instance.ulid)
        .await?
        .ok_or_else(|| laravel::Error::msg("gone"))?
        .status)
}

fn instant(text: &str) -> Timestamp {
    text.parse().expect("instant")
}

#[laravel::test(app = common::create)]
async fn times_the_next_level_from_the_previous_one_firing(app: Application) -> laravel::Result<()> {
    let events = event::fake().only::<EscalationTriggered>();
    at(&app, "2026-11-06T10:00:00Z");
    chaser().await?;
    published(
        "flow",
        escalating(json!([
            chase(json!({"amount": 2, "unit": "business_days"})),
            chase(json!("P1D"))
        ])),
        None,
        None,
    )
    .await?;
    let instance = start().await?;
    let first = escalations().await?.remove(0);
    // Fri + two business days: Tue 10:00.
    assert_eq!(first.due_at, instant("2026-11-10T10:00:00Z"));

    app.travel_to("2026-11-09T10:00:00Z".parse::<Timestamp>().expect("instant"));
    assert_eq!(workflows().await.wake(None).await?.escalations, 0);

    app.travel_to("2026-11-10T10:05:00Z".parse::<Timestamp>().expect("instant"));
    workflows().await.wake(None).await?;
    let all = escalations().await?;
    assert_eq!(all[0].status, EscalationStatus::Fired);
    // Timed from level 1 firing: Wed 10:05.
    assert_eq!(all[1].due_at, instant("2026-11-11T10:05:00Z"));
    assert_eq!(children(&instance).await?, 1);
    events.assert_dispatched_where::<EscalationTriggered>(|event| {
        event.level == 1 && event.actor.id == instance.id.into()
    });

    app.travel_to("2026-11-11T10:05:00Z".parse::<Timestamp>().expect("instant"));
    workflows().await.wake(None).await?;
    assert_eq!(children(&instance).await?, 2);
    assert_eq!(escalations().await?.len(), 2);
    assert_eq!(status(&instance).await?, InstanceStatus::Waiting);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn cancels_pending_escalations_when_the_step_finishes(app: Application) -> laravel::Result<()> {
    at(&app, "2026-11-06T10:00:00Z");
    chaser().await?;
    published("flow", escalating(json!([chase(json!("P1D"))])), None, None).await?;
    let instance = start().await?;
    workflows().await.emit("doc.signed", Map::new()).await?;
    assert_eq!(status(&instance).await?, InstanceStatus::Completed);
    assert_eq!(escalations().await?[0].status, EscalationStatus::Cancelled);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn cancels_an_escalation_whose_step_finished_before_it_fired(app: Application) -> laravel::Result<()> {
    at(&app, "2026-11-06T10:00:00Z");
    chaser().await?;
    published("flow", escalating(json!([chase(json!("P1D"))])), None, None).await?;
    let instance = start().await?;
    let mut escalation = escalations().await?.remove(0);
    // Claimed by a wake, but the step completes before its job runs.
    update!(escalation {
        status: EscalationStatus::Claimed
    })
    .await?;
    workflows().await.emit("doc.signed", Map::new()).await?;
    FireEscalationJob {
        escalation_id: escalation.id,
    }
    .dispatch()
    .await?;
    assert_eq!(escalations().await?[0].status, EscalationStatus::Cancelled);
    assert_eq!(children(&instance).await?, 0);
    Ok(())
}

struct Pager(Arc<AtomicUsize>);

#[async_trait]
impl EscalationAction for Pager {
    async fn run(&self, _context: &StepContext, _config: &Map<String, Value>, _key: &str) -> Result<(), StepError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(StepError::from(laravel::Error::msg("Pager down.")))
    }

    async fn validate(
        &self,
        _config: &Map<String, Value>,
        _scope: &ValidationScope,
        _path: &str,
    ) -> Vec<ValidationError> {
        Vec::new()
    }
}

fn two_attempts() -> Application {
    common::create_with(&[
        ("WORKFLOWS_RETRY_MAX_ATTEMPTS", "2"),
        ("WORKFLOWS_RETRY_BACKOFF", "60"),
        ("WORKFLOWS_RETRY_JITTER", "0"),
    ])
}

#[laravel::test(app = two_attempts)]
async fn retries_a_failing_escalation_action_then_fails_the_escalation_never_the_step(
    app: Application,
) -> laravel::Result<()> {
    let events = event::fake().only::<EscalationFailed>();
    at(&app, "2026-11-06T10:00:00Z");
    let calls = Arc::new(AtomicUsize::new(0));
    escalation_actions()
        .await
        .register("page", Arc::new(Pager(calls.clone())));
    published(
        "flow",
        escalating(json!([{"after": "P1D", "actions": [{"type": "page"}]}])),
        None,
        None,
    )
    .await?;
    let instance = start().await?;

    travel_and_wake(&app, 1.day()).await?;
    let escalation = escalations().await?.remove(0);
    assert_eq!(escalation.status, EscalationStatus::Pending);
    assert_eq!(escalation.attempts, 1);

    travel_and_wake(&app, 2.minutes()).await?;
    let escalation = escalations().await?.remove(0);
    assert_eq!(escalation.status, EscalationStatus::Failed);
    assert_eq!(escalation.error_code.as_deref(), Some("exception"));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(status(&instance).await?, InstanceStatus::Waiting);
    events.assert_dispatched::<EscalationFailed>();
    Ok(())
}

#[laravel::test(app = common::create)]
async fn fails_an_escalation_at_once_on_a_permanent_refusal(app: Application) -> laravel::Result<()> {
    at(&app, "2026-11-06T10:00:00Z");
    chaser().await?;
    published("flow", escalating(json!([chase(json!("P1D"))])), None, None).await?;
    let instance = start().await?;
    workflows().await.definition("chase", None).retire().await?;

    travel_and_wake(&app, 1.day()).await?;
    let escalation = escalations().await?.remove(0);
    assert_eq!(escalation.error_code.as_deref(), Some("definition_not_active"));
    assert_eq!(escalation.status, EscalationStatus::Failed);
    assert_eq!(status(&instance).await?, InstanceStatus::Waiting);
    Ok(())
}

// Chat review #2: a trashed instance is gone to the engine, as PHP's soft-delete scope hides it.
#[laravel::test(app = common::create)]
async fn a_trashed_instance_never_escalates(app: Application) -> laravel::Result<()> {
    at(&app, "2026-11-06T10:00:00Z");
    chaser().await?;
    published("flow", escalating(json!([chase(json!("P1D"))])), None, None).await?;
    let mut instance = start().await?;
    let trashed = instance.clone();
    update!(instance {
        deleted_at: Some(workflows_for_rust_laravel::time::now())
    })
    .await?;
    at(&app, "2026-11-07T10:05:00Z");
    workflows().await.wake(None).await?;
    assert_eq!(children(&trashed).await?, 0);
    assert!(
        escalations()
            .await?
            .iter()
            .all(|escalation| escalation.status != EscalationStatus::Fired)
    );
    Ok(())
}

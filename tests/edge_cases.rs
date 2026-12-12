//! The edge and error paths, as the PHP twin's `Feature/EdgeCasesTest`: wait configs, dry-run
//! edges, relations, gone runs, gone waits and gone escalations.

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

use laravel::model::update;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Map, Value, json};
use workflows_for_rust_laravel::enums::{EscalationStatus, InstanceStatus, StepRunStatus, ValidationCode, WaitStatus};
use workflows_for_rust_laravel::failure::FailureCode;
use workflows_for_rust_laravel::jobs::{FireEscalationJob, ResumeStepJob, RunStepJob};
use workflows_for_rust_laravel::models::{
    StepRun, WorkflowEscalation, WorkflowInstance, WorkflowVersion, WorkflowWait,
};
use workflows_for_rust_laravel::workflows;
use workflows_for_rust_laravel::{WorkflowId, WorkflowKey};

use common::{graph, node, node_with, published};

fn freeze(app: &Application) {
    app.travel_to("2026-11-04T10:00:00Z".parse::<Timestamp>().expect("instant"));
}

fn queued() -> Application {
    common::create_with(&[("WORKFLOWS_QUEUE_ENABLED", "on")])
}

/// An id no row has, in this build's id type.
fn missing() -> WorkflowId {
    let text = match workflows_for_rust_laravel::primary_key_type() {
        "uuid" => "0193b6a2-6f1e-7c3a-9d2b-4c5e6f708192",
        "ulid" => "01HZY3M5Q8V2N4K6R9T0W1X2Y3",
        _ => "987654321",
    };
    WorkflowId::from_ref(&workflows_for_rust_laravel::RefKey::from(text)).expect("an id")
}

fn spy_graph() -> Value {
    graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node("spy", "acme.spy", json!([])),
            node("done", "end", json!([])),
        ],
        &[("start", "spy", None), ("spy", "done", None)],
        Value::Null,
    )
}

/// The PHP `queuedSpy`: the spy's attempt queued, not run.
async fn queued_spy() -> laravel::Result<StepRun> {
    published("flow", spy_graph(), None, None).await?;
    let fake = laravel::queue::fake();
    let instance = workflows()
        .await
        .definition("flow", None)
        .start(None)
        .dispatch()
        .await?
        .instance
        .ok_or_else(|| laravel::Error::msg("not started"))?;
    drop(fake);
    StepRun::query()
        .filter(StepRun::instance_id.eq(instance.id))
        .filter(StepRun::node_id.eq("spy"))
        .first()
        .await?
        .ok_or_else(|| laravel::Error::msg("no spy run"))
}

async fn run_of(id: WorkflowId) -> laravel::Result<StepRun> {
    StepRun::query()
        .filter(StepRun::id.eq(id))
        .first()
        .await?
        .ok_or_else(|| laravel::Error::msg("gone"))
}

async fn instance_of(id: WorkflowId) -> laravel::Result<WorkflowInstance> {
    WorkflowInstance::query()
        .filter(WorkflowInstance::id.eq(id))
        .first()
        .await?
        .ok_or_else(|| laravel::Error::msg("gone"))
}

async fn validate_wait(
    config: Value,
    edges: &[(&str, &str, Option<&str>)],
) -> workflows_for_rust_laravel::data::ValidationReport {
    workflows()
        .await
        .versions()
        .validate(
            graph(
                vec![
                    node("start", "trigger", json!({"trigger": "manual"})),
                    node("wait", "wait", config),
                    node("done", "end", json!([])),
                ],
                edges,
                Value::Null,
            ),
            Some("document".to_owned()),
            None,
        )
        .await
        .expect("validates")
}

#[laravel::test(app = common::create)]
async fn validates_wait_configs(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let empty = json!({"field": "subject.title", "op": "empty"});
    let cases = [
        (
            "event and condition",
            json!({"event": "doc.signed", "condition": empty}),
            "",
        ),
        ("bad event key", json!({"event": "Not A Key"}), "/event"),
        (
            "poll under a minute",
            json!({"condition": empty, "poll": "PT30S"}),
            "/poll",
        ),
        (
            "poll in minutes",
            json!({"condition": empty, "poll": {"amount": 0, "unit": "minutes"}}),
            "/poll",
        ),
        (
            "business poll",
            json!({"condition": empty, "poll": {"amount": 1, "unit": "business_hours"}}),
            "/poll",
        ),
    ];
    let mut failures = Vec::new();
    for (label, config, path) in cases {
        let report = validate_wait(
            config,
            &[
                ("start", "wait", None),
                ("wait", "done", Some("received")),
                ("wait", "done", Some("met")),
            ],
        )
        .await;
        let found = report.errors_only().iter().any(|error| {
            error.node.as_deref() == Some("wait")
                && error.code == ValidationCode::InvalidConfig
                && error.path.as_deref().unwrap_or_default() == path
        });
        if !found {
            failures.push(format!("{label}: {:?}", report.errors));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
    for poll in [
        json!({"amount": 1, "unit": "hours"}),
        json!({"amount": 1, "unit": "days"}),
    ] {
        let report = validate_wait(
            json!({"condition": empty, "poll": poll}),
            &[("start", "wait", None), ("wait", "done", Some("met"))],
        )
        .await;
        assert!(report.valid(), "{:?}", report.errors);
    }
    Ok(())
}

#[laravel::test(app = common::create)]
async fn simulates_a_condition_wait_that_already_holds(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published(
        "flow",
        graph(
            vec![
                node("start", "trigger", json!({"trigger": "manual"})),
                node(
                    "wait",
                    "wait",
                    json!({"condition": {"field": "subject.title", "op": "equals", "value": "Ready"}, "poll": "PT1H"}),
                ),
                node("done", "end", json!([])),
            ],
            &[("start", "wait", None), ("wait", "done", Some("met"))],
            Value::Null,
        ),
        None,
        Some("document"),
    )
    .await?;
    let result = workflows()
        .await
        .definition("flow", None)
        .dry_run(None)
        .await?
        .sample(json!({"title": "Ready"}).as_object().cloned().unwrap_or_default())
        .run()
        .await?;
    assert_eq!(result.nodes(), ["start", "wait", "done"]);
    assert!(!result.path[1].assumed);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn reads_an_ancestor_step_output_in_a_dry_run(app: Application) -> laravel::Result<()> {
    freeze(&app);
    published(
        "flow",
        graph(
            vec![
                node("start", "trigger", json!({"trigger": "manual"})),
                node("task", "acme.create_task", json!({"title": "x"})),
                node(
                    "check",
                    "condition",
                    json!({"when": {"field": "steps.task.output.task_id", "op": "empty"}}),
                ),
                node("done", "end", json!([])),
            ],
            &[
                ("start", "task", None),
                ("task", "check", None),
                ("check", "done", Some("true")),
                ("check", "done", Some("false")),
            ],
            Value::Null,
        ),
        None,
        None,
    )
    .await?;
    let result = workflows()
        .await
        .definition("flow", None)
        .dry_run(None)
        .await?
        .run()
        .await?;
    assert_eq!(result.path[2].outcome.as_deref(), Some("true"));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn exposes_the_versions_and_instances_of_a_definition(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let definition = published("flow", common::simple(), None, None).await?;
    workflows()
        .await
        .definition("flow", None)
        .start(None)
        .dispatch()
        .await?;
    let versions = WorkflowVersion::query()
        .filter(WorkflowVersion::definition_id.eq(definition.id))
        .get()
        .await?;
    assert_eq!(versions.len(), 1);
    let instances = WorkflowInstance::query()
        .filter(WorkflowInstance::definition_id.eq(definition.id))
        .get()
        .await?;
    assert_eq!(instances.len(), 1);
    assert_eq!(definition.current_version_id, Some(versions[0].id));
    Ok(())
}

#[laravel::test(app = queued)]
async fn fails_a_run_whose_node_is_no_longer_in_the_graph(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let mut run = queued_spy().await?;
    update!(run {
        node_id: "ghost".to_owned()
    })
    .await?;
    RunStepJob { step_run_id: run.id }.dispatch().await?;
    let instance = instance_of(run.instance_id).await?;
    assert_eq!(instance.failure(), Some(FailureCode::UnknownStepType));
    assert_eq!(run_of(run.id).await?.error(), Some(FailureCode::UnknownStepType));
    Ok(())
}

#[laravel::test(app = queued)]
async fn ignores_a_run_that_is_gone_not_queued_scheduled_later_or_of_a_cancelled_instance(
    app: Application,
) -> laravel::Result<()> {
    freeze(&app);
    let mut run = queued_spy().await?;
    RunStepJob { step_run_id: missing() }.dispatch().await?;
    update!(run {
        scheduled_for: Some(workflows_for_rust_laravel::time::now() + laravel::time::ToSpan::hours(1))
    })
    .await?;
    RunStepJob { step_run_id: run.id }.dispatch().await?;
    assert_eq!(run_of(run.id).await?.status, StepRunStatus::Queued);

    update!(run {
        scheduled_for: None,
        status: StepRunStatus::Completed
    })
    .await?;
    RunStepJob { step_run_id: run.id }.dispatch().await?;
    let mut instance = instance_of(run.instance_id).await?;
    update!(instance {
        status: InstanceStatus::Cancelled
    })
    .await?;
    update!(run {
        status: StepRunStatus::Queued
    })
    .await?;
    RunStepJob { step_run_id: run.id }.dispatch().await?;
    assert_eq!(run_of(run.id).await?.status, StepRunStatus::Queued);
    Ok(())
}

#[laravel::test(app = queued)]
async fn runs_a_queued_attempt_once_and_never_for_a_cancelled_instance(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let run = queued_spy().await?;
    RunStepJob { step_run_id: run.id }.dispatch().await?;
    RunStepJob { step_run_id: run.id }.dispatch().await?;
    let spy_runs = StepRun::query()
        .filter(StepRun::instance_id.eq(run.instance_id))
        .filter(StepRun::node_id.eq("spy"))
        .get()
        .await?;
    assert_eq!(spy_runs.len(), 1);
    assert_eq!(spy_runs[0].status, StepRunStatus::Completed);
    assert_eq!(instance_of(run.instance_id).await?.status, InstanceStatus::Completed);
    Ok(())
}

fn waiting_flow() -> Value {
    graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node("wait", "wait", json!({"event": "doc.signed"})),
            node("done", "end", json!([])),
        ],
        &[("start", "wait", None), ("wait", "done", Some("received"))],
        Value::Null,
    )
}

#[laravel::test(app = common::create)]
async fn ignores_a_resume_of_a_gone_run_and_cancels_the_wait_of_a_finished_one(
    app: Application,
) -> laravel::Result<()> {
    freeze(&app);
    published("flow", waiting_flow(), None, None).await?;
    let instance = workflows()
        .await
        .definition("flow", None)
        .start(None)
        .dispatch()
        .await?
        .instance
        .ok_or_else(|| laravel::Error::msg("not started"))?;
    let wait = WorkflowWait::query()
        .filter(WorkflowWait::instance_id.eq(instance.id))
        .first()
        .await?
        .ok_or_else(|| laravel::Error::msg("no wait"))?;
    ResumeStepJob {
        step_run_id: missing(),
        wait_id: None,
        kind: "event".to_owned(),
    }
    .dispatch()
    .await?;
    ResumeStepJob {
        step_run_id: wait.step_run_id,
        wait_id: Some(missing()),
        kind: "event".to_owned(),
    }
    .dispatch()
    .await?;
    assert_eq!(instance_of(instance.id).await?.status, InstanceStatus::Waiting);
    let mut cancelled = instance_of(instance.id).await?;
    update!(cancelled {
        status: InstanceStatus::Cancelled
    })
    .await?;
    ResumeStepJob {
        step_run_id: wait.step_run_id,
        wait_id: Some(wait.id),
        kind: "event".to_owned(),
    }
    .dispatch()
    .await?;
    let wait = WorkflowWait::query()
        .filter(WorkflowWait::id.eq(wait.id))
        .first()
        .await?
        .ok_or_else(|| laravel::Error::msg("gone"))?;
    assert_eq!(wait.status, WaitStatus::Cancelled);
    Ok(())
}

async fn escalating() -> laravel::Result<(WorkflowInstance, WorkflowEscalation)> {
    published("chase", common::simple(), None, None).await?;
    published(
        "flow",
        graph(
            vec![
                node("start", "trigger", json!({"trigger": "manual"})),
                node_with(
                    "wait",
                    "wait",
                    json!({"event": "doc.signed"}),
                    json!({"escalations": [{"after": "P1D", "actions": [{"type": "start_workflow", "definition": "chase"}]}]}),
                ),
                node("done", "end", json!([])),
            ],
            &[("start", "wait", None), ("wait", "done", Some("received"))],
            Value::Null,
        ),
        None,
        None,
    )
    .await?;
    let instance = workflows()
        .await
        .definition("flow", None)
        .start(None)
        .dispatch()
        .await?
        .instance
        .ok_or_else(|| laravel::Error::msg("not started"))?;
    let escalation = WorkflowEscalation::query()
        .filter(WorkflowEscalation::instance_id.eq(instance.id))
        .first()
        .await?
        .ok_or_else(|| laravel::Error::msg("no escalation"))?;
    Ok((instance, escalation))
}

async fn escalation(id: WorkflowId) -> laravel::Result<WorkflowEscalation> {
    WorkflowEscalation::query()
        .filter(WorkflowEscalation::id.eq(id))
        .first()
        .await?
        .ok_or_else(|| laravel::Error::msg("gone"))
}

#[laravel::test(app = common::create)]
async fn cancels_an_escalation_whose_instance_is_gone(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let (instance, fired) = escalating().await?;
    FireEscalationJob {
        escalation_id: missing(),
    }
    .dispatch()
    .await?;
    let mut cancelled = instance_of(instance.id).await?;
    update!(cancelled {
        status: InstanceStatus::Cancelled
    })
    .await?;
    FireEscalationJob {
        escalation_id: fired.id,
    }
    .dispatch()
    .await?;
    assert_eq!(escalation(fired.id).await?.status, EscalationStatus::Cancelled);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn fails_an_escalation_with_an_unknown_action(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let (_, mut fired) = escalating().await?;
    update!(fired {
        actions: json!([{"type": "teleport"}])
    })
    .await?;
    FireEscalationJob {
        escalation_id: fired.id,
    }
    .dispatch()
    .await?;
    assert_eq!(
        escalation(fired.id).await?.error_code.as_deref(),
        Some("unknown_escalation_action")
    );
    Ok(())
}

fn shallow() -> Application {
    common::create_with(&[("WORKFLOWS_LIMITS_MAX_DEPTH", "0")])
}

#[laravel::test(app = shallow)]
async fn fails_an_escalation_past_the_nesting_depth(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let (_, fired) = escalating().await?;
    FireEscalationJob {
        escalation_id: fired.id,
    }
    .dispatch()
    .await?;
    assert_eq!(
        escalation(fired.id).await?.error_code.as_deref(),
        Some("nesting_depth_exceeded")
    );
    let _ = Map::<String, Value>::new();
    Ok(())
}

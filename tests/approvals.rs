//! The approvals bridge, as the PHP twin's `Bridges/ApprovalsTest`: flat, staged and preset
//! rounds, expiry, cancellation, outside closes, reassignment and validation.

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
#![cfg(feature = "approvals")]
// One test per PHP test, so some run long.
#![allow(clippy::too_many_lines)]

mod common;

use approvals_for_rust_laravel::data::Close;
use approvals_for_rust_laravel::{ApprovalRequest, ApprovalStatus, Approve, Reject, approvals};
use laravel::model::{create, update};
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use serde_json::{Value, json};
use workflows_for_rust_laravel::enums::{EscalationStatus, InstanceStatus, ValidationCode, WaitStatus};
use workflows_for_rust_laravel::jobs::FireEscalationJob;
use workflows_for_rust_laravel::models::{StepRun, WorkflowEscalation, WorkflowInstance, WorkflowWait};
use workflows_for_rust_laravel::testing::{
    assert_completed_via, assert_failed_with, assert_waiting_at, travel_and_wake,
};
use workflows_for_rust_laravel::workflows;

use common::{Company, Document, User, graph, node, node_with, published, r};

fn freeze(app: &Application) {
    app.travel_to("2026-11-02T09:00:00Z".parse::<Timestamp>().expect("instant"));
}

fn flow(config: Value, escalations: Value, cancelled_edge: bool) -> Value {
    let mut edges = vec![
        ("start", "approve", None),
        ("approve", "yes", Some("approved")),
        ("approve", "no", Some("rejected")),
        ("approve", "late", Some("expired")),
    ];
    let mut nodes = vec![
        node("start", "trigger", json!({"trigger": "manual"})),
        if escalations.as_array().is_some_and(|levels| !levels.is_empty()) {
            node_with("approve", "approval", config, json!({"escalations": escalations}))
        } else {
            node("approve", "approval", config)
        },
        node("yes", "end", json!([])),
        node("no", "end", json!([])),
        node("late", "end", json!([])),
    ];
    if cancelled_edge {
        edges.push(("approve", "off", Some("cancelled")));
        nodes.push(node("off", "end", json!([])));
    }
    graph(nodes, &edges, json!({"timezone": "UTC"}))
}

struct Approving {
    company: Company,
    request: Document,
    instance: WorkflowInstance,
}

async fn approving(
    config: Value,
    approver: Option<&User>,
    escalations: Value,
    cancelled_edge: bool,
) -> laravel::Result<Approving> {
    let company = common::company("Acme").await?;
    published(
        "approve",
        flow(config, escalations, cancelled_edge),
        Some(r(&company)),
        Some("document"),
    )
    .await?;
    let request = create!(Document {
        company_id: Some(company.id),
        title: Some("Order".to_owned()),
        approver_id: approver.map(|user| user.id)
    })
    .await?;
    let instance = common::start_owned("approve", &request, &company).await?;
    Ok(Approving {
        company,
        request,
        instance,
    })
}

fn field_approver() -> Value {
    json!({"approvers": [{"kind": "field", "field": "subject.approver"}], "rule": "any"})
}

async fn rounds() -> laravel::Result<Vec<ApprovalRequest>> {
    ApprovalRequest::query().order_by(ApprovalRequest::id.asc()).get().await
}

async fn sole_round() -> laravel::Result<ApprovalRequest> {
    let mut all = rounds().await?;
    assert_eq!(all.len(), 1, "one round");
    Ok(all.remove(0))
}

async fn fresh(instance: &WorkflowInstance) -> laravel::Result<WorkflowInstance> {
    workflows()
        .await
        .instances()
        .find(&instance.ulid)
        .await?
        .ok_or_else(|| laravel::Error::msg("gone"))
}

async fn run_of(instance: &WorkflowInstance, node: &str) -> laravel::Result<StepRun> {
    StepRun::query()
        .filter(StepRun::instance_id.eq(instance.id))
        .filter(StepRun::node_id.eq(node))
        .first()
        .await?
        .ok_or_else(|| laravel::Error::msg("no run"))
}

fn request_id(run: &StepRun) -> Value {
    run.output.clone().unwrap_or_default()["request_id"].clone()
}

async fn pending_keys(run: &StepRun) -> laravel::Result<Vec<String>> {
    Ok(WorkflowWait::query()
        .filter(WorkflowWait::step_run_id.eq(run.id))
        .filter(WorkflowWait::status.eq(WaitStatus::Pending))
        .get()
        .await?
        .into_iter()
        .filter_map(|wait| wait.event_key)
        .collect())
}

async fn approve(request: &Document, actor: &User, round: &ApprovalRequest) -> laravel::Result<()> {
    approvals()
        .await?
        .approve(Approve::new(r(request), r(actor)).within(round))
        .await?;
    Ok(())
}

fn ids(approvers: &[approvals_for_rust_laravel::data::NamedApprover]) -> Vec<i64> {
    let mut ids: Vec<i64> = approvers
        .iter()
        .filter_map(|approver| serde_json::to_value(&approver.id).ok().and_then(|id| id.as_i64()))
        .collect();
    ids.sort_unstable();
    ids
}

async fn level_one(instance: &WorkflowInstance) -> laravel::Result<WorkflowEscalation> {
    WorkflowEscalation::query()
        .filter(WorkflowEscalation::instance_id.eq(instance.id))
        .filter(WorkflowEscalation::level.eq(1))
        .first()
        .await?
        .ok_or_else(|| laravel::Error::msg("no escalation"))
}

async fn refire(instance: &WorkflowInstance) -> laravel::Result<WorkflowEscalation> {
    let mut escalation = level_one(instance).await?;
    update!(escalation {
        status: EscalationStatus::Pending
    })
    .await?;
    FireEscalationJob {
        escalation_id: escalation.id,
    }
    .dispatch()
    .await?;
    level_one(instance).await
}

#[laravel::test(app = common::create_with_approvals)]
async fn opens_a_flat_round_and_takes_its_outcome(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let approver = common::user("Adam").await?;
    let Approving { request, instance, .. } = approving(field_approver(), Some(&approver), json!([]), false).await?;
    let round = sole_round().await?;
    assert_waiting_at(&instance, "approve").await;
    assert_eq!(request_id(&run_of(&instance, "approve").await?), json!(round.id));
    approve(&request, &approver, &round).await?;
    assert_completed_via(&fresh(&instance).await?, &["start", "approve", "yes"]).await;
    Ok(())
}

#[laravel::test(app = common::create_with_approvals)]
async fn a_rejected_round_takes_the_rejected_edge(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let approver = common::user("Adam").await?;
    let Approving { request, instance, .. } = approving(field_approver(), Some(&approver), json!([]), false).await?;
    let round = sole_round().await?;
    approvals()
        .await?
        .reject(Reject::new(r(&request), r(&approver)).within(&round))
        .await?;
    assert_completed_via(&fresh(&instance).await?, &["start", "approve", "no"]).await;
    Ok(())
}

#[laravel::test(app = common::create_with_approvals)]
async fn fails_when_the_approvers_resolve_to_nobody(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let Approving { instance, .. } = approving(
        json!({"stages": [{"name": "Legal", "approvers": [{"kind": "field", "field": "subject.approver"}]}]}),
        None,
        json!([]),
        false,
    )
    .await?;
    assert_failed_with(&instance, "no_approvers", None).await;
    assert!(rounds().await?.is_empty());
    Ok(())
}

async fn closed_outside(app: &Application, edge: bool) -> laravel::Result<WorkflowInstance> {
    freeze(app);
    let approver = common::user("Adam").await?;
    let Approving { request, instance, .. } = approving(field_approver(), Some(&approver), json!([]), edge).await?;
    let round = sole_round().await?;
    let mut close = Close::new(r(&request)).outcome(ApprovalStatus::Cancelled);
    close.request = Some(round.id);
    approvals().await?.close(close).await?;
    fresh(&instance).await
}

#[laravel::test(app = common::create_with_approvals)]
async fn takes_the_cancelled_branch_when_closed_outside(app: Application) -> laravel::Result<()> {
    let instance = closed_outside(&app, true).await?;
    assert_completed_via(&instance, &["start", "approve", "off"]).await;
    Ok(())
}

#[laravel::test(app = common::create_with_approvals)]
async fn fails_without_a_cancelled_edge_when_closed_outside(app: Application) -> laravel::Result<()> {
    let instance = closed_outside(&app, false).await?;
    assert_failed_with(&instance, "approval_cancelled", None).await;
    Ok(())
}

#[laravel::test(app = common::create_with_approvals)]
async fn closes_the_round_when_the_instance_is_cancelled(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let approver = common::user("Adam").await?;
    let Approving { instance, .. } = approving(field_approver(), Some(&approver), json!([]), false).await?;
    workflows().await.instances().cancel(instance.clone(), None).await?;
    assert_eq!(sole_round().await?.status, ApprovalStatus::Cancelled);
    assert_eq!(fresh(&instance).await?.status, InstanceStatus::Cancelled);
    Ok(())
}

#[laravel::test(app = common::create_with_approvals)]
async fn expires_the_round_through_the_safety_net_timer(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let approver = common::user("Adam").await?;
    let mut config = field_approver();
    config["expires_in"] = json!("P1D");
    let Approving { instance, .. } = approving(config, Some(&approver), json!([]), false).await?;
    travel_and_wake(&app, 24.hours().minutes(4)).await?;
    assert_waiting_at(&instance, "approve").await;
    travel_and_wake(&app, 1.minutes()).await?;
    assert_completed_via(&fresh(&instance).await?, &["start", "approve", "late"]).await;
    assert_eq!(sole_round().await?.status, ApprovalStatus::Expired);
    Ok(())
}

fn reassign_to(user: &User) -> Value {
    json!([{"after": "P1D", "actions": [{"type": "reassign", "to": [{"kind": "user", "id": user.id}]}]}])
}

fn user_party(user: &User) -> Value {
    json!({"kind": "user", "id": user.id})
}

#[laravel::test(app = common::create_with_approvals)]
async fn replaces_an_unnamed_staged_round_without_signalling_itself(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let lawyer = common::user("Lea").await?;
    let cfo = common::user("Carl").await?;
    let deputy = common::user("Dora").await?;
    let Approving { request, instance, .. } = approving(
        json!({
            "stages": [{"approvers": [user_party(&lawyer)]}, {"approvers": [user_party(&cfo)]}],
            "expires_in": "P5D",
        }),
        None,
        reassign_to(&deputy),
        false,
    )
    .await?;
    let first = sole_round().await?;
    approve(&request, &lawyer, &first).await?;

    travel_and_wake(&app, 1.day()).await?;

    let all = rounds().await?;
    assert_eq!(all.len(), 2);
    let second = all[1].clone();
    assert_eq!(all[0].status, ApprovalStatus::Cancelled);
    let stages = second.stages().await.map_err(laravel::Error::from)?;
    assert_eq!(stages.len(), 1);
    assert_eq!(ids(&stages[0].named_approvers()), [deputy.id]);
    assert_eq!(second.expires_at, first.expires_at);
    let run = run_of(&instance, "approve").await?;
    assert_eq!(request_id(&run), json!(second.id));
    assert_eq!(
        run.output.clone().unwrap_or_default()["rounds"],
        json!([first.id, second.id])
    );
    assert_waiting_at(&instance, "approve").await;
    assert_eq!(pending_keys(&run).await?, [format!("@approvals.request.{}", second.id)]);

    // A retried escalation opens no second round.
    refire(&instance).await?;
    assert_eq!(rounds().await?.len(), 2);

    approve(&request, &deputy, &second).await?;
    assert_completed_via(&fresh(&instance).await?, &["start", "approve", "yes"]).await;
    Ok(())
}

#[laravel::test(app = common::create_with_approvals)]
async fn validates_approval_configs(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let company = common::company("Acme").await?;
    let versions = workflows().await.versions();
    let check = |config: Value| {
        let versions = versions.clone();
        let owner = r(&company);
        async move {
            versions
                .validate(flow(config, json!([]), false), Some("document".into()), Some(owner))
                .await
                .expect("validates")
        }
    };
    assert!(
        check(json!({}))
            .await
            .has(ValidationCode::InvalidConfig, Some("approve"))
    );
    assert!(
        check(json!({"approvers": [{"kind": "triggered_by"}], "stages": [{"approvers": [{"kind": "triggered_by"}]}]}))
            .await
            .has(ValidationCode::InvalidConfig, Some("approve"))
    );
    assert!(
        check(json!({"approvers": [{"kind": "field", "field": "subject.amount"}]}))
            .await
            .has(ValidationCode::InvalidValue, Some("approve"))
    );
    assert!(
        check(json!({"preset": "payout", "approvers": [[{"kind": "field", "field": "subject.nope"}]]}))
            .await
            .has(ValidationCode::UnknownField, Some("approve"))
    );
    Ok(())
}

fn with_preset() -> Application {
    common::configure()
        .with_envs([(
            "APPROVALS_WORKFLOWS",
            r#"{"payout":{"stages":[{"name":"Finance","rule":"any","required_approvers":1}]}}"#,
        )])
        .with_providers(|providers| {
            providers.add(
                approvals_for_rust_laravel::ApprovalsServiceProvider::new()
                    .approver::<User>()
                    .approvable::<Document>(),
            );
        })
        .create()
}

#[laravel::test(app = with_preset)]
async fn opens_a_round_from_an_approvals_preset(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let approver = common::user("Adam").await?;
    let Approving { request, instance, .. } = approving(
        json!({"preset": "payout", "approvers": [[{"kind": "field", "field": "subject.approver"}]]}),
        Some(&approver),
        json!([]),
        false,
    )
    .await?;
    let round = sole_round().await?;
    assert_eq!(round.workflow.as_deref(), Some("payout"));
    approve(&request, &approver, &round).await?;
    assert_completed_via(&fresh(&instance).await?, &["start", "approve", "yes"]).await;
    Ok(())
}

#[laravel::test(app = common::create_with_approvals)]
async fn maps_an_unknown_preset_to_a_permanent_failure(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let approver = common::user("Adam").await?;
    let Approving { instance, .. } = approving(
        json!({"preset": "nope", "approvers": [[{"kind": "field", "field": "subject.approver"}]]}),
        Some(&approver),
        json!([]),
        false,
    )
    .await?;
    assert_failed_with(&instance, "unknown_approval_preset", None).await;
    Ok(())
}

#[laravel::test(app = common::create_with_approvals)]
async fn is_listed_as_would_run_by_a_dry_run(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let company = common::company("Acme").await?;
    published(
        "approve",
        flow(
            json!({"approvers": [{"kind": "triggered_by"}], "rule": "any"}),
            json!([]),
            false,
        ),
        Some(r(&company)),
        Some("document"),
    )
    .await?;
    let result = workflows()
        .await
        .definition("approve", Some(r(&company)))
        .dry_run(None)
        .await?
        .subject(&common::document(Some(&company)).await?)
        .assume(std::collections::BTreeMap::from([(
            "approve".to_owned(),
            "rejected".to_owned(),
        )]))
        .run()
        .await?;
    assert_eq!(result.nodes(), ["start", "approve", "no"]);
    assert_eq!(result.actions[0].status, "would_run");
    Ok(())
}

struct Staged {
    request: Document,
    instance: WorkflowInstance,
    first: User,
    second: User,
    deputy: User,
}

async fn staged_reassign(app: &Application, name: Option<&str>) -> laravel::Result<Staged> {
    freeze(app);
    let first = common::user("Lea").await?;
    let second = common::user("Leo").await?;
    let deputy = common::user("Dora").await?;
    let mut stage = json!({"approvers": [user_party(&first), user_party(&second)], "rule": "unanimous"});
    if let Some(name) = name {
        stage["name"] = json!(name);
    }
    let Approving { request, instance, .. } = approving(
        json!({"stages": [stage], "expires_in": "P5D"}),
        None,
        reassign_to(&deputy),
        false,
    )
    .await?;
    Ok(Staged {
        request,
        instance,
        first,
        second,
        deputy,
    })
}

#[laravel::test(app = common::create_with_approvals)]
async fn keeps_the_decisions_made_when_it_reassigns_a_named_stage_in_place(app: Application) -> laravel::Result<()> {
    let Staged {
        request,
        instance,
        first,
        deputy,
        ..
    } = staged_reassign(&app, Some("Legal")).await?;
    let round = sole_round().await?;
    approve(&request, &first, &round).await?;

    travel_and_wake(&app, 1.day()).await?;

    let round = sole_round().await?;
    assert_eq!(round.status, ApprovalStatus::Pending);
    let stages = round.stages().await.map_err(laravel::Error::from)?;
    let mut expected = vec![first.id, deputy.id];
    expected.sort_unstable();
    assert_eq!(ids(&stages[0].named_approvers()), expected);

    approve(&request, &deputy, &round).await?;
    assert_completed_via(&fresh(&instance).await?, &["start", "approve", "yes"]).await;
    Ok(())
}

#[laravel::test(app = common::create_with_approvals)]
async fn keeps_the_absolute_expiry_when_it_reassigns_in_place(app: Application) -> laravel::Result<()> {
    let Staged { instance, .. } = staged_reassign(&app, Some("Legal")).await?;
    let round = sole_round().await?;
    travel_and_wake(&app, 1.day()).await?;
    let after = sole_round().await?;
    assert_eq!(after.expires_at, round.expires_at);
    let run = run_of(&instance, "approve").await?;
    assert_eq!(request_id(&run), json!(round.id));
    assert_eq!(pending_keys(&run).await?, [format!("@approvals.request.{}", round.id)]);
    assert_eq!(level_one(&instance).await?.status, EscalationStatus::Fired);

    // A retried escalation replaces nothing twice.
    let escalation = refire(&instance).await?;
    assert_eq!(rounds().await?.len(), 1);
    assert_eq!(escalation.error_code, None);
    Ok(())
}

#[laravel::test(app = common::create_with_approvals)]
async fn refuses_a_dropped_approvers_late_decision_and_keeps_waiting(app: Application) -> laravel::Result<()> {
    let Staged {
        request,
        instance,
        first,
        second,
        deputy,
    } = staged_reassign(&app, Some("Legal")).await?;
    let round = sole_round().await?;
    travel_and_wake(&app, 1.day()).await?;

    assert!(approve(&request, &second, &round).await.is_err());
    assert!(approve(&request, &first, &round).await.is_err());
    assert_waiting_at(&instance, "approve").await;

    approve(&request, &deputy, &round).await?;
    assert_completed_via(&fresh(&instance).await?, &["start", "approve", "yes"]).await;
    Ok(())
}

#[laravel::test(app = common::create_with_approvals)]
async fn records_a_reassign_approvals_refuses_as_a_failed_escalation(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let first = common::user("Lea").await?;
    let second = common::user("Leo").await?;
    let Approving { request, instance, .. } = approving(
        json!({"stages": [{"name": "Legal", "approvers": [user_party(&first), user_party(&second)], "rule": "unanimous"}]}),
        None,
        reassign_to(&first),
        false,
    )
    .await?;
    let round = sole_round().await?;
    approve(&request, &first, &round).await?;

    travel_and_wake(&app, 1.day()).await?;

    assert_eq!(
        level_one(&instance).await?.error_code.as_deref(),
        Some("invalid_approval_request")
    );
    assert_waiting_at(&instance, "approve").await;
    let stages = sole_round().await?.stages().await.map_err(laravel::Error::from)?;
    let mut expected = vec![first.id, second.id];
    expected.sort_unstable();
    assert_eq!(ids(&stages[0].named_approvers()), expected);
    Ok(())
}

#[laravel::test(app = common::create_with_approvals)]
async fn falls_back_to_close_and_reopen_for_an_unnamed_stage(app: Application) -> laravel::Result<()> {
    let Staged { instance, .. } = staged_reassign(&app, None).await?;
    let first = sole_round().await?;
    travel_and_wake(&app, 1.day()).await?;
    let all = rounds().await?;
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].status, ApprovalStatus::Cancelled);
    assert_eq!(all[1].expires_at, first.expires_at);
    assert_waiting_at(&instance, "approve").await;
    Ok(())
}

#[laravel::test(app = common::create_with_approvals)]
async fn falls_back_to_close_and_reopen_for_a_flat_round(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let approver = common::user("Lea").await?;
    let deputy = common::user("Dora").await?;
    let Approving { instance, company, .. } = approving(
        json!({"approvers": [user_party(&approver)], "rule": "any", "expires_in": "P5D"}),
        None,
        reassign_to(&deputy),
        false,
    )
    .await?;
    let first = sole_round().await?;
    travel_and_wake(&app, 1.day()).await?;
    let all = rounds().await?;
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].status, ApprovalStatus::Cancelled);
    assert_eq!(all[1].expires_at, first.expires_at);
    assert_waiting_at(&instance, "approve").await;
    assert_eq!(fresh(&instance).await?.owner_id, Some(company.id));
    Ok(())
}

/// B8: a trashed user named by a field is no approver.
#[laravel::test(app = common::create_with_approvals)]
async fn a_trashed_user_is_no_approver(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let mut gone = common::user("Gone").await?;
    update!(gone {
        deleted_at: Some(workflows_for_rust_laravel::time::now())
    })
    .await?;
    let Approving { instance, .. } = approving(field_approver(), Some(&gone), json!([]), false).await?;
    assert_failed_with(&instance, "no_approvers", None).await;
    Ok(())
}

/// A18 / B13: a round the host trashed is not the step's round: the next look at it fails
/// `approval_missing`, as PHP's relation reads null.
#[laravel::test(app = common::create_with_approvals)]
async fn a_trashed_round_is_missing(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let approver = common::user("Adam").await?;
    let Approving { instance, .. } = approving(field_approver(), Some(&approver), json!([]), false).await?;
    let mut round = sole_round().await?;
    update!(round {
        deleted_at: Some(workflows_for_rust_laravel::time::now())
    })
    .await?;
    // A probe resume looks at the round again.
    let mut run = run_of(&instance, "approve").await?;
    update!(run {
        probe_pushed_at: Some("2026-11-01T09:00:00Z".parse::<Timestamp>().expect("instant"))
    })
    .await?;
    travel_and_wake(&app, 1.hours()).await?;
    assert_failed_with(&fresh(&instance).await?, "approval_missing", None).await;
    Ok(())
}

fn decision_without_waits() -> Application {
    common::create_with_approvals_for_ddl("decision_without_waits")
}

/// B17: the decision commits first; a failing workflow signal never rolls it back.
#[laravel::test(app = decision_without_waits)]
async fn a_failing_signal_never_rolls_the_decision_back(app: Application) -> laravel::Result<()> {
    common::fresh_for_ddl(&app).await;
    freeze(&app);
    let approver = common::user("Adam").await?;
    let Approving { request, .. } = approving(field_approver(), Some(&approver), json!([]), false).await?;
    let round = sole_round().await?;
    laravel::db::query!("ALTER TABLE workflow_waits RENAME TO workflow_waits_gone")
        .unprepared()
        .await?;
    let decided = approvals()
        .await?
        .approve(Approve::new(r(&request), r(&approver)).within(&round))
        .await;
    laravel::db::query!("ALTER TABLE workflow_waits_gone RENAME TO workflow_waits")
        .unprepared()
        .await?;
    assert!(decided.is_ok(), "{decided:?}");
    assert_eq!(sole_round().await?.status, ApprovalStatus::Approved);
    Ok(())
}

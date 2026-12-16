//! The README's usage example, run as written (its `PurchaseRequest` on the fixture `documents`
//! table, owned by a fixture `Company`).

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
#![cfg(feature = "approvals")]

mod common;

use approvals_for_rust_laravel::{ApprovalsServiceProvider, HasApprovals};
use laravel::model::{create, model};
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use workflows_for_rust_laravel::enums::{FieldType, InstanceStatus};
use workflows_for_rust_laravel::graph::build::{Party, Trigger, When};
use workflows_for_rust_laravel::subjects::{FieldDefinition, SubjectType, WorkflowSubject, host};
use workflows_for_rust_laravel::{SoftDeletable, workflows};

/// The README's purchase request.
#[model(table = "documents", morph = "purchase_request")]
pub struct PurchaseRequest {
    /// The key.
    pub id: i64,
    /// The owning company.
    pub company_id: Option<i64>,
    /// The amount.
    pub amount: Option<f64>,
    /// The approving user.
    pub approver_id: Option<i64>,
    /// When it was created.
    pub created_at: Option<Timestamp>,
    /// When it last changed.
    pub updated_at: Option<Timestamp>,
}

// As the README declares it (owned by the fixture company instead of a team).
impl WorkflowSubject for PurchaseRequest {
    fn workflow_type() -> SubjectType {
        SubjectType::new("purchase_request")
            .label("Purchase request")
            .owned_by("company_id", "company")
            .field(FieldDefinition::new("amount", FieldType::Decimal).label("Amount"))
            .field(
                FieldDefinition::new("approver", FieldType::Party)
                    .label("Approver")
                    .path("approver_id"),
            )
    }
}

impl SoftDeletable for PurchaseRequest {}

impl HasApprovals for PurchaseRequest {}

fn app() -> Application {
    common::configure_with(common::provider().subject::<PurchaseRequest>())
        .with_providers(|providers| {
            providers.add(
                ApprovalsServiceProvider::new()
                    .approver::<common::User>()
                    .approvable::<PurchaseRequest>(),
            );
        })
        .create()
}

#[laravel::test(app = app)]
async fn the_readme_example_works(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let company = common::company("Acme").await?;
    let team = common::r(&company);
    let admin = common::user("Admin").await?;
    let approver = common::user("Grace").await?;
    let request = create!(PurchaseRequest {
        company_id: Some(company.id),
        amount: Some(900.0),
        approver_id: Some(approver.id)
    })
    .await?;

    let workflows = workflows().await;
    workflows
        .definitions()
        .create(
            "purchase-approval",
            "Purchase approval",
            Some("purchase_request".into()),
            Some(team.clone()),
        )
        .await?;
    let graph = workflows
        .graph()
        .trigger("start", Trigger::manual([]))
        .condition("check", When::field("subject.amount").gt("500"))
        .approval(
            "approve",
            &[Party::field("subject.approver")],
            "any",
            &[],
            None,
            None,
            &[],
        )
        .end("done", None, None)
        .connect("start", "check", &[])
        .connect("check", "approve", &["true"])
        .connect("check", "done", &["false"])
        .connect("approve", "done", &["approved", "rejected", "expired"]);
    let definition = workflows.definition("purchase-approval", Some(team.clone()));
    definition.edit_with(&graph, None).await?;
    definition.publish(Some(common::r(&admin))).await?;

    let result = definition
        .start(Some(host(request.clone())))
        .idempotency_key(Some(format!("submit:{}", request.id)))
        .dispatch()
        .await?;
    let instance = result.instance.ok_or_else(|| laravel::Error::msg("not started"))?;
    assert_eq!(instance.status, InstanceStatus::Waiting);
    assert_eq!(instance.current_node_id.as_deref(), Some("approve"));

    // The approver decides: the resolved round signals the waiting step.
    approvals_for_rust_laravel::approvals()
        .await?
        .approve(approvals_for_rust_laravel::Approve::new(
            common::r(&request),
            common::r(&approver),
        ))
        .await?;
    let instance = workflows
        .instances()
        .find(&instance.ulid)
        .await?
        .ok_or_else(|| laravel::Error::msg("gone"))?;
    assert_eq!(instance.status, InstanceStatus::Completed);
    let steps = workflows.instances().steps(&instance).await?;
    assert_eq!(
        steps
            .iter()
            .find(|run| run.node_id == "approve")
            .and_then(|run| run.outcome.clone())
            .as_deref(),
        Some("approved")
    );
    Ok(())
}

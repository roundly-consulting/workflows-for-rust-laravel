//! A condition wait re-checks when a column a field is read from changes, even when the host
//! reads the field through `workflow_field` (PHP `ConditionWaits::affectedBy` follows a
//! relation's foreign key).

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

use laravel::model::{create, model, update};
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::database::SoftDeletable;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Value, json};
use workflows_for_rust_laravel::enums::{FieldType, InstanceStatus};
use workflows_for_rust_laravel::subjects::{FieldDefinition, SubjectType, WorkflowSubject, host};
use workflows_for_rust_laravel::values::Resolved;
use workflows_for_rust_laravel::workflows;

use common::{graph, node, published};

/// A gadget whose `approver` party is read from `owner_id` by the host, with no relation-path
/// field on the type.
#[model(table = "gadgets", morph = "assignable")]
struct Assignable {
    id: i64,
    owner_id: Option<i64>,
    created_at: Option<Timestamp>,
    updated_at: Option<Timestamp>,
}

impl SoftDeletable for Assignable {}

impl WorkflowSubject for Assignable {
    fn workflow_type() -> SubjectType {
        SubjectType::new("assignable")
            .label("Assignable")
            .field(FieldDefinition::new("approver", FieldType::Party).label("Approver"))
    }

    #[allow(clippy::unused_async_trait_impl)] // the trait method is async
    async fn workflow_field(&self, field: &FieldDefinition) -> laravel::Result<Resolved> {
        Ok(match (field.name.as_str(), self.owner_id) {
            ("approver", Some(id)) => Resolved::Model(ModelRef::new("user", id)),
            _ => Resolved::Null,
        })
    }
}

fn app() -> Application {
    common::configure_with(common::provider().subject::<Assignable>()).create()
}

#[laravel::test(app = app)]
async fn a_condition_on_a_host_read_field_rechecks_when_its_column_changes(app: Application) -> laravel::Result<()> {
    app.travel_to("2026-11-04T10:00:00Z".parse::<Timestamp>().expect("instant"));
    let flow = graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node(
                "wait",
                "wait",
                json!({"condition": {"field": "subject.approver", "op": "empty"}}),
            ),
            node("done", "end", json!([])),
        ],
        &[("start", "wait", None), ("wait", "done", Some("met"))],
        Value::Null,
    );
    published("flow", flow, None, Some("assignable")).await?;
    let ada = common::user("Ada").await?;
    let mut item = create!(Assignable { owner_id: Some(ada.id) }).await?;
    let instance = workflows()
        .await
        .definition("flow", None)
        .start(Some(host(item.clone())))
        .dispatch()
        .await?
        .instance
        .expect("instance");
    let status = |ulid: String| async move {
        workflows()
            .await
            .instances()
            .find(&ulid)
            .await
            .ok()
            .flatten()
            .map(|instance| instance.status)
    };
    assert_eq!(status(instance.ulid.clone()).await, Some(InstanceStatus::Waiting));
    update!(item { owner_id: None }).await?;
    assert_eq!(status(instance.ulid.clone()).await, Some(InstanceStatus::Completed));
    Ok(())
}

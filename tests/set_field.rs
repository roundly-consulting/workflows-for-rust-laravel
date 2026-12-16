//! `set_field` on every field type (the PHP `SetFieldStep::normalize` and the typed write): a
//! `Gadget` subject with one writable field per type.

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

use laravel::model::{create, model};
use laravel::numeric::Decimal;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use laravel::time::civil::Date;
use package_toolkit_for_rust_laravel::database::SoftDeletable;
use serde_json::{Value, json};
use workflows_for_rust_laravel::enums::{FieldType, InstanceStatus, ValidationCode};
use workflows_for_rust_laravel::subjects::{FieldDefinition, SubjectType, WorkflowSubject, host};
use workflows_for_rust_laravel::workflows;

use common::{graph, node, published};

#[model(morph = "gadget")]
struct Gadget {
    id: i64,
    name: Option<String>,
    count: Option<i64>,
    price: Option<Decimal>,
    active: Option<bool>,
    due_on: Option<Date>,
    starts_at: Option<Timestamp>,
    kind: Option<String>,
    owner_id: Option<i64>,
    created_at: Option<Timestamp>,
    updated_at: Option<Timestamp>,
}

impl SoftDeletable for Gadget {}

impl WorkflowSubject for Gadget {
    fn workflow_type() -> SubjectType {
        let writable = |name: &str, kind: FieldType| FieldDefinition::new(name, kind).label(name).writable();
        SubjectType::new("gadget")
            .label("Gadget")
            .field(writable("name", FieldType::String))
            .field(writable("count", FieldType::Integer))
            .field(writable("price", FieldType::Decimal))
            .field(writable("active", FieldType::Boolean))
            .field(writable("due_on", FieldType::Date))
            .field(writable("starts_at", FieldType::Datetime))
            .field(writable("kind", FieldType::Enum).options(["a", "b"]))
            .field(writable("owner", FieldType::Party).path("owner_id"))
            .field(FieldDefinition::new("tags", FieldType::List).label("Tags").writable())
    }

    #[allow(clippy::unused_async_trait_impl)] // the trait method is async
    async fn workflow_can(
        &self,
        _user: Option<&package_toolkit_for_rust_laravel::reference::ModelRef>,
        _ability: &str,
    ) -> bool {
        true
    }
}

fn app() -> Application {
    common::configure_with(common::provider().subject::<Gadget>()).create()
}

fn freeze(app: &Application) {
    app.travel_to("2026-11-04T10:00:00Z".parse::<Timestamp>().expect("instant"));
}

fn write(field: &str, value: Value) -> Value {
    graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node(
                "set",
                "set_field",
                json!({"field": format!("subject.{field}"), "value": value}),
            ),
            node("done", "end", json!([])),
        ],
        &[("start", "set", None), ("set", "done", None)],
        Value::Null,
    )
}

async fn invalid(field: &str, value: Value) -> bool {
    workflows()
        .await
        .versions()
        .validate(write(field, value), Some("gadget".into()), None)
        .await
        .expect("validates")
        .has(ValidationCode::InvalidValue, Some("set"))
}

/// Publishes a draft without validation's value check (a stored graph), runs it, and returns
/// the gadget after the write and the instance status.
async fn run(key: &str, field: &str, value: Value) -> laravel::Result<(Gadget, InstanceStatus, Option<String>)> {
    published(key, write(field, json!(null)), None, Some("gadget")).await?;
    let definition = workflows().await.definition(key, None).model().await?;
    laravel::db::table("workflow_versions")
        .filter(
            laravel::db::col("id").eq(definition
                .current_version_id
                .unwrap_or_else(workflows_for_rust_laravel::unsaved_id)),
        )
        .update(laravel::db::Values::new().set("graph", write(field, value)))
        .await?;
    let gadget = create!(Gadget {}).await?;
    let instance = workflows()
        .await
        .definition(key, None)
        .start(Some(host(gadget.clone())))
        .dispatch()
        .await?
        .instance
        .expect("instance");
    let instance = workflows()
        .await
        .instances()
        .find(&instance.ulid)
        .await?
        .expect("instance");
    let fresh = Gadget::query()
        .filter(Gadget::id.eq(gadget.id))
        .first()
        .await?
        .expect("gadget");
    Ok((fresh, instance.status, instance.failure_code))
}

#[laravel::test(app = app)]
async fn validates_a_literal_against_the_field_type(app: Application) -> laravel::Result<()> {
    freeze(&app);
    for (field, value) in [
        ("name", json!("x")),
        ("name", json!(5)),
        ("count", json!(7)),
        ("count", json!("-12")),
        ("price", json!("12.50")),
        ("price", json!(3)),
        ("active", json!(true)),
        ("due_on", json!("2026-11-05")),
        ("starts_at", json!("2026-11-05T08:00:00Z")),
        ("kind", json!("a")),
        ("name", Value::Null),
        ("due_on", json!({"relative": "P1D"})),
    ] {
        assert!(!invalid(field, value.clone()).await, "{field} {value}");
    }
    for (field, value) in [
        ("name", json!([1])),
        ("count", json!("1.5")),
        ("count", json!("-")),
        ("count", json!(1.5)),
        ("price", json!("abc")),
        ("active", json!("yes")),
        ("due_on", json!("someday")),
        ("kind", json!("c")),
        ("kind", json!(true)),
        ("owner", json!(1)),
        ("tags", json!(["a"])),
    ] {
        assert!(invalid(field, value.clone()).await, "{field} {value}");
    }
    Ok(())
}

#[laravel::test(app = app)]
async fn writes_each_field_type(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let (gadget, status, _) = run("name", "name", json!(42)).await?;
    assert_eq!(status, InstanceStatus::Completed);
    assert_eq!(gadget.name.as_deref(), Some("42"));
    let (gadget, _, _) = run("count", "count", json!("-12")).await?;
    assert_eq!(gadget.count, Some(-12));
    let (gadget, _, _) = run("price", "price", json!("12.50")).await?;
    assert_eq!(
        gadget
            .price
            .map(|price| price.to_string())
            .as_deref()
            .map(|text| text.trim_end_matches('0').trim_end_matches('.').to_owned()),
        Some("12.5".to_owned())
    );
    let (gadget, _, _) = run("active", "active", json!(true)).await?;
    assert_eq!(gadget.active, Some(true));
    let (gadget, _, _) = run("due_on", "due_on", json!("2026-11-05")).await?;
    assert_eq!(
        gadget.due_on.map(|date| date.to_string()).as_deref(),
        Some("2026-11-05")
    );
    let (gadget, _, _) = run("starts_at", "starts_at", json!("2026-11-05T08:00:00Z")).await?;
    assert_eq!(
        gadget.starts_at,
        Some("2026-11-05T08:00:00Z".parse::<Timestamp>().expect("instant"))
    );
    let (gadget, _, _) = run("relative", "starts_at", json!({"relative": "PT2H"})).await?;
    assert_eq!(
        gadget.starts_at,
        Some("2026-11-04T12:00:00Z".parse::<Timestamp>().expect("instant"))
    );
    let (gadget, _, _) = run("kind", "kind", json!("b")).await?;
    assert_eq!(gadget.kind.as_deref(), Some("b"));
    let (gadget, _, _) = run("cleared", "name", Value::Null).await?;
    assert_eq!(gadget.name, None);
    Ok(())
}

#[laravel::test(app = app)]
async fn fails_invalid_value_for_a_value_that_does_not_fit_at_run_time(app: Application) -> laravel::Result<()> {
    freeze(&app);
    for (key, field, value) in [
        ("count", "count", json!("many")),
        ("tags", "tags", json!(["a"])),
        ("owner", "owner", json!(1)),
        ("ref", "count", json!({"ref": "now"})),
    ] {
        let (_, status, code) = run(key, field, value).await?;
        assert_eq!(status, InstanceStatus::Failed, "{key}");
        assert_eq!(code.as_deref(), Some("invalid_value"), "{key}");
    }
    Ok(())
}

/// B5: a null write binds the column's own type, so PostgreSQL takes it for numeric, boolean,
/// date and timestamp columns (it refuses a `text` NULL there).
#[laravel::test(app = app)]
async fn clears_every_typed_column_with_null(app: Application) -> laravel::Result<()> {
    freeze(&app);
    for field in ["count", "price", "active", "due_on", "starts_at", "owner"] {
        let (_, status, failure) = run(&format!("clear-{field}"), field, Value::Null).await?;
        assert_eq!(status, InstanceStatus::Completed, "{field}: {failure:?}");
    }
    Ok(())
}

// Chat review #3: a date field keeps the calendar date of the workflow's timezone; only a
// datetime goes through UTC.
#[laravel::test(app = app)]
async fn a_date_keeps_the_workflow_timezones_calendar_date(app: Application) -> laravel::Result<()> {
    // 00:30 on 5 November in Bratislava.
    app.travel_to("2026-11-04T23:30:00Z".parse::<Timestamp>().expect("instant"));
    let flow = graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node(
                "set",
                "set_field",
                json!({"field": "subject.due_on", "value": {"ref": "now"}}),
            ),
            node("done", "end", json!([])),
        ],
        &[("start", "set", None), ("set", "done", None)],
        json!({"timezone": "Europe/Bratislava"}),
    );
    published("local", flow, None, Some("gadget")).await?;
    let gadget = create!(Gadget {}).await?;
    workflows()
        .await
        .definition("local", None)
        .start(Some(host(gadget.clone())))
        .dispatch()
        .await?;
    let fresh = Gadget::query()
        .filter(Gadget::id.eq(gadget.id))
        .first()
        .await?
        .expect("gadget");
    assert_eq!(fresh.due_on.map(|date| date.to_string()).as_deref(), Some("2026-11-05"));
    Ok(())
}

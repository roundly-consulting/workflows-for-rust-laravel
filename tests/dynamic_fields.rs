//! Per-owner dynamic fields, as the PHP twin's `UlidOwners/DynamicFieldsTest` (bigint keys: the
//! Rust twin ships bigint owners only). A `Ticket` subject owned by a `Tenant`, whose `fields`
//! column lists the extra fields its tickets carry in `custom`.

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

use laravel::model::{create, model, update};
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::database::SoftDeletable;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Value, json};
use workflows_for_rust_laravel::enums::{FieldType, ValidationCode};
use workflows_for_rust_laravel::subjects::{FieldDefinition, SubjectType, WorkflowSubject, host};
use workflows_for_rust_laravel::values::Resolved;
use workflows_for_rust_laravel::{WorkflowsError, workflows};

use common::{graph, node, published, r};

fn int_id(key: &package_toolkit_for_rust_laravel::reference::RefKey) -> Option<i64> {
    match key {
        package_toolkit_for_rust_laravel::reference::RefKey::Int(id) => Some(*id),
        package_toolkit_for_rust_laravel::reference::RefKey::String(_) => None,
    }
}

#[model(morph = "tenant")]
struct Tenant {
    id: i64,
    name: String,
    region: Option<String>,
    fields: Option<Value>,
    created_at: Option<Timestamp>,
    updated_at: Option<Timestamp>,
}

async fn tenant_fields(owner: Option<ModelRef>) -> Vec<FieldDefinition> {
    let Some(owner) = owner.filter(|owner| owner.kind == "tenant") else {
        return Vec::new();
    };
    let Some(id) = int_id(&owner.id) else {
        return Vec::new();
    };
    let Ok(Some(tenant)) = Tenant::query().filter(Tenant::id.eq(id)).first().await else {
        return Vec::new();
    };
    tenant
        .fields
        .and_then(|fields| fields.as_array().cloned())
        .unwrap_or_default()
        .iter()
        .map(|field| {
            let kind = if field["type"] == "integer" {
                FieldType::Integer
            } else {
                FieldType::String
            };
            FieldDefinition::new(field["name"].as_str().unwrap_or_default(), kind)
                .label(field["label"].as_str().unwrap_or_default())
                .writable()
        })
        .collect()
}

async fn region_field(owner: Option<ModelRef>) -> Vec<FieldDefinition> {
    let Some(id) = owner.and_then(|owner| int_id(&owner.id)) else {
        return Vec::new();
    };
    match Tenant::query().filter(Tenant::id.eq(id)).first().await {
        Ok(Some(tenant)) if tenant.region.is_some() => {
            vec![FieldDefinition::new("region", FieldType::String).label("Region")]
        }
        _ => Vec::new(),
    }
}

impl SoftDeletable for Tenant {}

impl WorkflowSubject for Tenant {
    fn workflow_type() -> SubjectType {
        SubjectType::new("tenant")
            .label("Tenant")
            .owner_type()
            .dynamic_fields(region_field)
    }
}

#[model(morph = "ticket")]
struct Ticket {
    id: i64,
    tenant_id: Option<i64>,
    title: Option<String>,
    requester_id: Option<i64>,
    custom: Option<Value>,
    created_at: Option<Timestamp>,
    updated_at: Option<Timestamp>,
}

impl SoftDeletable for Ticket {}

impl WorkflowSubject for Ticket {
    fn workflow_type() -> SubjectType {
        SubjectType::new("ticket")
            .label("Ticket")
            .owned_by("tenant_id", "tenant")
            .field(
                FieldDefinition::new("title", FieldType::String)
                    .label("Title")
                    .writable(),
            )
            .field(FieldDefinition::new("requester", FieldType::Party).label("Requester"))
            .dynamic_fields(tenant_fields)
    }

    #[allow(clippy::unused_async_trait_impl)] // the trait method is async
    async fn workflow_field(&self, field: &FieldDefinition) -> laravel::Result<Resolved> {
        Ok(match field.name.as_str() {
            "title" => Resolved::Json(self.title.clone().map_or(Value::Null, Value::String)),
            "requester" => self
                .requester_id
                .map_or(Resolved::Null, |id| Resolved::Model(ModelRef::new("user", id))),
            name => Resolved::Json(
                self.custom
                    .as_ref()
                    .and_then(|custom| custom.get(name))
                    .cloned()
                    .unwrap_or(Value::Null),
            ),
        })
    }

    #[allow(clippy::unused_async_trait_impl)] // the trait method is async
    async fn workflow_can(&self, _user: Option<&ModelRef>, _ability: &str) -> bool {
        true
    }
}

fn app() -> Application {
    common::configure_with(common::provider().subject::<Ticket>().subject::<Tenant>()).create()
}

fn freeze(app: &Application) {
    app.travel_to("2026-11-04T10:00:00Z".parse::<Timestamp>().expect("instant"));
}

async fn tenant(name: &str, fields: Value, region: Option<&str>) -> laravel::Result<Tenant> {
    create!(Tenant {
        name: name.to_owned(),
        fields: Some(fields),
        region: region.map(str::to_owned)
    })
    .await
}

async fn ticket(tenant: &Tenant, custom: Value) -> laravel::Result<Ticket> {
    create!(Ticket {
        tenant_id: Some(tenant.id),
        title: Some("Help".to_owned()),
        custom: Some(custom)
    })
    .await
}

fn branching(when: Value) -> Value {
    graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node("check", "condition", json!({"when": when})),
            node("high", "end", json!([])),
            node("low", "end", json!([])),
        ],
        &[
            ("start", "check", None),
            ("check", "high", Some("true")),
            ("check", "low", Some("false")),
        ],
        Value::Null,
    )
}

fn score() -> Value {
    json!([{"name": "score", "type": "integer", "label": "Score"}])
}

#[laravel::test(app = app)]
async fn gives_each_owner_its_own_dynamic_fields_in_validation_and_the_pickers(
    app: Application,
) -> laravel::Result<()> {
    freeze(&app);
    let acme = tenant("Acme", score(), None).await?;
    let globex = tenant(
        "Globex",
        json!([{"name": "region_code", "type": "string", "label": "Region code"}]),
        None,
    )
    .await?;
    let graph = branching(json!({"field": "subject.score", "op": "gt", "value": 5}));
    let versions = workflows().await.versions();
    let for_acme = versions
        .validate(graph.clone(), Some("ticket".into()), Some(r(&acme)))
        .await?;
    let for_globex = versions
        .validate(graph, Some("ticket".into()), Some(r(&globex)))
        .await?;
    assert!(for_acme.valid(), "{for_acme:?}");
    assert!(for_globex.has(ValidationCode::UnknownField, Some("check")));
    let subjects = workflows().await.subjects();
    let acme_type = subjects.export("ticket", Some(&r(&acme))).await?;
    assert!(acme_type.get("score").is_some_and(|field| field.dynamic));
    assert!(acme_type.get("region_code").is_none());
    let globex_type = subjects.export("ticket", Some(&r(&globex))).await?;
    assert_eq!(
        globex_type.get("region_code").map(|field| field.kind),
        Some(FieldType::String)
    );
    assert!(globex_type.get("score").is_none());
    let names = |kind: &SubjectType| kind.fields.iter().map(|field| field.name.clone()).collect::<Vec<_>>();
    assert_eq!(names(&subjects.export("ticket", None).await?), ["title", "requester"]);
    assert_eq!(names(&acme_type), ["title", "requester", "score"]);
    let rendered = workflows_for_rust_laravel::resources::subject_type(&acme_type);
    assert_eq!(rendered["fields"].as_array().map(Vec::len), Some(3));
    assert!(format!("{acme_type:?}").contains("ticket"));
    Ok(())
}

#[laravel::test(app = app)]
async fn reads_dynamic_fields_through_the_model_and_the_owner_by_path_at_run_time(
    app: Application,
) -> laravel::Result<()> {
    freeze(&app);
    let acme = tenant("Acme", score(), Some("eu")).await?;
    published(
        "triage",
        branching(json!({"all": [
            {"field": "subject.score", "op": "gt", "value": 5},
            {"field": "owner.region", "op": "equals", "value": "eu"},
        ]})),
        Some(r(&acme)),
        Some("ticket"),
    )
    .await?;
    let owner = r(&acme);
    let start = |subject: Ticket| {
        let owner = owner.clone();
        async move {
            workflows()
                .await
                .definition("triage", Some(owner))
                .start(Some(host(subject)))
                .dispatch()
                .await
                .map(|started| started.instance.expect("instance"))
        }
    };
    let urgent = start(ticket(&acme, json!({"score": "9"})).await?).await?;
    let minor = start(ticket(&acme, json!({"score": 2})).await?).await?;
    let path = |instance| async move {
        workflows()
            .await
            .instances()
            .steps(&instance)
            .await
            .map(|runs| runs.into_iter().map(|run| run.node_id).collect::<Vec<_>>())
    };
    assert_eq!(path(urgent.clone()).await?, ["start", "check", "high"]);
    assert_eq!(path(minor).await?, ["start", "check", "low"]);
    assert_eq!(urgent.owner_id, Some(acme.id));
    Ok(())
}

#[laravel::test(app = app)]
async fn refuses_another_owners_field_an_owner_only_field_app_wide_and_a_dynamic_write(
    app: Application,
) -> laravel::Result<()> {
    freeze(&app);
    let acme = tenant("Acme", score(), Some("eu")).await?;
    let globex = tenant("Globex", json!([]), None).await?;
    let workflows = workflows().await;
    workflows
        .definitions()
        .create("triage", "Triage", Some("ticket".into()), Some(r(&globex)))
        .await?;
    let handle = workflows.definition("triage", Some(r(&globex)));
    handle
        .edit(
            branching(json!({"field": "owner.region", "op": "equals", "value": "eu"})),
            None,
        )
        .await?;
    assert!(
        handle
            .validate()
            .await?
            .has(ValidationCode::UnknownField, Some("check"))
    );
    let versions = workflows.versions();
    assert!(
        versions
            .validate(
                branching(json!({"field": "subject.score", "op": "gt", "value": 1})),
                Some("ticket".into()),
                None
            )
            .await?
            .has(ValidationCode::UnknownField, Some("check"))
    );
    let write = graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node("set", "set_field", json!({"field": "subject.score", "value": 3})),
            node("done", "end", json!([])),
        ],
        &[("start", "set", None), ("set", "done", None)],
        Value::Null,
    );
    assert!(
        versions
            .validate(write, Some("ticket".into()), Some(r(&acme)))
            .await?
            .has(ValidationCode::FieldNotWritable, Some("set"))
    );
    let exported = workflows.subjects().export("ticket", Some(&r(&acme))).await?;
    assert!(exported.get("score").is_some_and(|field| !field.writable));
    Ok(())
}

#[laravel::test(app = app)]
async fn keeps_a_registered_field_when_a_dynamic_field_takes_its_name(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let acme = tenant(
        "Acme",
        json!([{"name": "title", "type": "integer", "label": "Shadow"}]),
        None,
    )
    .await?;
    let exported = workflows().await.subjects().export("ticket", Some(&r(&acme))).await?;
    let title = exported.get("title").expect("title");
    assert_eq!(title.kind, FieldType::String);
    assert!(title.writable);
    assert!(!title.dynamic);
    // Resolved once, a type carries no resolver: resolving it again changes nothing.
    assert!(!exported.has_dynamic_fields());
    let other = tenant("Other", json!([]), None).await?;
    let again = exported.for_owner(Some(&r(&other))).await?;
    assert_eq!(again.get("title").map(|field| field.label.as_str()), Some("Title"));
    Ok(())
}

#[laravel::test(app = app)]
async fn refuses_a_resolver_that_returns_a_badly_named_field(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let broken = SubjectType::new("broken")
        .dynamic_fields(|_owner| async { vec![FieldDefinition::new("Bad Name", FieldType::String).label("Bad")] });
    let error = broken.for_owner(None).await.expect_err("refused");
    assert!(matches!(error, WorkflowsError::InvalidConfiguration(_)));
    assert!(error.to_string().contains("[broken]"), "{error}");
    Ok(())
}

#[laravel::test(app = app)]
async fn treats_every_change_of_a_subject_with_dynamic_fields_as_a_possible_condition_change(
    app: Application,
) -> laravel::Result<()> {
    freeze(&app);
    let acme = tenant("Acme", score(), None).await?;
    published(
        "watch",
        graph(
            vec![
                node("start", "trigger", json!({"trigger": "manual"})),
                node(
                    "wait",
                    "wait",
                    json!({"condition": {"field": "subject.score", "op": "gt", "value": 3}, "poll": "PT1H"}),
                ),
                node("done", "end", json!([])),
            ],
            &[("start", "wait", None), ("wait", "done", Some("met"))],
            Value::Null,
        ),
        Some(r(&acme)),
        Some("ticket"),
    )
    .await?;
    let mut subject = ticket(&acme, json!({"score": 1})).await?;
    let instance = workflows()
        .await
        .definition("watch", Some(r(&acme)))
        .start(Some(host(subject.clone())))
        .dispatch()
        .await?
        .instance
        .expect("instance");
    update!(subject {
        custom: Some(json!({"score": 4}))
    })
    .await?;
    let fresh = workflows()
        .await
        .instances()
        .find(&instance.ulid)
        .await?
        .expect("instance");
    assert_eq!(fresh.status.as_str(), "completed");
    Ok(())
}

/// B27: a dynamic-fields failure is an error, never a report of `unknown_field`s.
#[laravel::test(app = app)]
async fn validation_surfaces_a_failing_dynamic_fields_resolver(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let acme = tenant(
        "Acme",
        json!([{"name": "Bad Name", "type": "string", "label": "Bad"}]),
        None,
    )
    .await?;
    let result = workflows()
        .await
        .versions()
        .validate(
            branching(json!({"field": "subject.title", "op": "equals", "value": "x"})),
            Some("ticket".into()),
            Some(r(&acme)),
        )
        .await;
    assert!(
        matches!(result, Err(WorkflowsError::InvalidConfiguration(_))),
        "{result:?}"
    );
    Ok(())
}

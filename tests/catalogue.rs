//! The step catalogue, as the PHP twin's `Feature/CatalogueTest`.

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

use std::sync::Arc;

use laravel::testing::prelude::*;
use serde_json::{Value, json};
use workflows_for_rust_laravel::async_trait;
use workflows_for_rust_laravel::steps::{StepContext, StepOutcome, StepResult, StepType};
use workflows_for_rust_laravel::{WorkflowsError, workflows};

/// A host step type with a chosen key and schema.
struct Host {
    key: String,
    schema: Value,
}

fn host(key: &str, schema: Value) -> Arc<dyn StepType> {
    Arc::new(Host {
        key: key.to_owned(),
        schema,
    })
}

#[async_trait]
impl StepType for Host {
    fn key(&self) -> String {
        self.key.clone()
    }

    fn label(&self) -> String {
        "Host".to_owned()
    }

    fn config_schema(&self) -> Value {
        self.schema.clone()
    }

    fn has_side_effects(&self) -> bool {
        false
    }

    async fn handle(&self, _context: &StepContext) -> StepOutcome {
        Ok(StepResult::complete("next", serde_json::Map::new()))
    }
}

#[laravel::test(app = common::create)]
async fn requires_host_step_keys_to_be_namespaced_and_never_a_built_in_key(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let long = format!("{}.b1234", "a".repeat(60));
    for key in ["create_task", "approval", "notify", "Acme.Task", "acme.", long.as_str()] {
        let refused = workflows()
            .await
            .catalogue()
            .register(host(key, json!({"type": "object"})))
            .await;
        assert!(
            matches!(refused, Err(WorkflowsError::InvalidStepType { .. })),
            "{key}: {refused:?}"
        );
    }
    Ok(())
}

#[laravel::test(app = common::create)]
async fn accepts_the_same_type_again_and_refuses_another_for_the_same_key(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let catalogue = workflows().await.catalogue();
    catalogue.register(Arc::new(common::steps::CreateTaskStep)).await?;
    let refused = catalogue
        .register(host("acme.create_task", json!({"type": "object"})))
        .await;
    assert!(
        matches!(refused, Err(WorkflowsError::DuplicateStepType { .. })),
        "{refused:?}"
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn sees_host_step_types_and_refuses_an_invalid_schema_pattern(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let catalogue = workflows().await.catalogue();
    assert!(catalogue.has("acme.create_task").await);
    assert!(catalogue.find("acme.spy").await.is_some());
    assert!(catalogue.all().await.iter().any(|step| step.key() == "delay"));
    let refused = catalogue
        .register(host("acme.bad", json!({"type": "string", "pattern": "("})))
        .await;
    assert!(
        matches!(&refused, Err(WorkflowsError::InvalidStepType { .. })) && format!("{refused:?}").contains("attern"),
        "{refused:?}"
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn exports_every_type_with_its_schema_outcomes_and_availability(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let export = workflows().await.catalogue().export().await;
    let find = |key: &str| export.types.iter().find(|entry| entry.key == key);
    let condition = find("condition").expect("condition");
    assert_eq!(
        condition
            .outcomes
            .iter()
            .map(|outcome| outcome.key.clone())
            .collect::<Vec<_>>(),
        ["true", "false"]
    );
    let rendered = workflows_for_rust_laravel::resources::catalogue_entry(condition);
    assert_eq!(
        rendered["outcomes"],
        json!([
            {"key": "true", "label": "True", "required": true},
            {"key": "false", "label": "False", "required": true},
        ])
    );
    assert_eq!(condition.config_schema["required"], json!(["when"]));
    #[cfg(not(feature = "lifecycle"))]
    {
        let transition = find("transition").expect("transition");
        assert!(!transition.available);
        assert_eq!(transition.package.as_deref(), Some("lifecycle-for-rust-laravel"));
    }
    for key in ["value", "party", "parties", "duration", "condition", "field"] {
        assert!(export.definitions.contains_key(key), "{key}");
    }
    assert!(find("nope").is_none());
    Ok(())
}

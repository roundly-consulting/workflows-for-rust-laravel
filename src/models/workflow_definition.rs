use laravel::model::{Faker, IntoCreate, create, factory, model};
use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::reference::ModelRef;

use crate::enums::DefinitionStatus;

/// A workflow definition (`workflow_definitions`): a key per owner scope.
#[model(table = "workflow_definitions", hooks)]
pub struct WorkflowDefinition {
    /// The key.
    pub id: crate::keys::WorkflowId,
    /// The definition key (`purchase-approval`).
    pub key: String,
    /// The name.
    pub name: String,
    /// The description.
    pub description: Option<String>,
    /// The owner's morph name.
    pub owner_type: Option<String>,
    /// The owner's key.
    pub owner_id: Option<crate::keys::OwnerKey>,
    /// `type:id`, or `*` for app-wide definitions.
    pub owner_scope: String,
    /// The subject type it runs on.
    pub subject_key: Option<String>,
    /// Draft, active or retired.
    pub status: DefinitionStatus,
    /// The published version that starts new instances.
    pub current_version_id: Option<crate::keys::WorkflowId>,
    /// The inbound webhook id (a lowercase ULID).
    pub webhook_id: Option<String>,
    /// Created.
    pub created_at: Option<Timestamp>,
    /// Updated.
    pub updated_at: Option<Timestamp>,
    /// Soft-deleted.
    pub deleted_at: Option<Timestamp>,
}

impl laravel::model::Hooks for WorkflowDefinition {
    async fn creating(draft: &mut laravel::model::Draft<Self>) -> laravel::Result<()> {
        crate::keys::mint(draft, Self::id).await
    }
}

impl WorkflowDefinition {
    /// Whether it starts new instances.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.status == DefinitionStatus::Active && self.current_version_id.is_some() && self.deleted_at.is_none()
    }

    /// The owner, `None` for app-wide definitions.
    #[must_use]
    pub fn owner(&self) -> Option<ModelRef> {
        match (&self.owner_type, self.owner_id) {
            (Some(kind), Some(id)) => Some(ModelRef::new(kind.clone(), id)),
            _ => None,
        }
    }
}

/// Builds draft definitions.
#[factory(WorkflowDefinition)]
pub struct WorkflowDefinitionFactory;

impl WorkflowDefinitionFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<WorkflowDefinition> {
        let now = crate::time::now();
        create!(WorkflowDefinition {
            key: format!("flow-{}", fake.number(1_i64..=1_000_000)),
            name: "Flow",
            owner_scope: "*",
            status: DefinitionStatus::Draft,
            created_at: Some(now),
            updated_at: Some(now),
        })
    }
}

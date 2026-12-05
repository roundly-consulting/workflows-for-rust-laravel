use laravel::model::{BelongsTo, Faker, IntoCreate, create, factory, model};
use laravel::time::Timestamp;
use serde_json::Value;

use crate::models::WorkflowDefinition;

/// A logged dry run (`workflow_dry_runs`).
#[model(table = "workflow_dry_runs")]
pub struct WorkflowDryRun {
    /// The key.
    pub id: i64,
    /// The definition.
    pub definition_id: i64,
    /// The version simulated.
    pub version_id: Option<i64>,
    /// The owner's morph name.
    pub owner_type: Option<String>,
    /// The owner's key.
    pub owner_id: Option<i64>,
    /// The subject's morph name.
    pub subject_type: Option<String>,
    /// The subject's key.
    pub subject_id: Option<i64>,
    /// The input.
    pub input: Option<Value>,
    /// The result.
    pub result: Value,
    /// Who asked (morph name).
    pub requester_type: Option<String>,
    /// Who asked (key).
    pub requester_id: Option<i64>,
    /// Created.
    pub created_at: Option<Timestamp>,
    /// Updated.
    pub updated_at: Option<Timestamp>,
    /// Soft-deleted.
    pub deleted_at: Option<Timestamp>,

    /// The definition.
    #[belongs_to]
    pub definition: BelongsTo<WorkflowDefinition>,
}

/// Builds logged dry runs.
#[factory(WorkflowDryRun)]
pub struct WorkflowDryRunFactory;

impl WorkflowDryRunFactory {
    fn definition(_fake: &mut Faker) -> impl IntoCreate<WorkflowDryRun> {
        let now = crate::time::now();
        create!(WorkflowDryRun {
            definition: WorkflowDefinition::factory(),
            input: Some(serde_json::json!([])),
            result: serde_json::json!({"valid": true, "started": true, "path": []}),
            created_at: Some(now),
            updated_at: Some(now),
        })
    }
}

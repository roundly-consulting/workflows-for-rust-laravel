use laravel::model::{Faker, IntoCreate, create, factory, model};
use laravel::time::Timestamp;
use serde_json::Value;

/// A ledger row (`workflow_idempotency_keys`): a start key (`start`) or a step effect
/// (`effect`), keyed by a SHA-256 digest.
#[model(table = "workflow_idempotency_keys")]
pub struct WorkflowIdempotencyKey {
    /// The key.
    pub id: i64,
    /// `start` or `effect`.
    pub scope: String,
    /// The digest.
    pub key: String,
    /// The definition (start keys).
    pub definition_id: Option<i64>,
    /// The instance.
    pub instance_id: Option<i64>,
    /// The recorded result.
    pub result: Option<Value>,
    /// When it lapses (start keys).
    pub expires_at: Option<Timestamp>,
    /// Created.
    pub created_at: Option<Timestamp>,
}

/// Builds effect rows.
#[factory(WorkflowIdempotencyKey)]
pub struct WorkflowIdempotencyKeyFactory;

impl WorkflowIdempotencyKeyFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<WorkflowIdempotencyKey> {
        let seed = fake.number(1_i64..=1_000_000_000).to_string();
        create!(WorkflowIdempotencyKey {
            scope: "effect",
            key: crate::graph::checksum(&Value::String(seed)),
            result: Some(serde_json::json!({"value": null})),
            created_at: Some(crate::time::now()),
        })
    }
}

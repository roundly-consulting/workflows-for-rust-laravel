use laravel::model::{BelongsTo, Faker, IntoCreate, create, factory, model};
use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value};

use crate::enums::{ActorMode, InstanceStatus, TriggerType};
use crate::failure::FailureCode;
use crate::models::{WorkflowDefinition, WorkflowVersion};

/// A run of a version (`workflow_instances`).
#[model(table = "workflow_instances", hooks)]
pub struct WorkflowInstance {
    /// The key.
    pub id: crate::keys::WorkflowId,
    /// The public id (ULID).
    pub ulid: String,
    /// The definition.
    pub definition_id: crate::keys::WorkflowId,
    /// The version it runs.
    pub version_id: crate::keys::WorkflowId,
    /// The owner's morph name.
    pub owner_type: Option<String>,
    /// The owner's key.
    pub owner_id: Option<crate::keys::OwnerKey>,
    /// The subject type key.
    pub subject_key: Option<String>,
    /// The subject's morph name.
    pub subject_type: Option<String>,
    /// The subject's key.
    pub subject_id: Option<crate::keys::SubjectKey>,
    /// How it started.
    pub trigger_type: TriggerType,
    /// The event key, webhook id or schedule it started from.
    pub trigger_key: Option<String>,
    /// `{input, trigger}`.
    pub trigger_payload: Option<Value>,
    /// The start idempotency digest.
    pub idempotency_digest: Option<String>,
    /// Running, waiting, completed, failed or cancelled.
    pub status: InstanceStatus,
    /// The node it is at.
    pub current_node_id: Option<String>,
    /// Steps run so far.
    #[default]
    pub steps_count: i64,
    /// `start_workflow` nesting.
    #[default]
    pub depth: i64,
    /// The instance that started it.
    pub parent_instance_id: Option<crate::keys::WorkflowId>,
    /// The step that started it.
    pub parent_step_run_id: Option<crate::keys::WorkflowId>,
    /// The root of its tree.
    pub root_instance_id: Option<crate::keys::WorkflowId>,
    /// System or on behalf of the starter.
    pub actor_mode: ActorMode,
    /// Who started it (morph name).
    pub starter_type: Option<String>,
    /// Who started it (key).
    pub starter_id: Option<crate::keys::UserKey>,
    /// Why it failed (`code` or `code:detail`).
    pub failure_code: Option<String>,
    /// The failure message.
    pub failure_message: Option<String>,
    /// The node it failed at.
    pub failed_node_id: Option<String>,
    /// The failing step's details.
    pub failure_details: Option<Value>,
    /// Started.
    pub started_at: Option<Timestamp>,
    /// Ended.
    pub ended_at: Option<Timestamp>,
    /// Optimistic lock counter.
    #[default]
    pub lock_version: i64,
    /// Created.
    pub created_at: Option<Timestamp>,
    /// Updated.
    pub updated_at: Option<Timestamp>,
    /// Soft-deleted.
    pub deleted_at: Option<Timestamp>,

    /// The definition.
    #[belongs_to]
    pub definition: BelongsTo<WorkflowDefinition>,
    /// The version.
    #[belongs_to]
    pub version: BelongsTo<WorkflowVersion>,
}

impl laravel::model::Hooks for WorkflowInstance {
    async fn creating(draft: &mut laravel::model::Draft<Self>) -> laravel::Result<()> {
        crate::keys::mint(draft, Self::id).await
    }
}

impl WorkflowInstance {
    /// The failure code as a known code, `None` for a host code or no failure.
    #[must_use]
    pub fn failure(&self) -> Option<FailureCode> {
        self.failure_code.as_deref().and_then(FailureCode::from_stored)
    }

    /// The failing step's details, `None` when empty.
    #[must_use]
    pub fn details(&self) -> Option<Map<String, Value>> {
        self.failure_details
            .as_ref()
            .and_then(Value::as_object)
            .filter(|details| !details.is_empty())
            .cloned()
    }

    /// The owner.
    #[must_use]
    pub fn owner(&self) -> Option<ModelRef> {
        reference(self.owner_type.as_ref(), self.owner_id)
    }

    /// The subject.
    #[must_use]
    pub fn subject(&self) -> Option<ModelRef> {
        reference(self.subject_type.as_ref(), self.subject_id)
    }

    /// Who started it.
    #[must_use]
    pub fn starter(&self) -> Option<ModelRef> {
        reference(self.starter_type.as_ref(), self.starter_id)
    }

    /// The trigger payload's `input`.
    #[must_use]
    pub fn input(&self) -> Map<String, Value> {
        super::object(self.trigger_payload.as_ref().and_then(|payload| payload.get("input")))
    }

    /// The trigger payload's `trigger`.
    #[must_use]
    pub fn trigger(&self) -> Map<String, Value> {
        super::object(self.trigger_payload.as_ref().and_then(|payload| payload.get("trigger")))
    }

    /// The node ids this instance visited, in order (each visit once, retries collapsed).
    ///
    /// # Errors
    ///
    /// A query failure.
    pub async fn path(&self) -> laravel::Result<Vec<String>> {
        let runs: Vec<(String, i64)> = laravel::db::table("workflow_step_runs")
            .select(["node_id", "visit"])
            .filter(crate::models::StepRun::instance_id.eq(self.id))
            .order_by(crate::models::StepRun::id.asc())
            .get()
            .await?;
        let mut seen = std::collections::BTreeSet::new();
        Ok(runs
            .into_iter()
            .filter(|(node, visit)| seen.insert((node.clone(), *visit)))
            .map(|(node, _)| node)
            .collect())
    }
}

pub(crate) fn reference<K: Into<package_toolkit_for_rust_laravel::reference::RefKey>>(
    kind: Option<&String>,
    id: Option<K>,
) -> Option<ModelRef> {
    match (kind, id) {
        (Some(kind), Some(id)) => Some(ModelRef::new(kind.clone(), id)),
        _ => None,
    }
}

/// Builds running instances.
#[factory(WorkflowInstance)]
pub struct WorkflowInstanceFactory;

impl WorkflowInstanceFactory {
    fn definition(_fake: &mut Faker) -> impl IntoCreate<WorkflowInstance> {
        let now = crate::time::now();
        create!(WorkflowInstance {
            ulid: laravel::str::ulid().to_string(),
            definition: WorkflowDefinition::factory(),
            version: WorkflowVersion::factory(),
            trigger_type: TriggerType::Manual,
            status: InstanceStatus::Running,
            actor_mode: ActorMode::System,
            started_at: Some(now),
            created_at: Some(now),
            updated_at: Some(now),
        })
    }
}

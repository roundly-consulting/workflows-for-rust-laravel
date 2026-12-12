use laravel::model::{BelongsTo, Faker, IntoCreate, create, factory, model};
use laravel::time::Timestamp;
use serde_json::Value;

use crate::data::ReviewFlag;
use crate::enums::{ActorMode, TriggerType, VersionStatus};
use crate::error::WorkflowsError;
use crate::graph::{self, Graph};
use crate::models::WorkflowDefinition;

/// The columns a published version may still change.
pub const MUTABLE_WHEN_PUBLISHED: &[&str] = &["status", "schedule_cursor_at", "updated_at", "deleted_at"];

/// A version of a definition (`workflow_versions`): the mutable draft, or an immutable
/// published (or superseded) graph.
#[model(table = "workflow_versions", hooks)]
pub struct WorkflowVersion {
    /// The key.
    pub id: crate::keys::WorkflowId,
    /// The definition.
    pub definition_id: crate::keys::WorkflowId,
    /// 1, 2, …
    pub number: i64,
    /// Draft, published or superseded.
    pub status: VersionStatus,
    /// The graph schema id.
    pub schema_version: String,
    /// The graph document.
    pub graph: Value,
    /// The trigger node's config.
    pub trigger: Value,
    /// How it starts.
    pub trigger_type: TriggerType,
    /// The event key, webhook id or cron it starts from.
    pub trigger_key: Option<String>,
    /// System or on behalf of the starter.
    pub actor_mode: ActorMode,
    /// The graph settings.
    pub settings: Value,
    /// SHA-256 of the canonical graph.
    pub checksum: String,
    /// Import review flags left on a draft.
    pub review_flags: Option<Value>,
    /// When it was published.
    pub published_at: Option<Timestamp>,
    /// Who published it (morph name).
    pub publisher_type: Option<String>,
    /// Who published it (key).
    pub publisher_id: Option<crate::keys::UserKey>,
    /// The last schedule slot evaluated.
    pub schedule_cursor_at: Option<Timestamp>,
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

// `Hooks` declares its methods async.
#[allow(clippy::unused_async_trait_impl)]
impl laravel::model::Hooks for WorkflowVersion {
    async fn creating(draft: &mut laravel::model::Draft<Self>) -> laravel::Result<()> {
        crate::keys::mint(draft, Self::id).await
    }

    async fn updating(&mut self, changes: &laravel::model::Changes<Self>) -> laravel::Result<()> {
        if changes.old(WorkflowVersion::published_at).is_none() {
            return Ok(());
        }
        for column in changes.columns() {
            if !MUTABLE_WHEN_PUBLISHED.contains(&column) {
                return Err(WorkflowsError::PublishedVersionImmutable {
                    column: column.to_owned(),
                }
                .into());
            }
        }
        Ok(())
    }
}

impl WorkflowVersion {
    /// The parsed graph.
    #[must_use]
    pub fn parsed_graph(&self) -> Graph {
        graph::parse(&self.graph)
    }

    /// The import review flags still open.
    #[must_use]
    pub fn flags(&self) -> Vec<ReviewFlag> {
        self.review_flags
            .as_ref()
            .and_then(Value::as_array)
            .map_or_default(|flags| flags.iter().filter_map(ReviewFlag::from_value).collect())
    }

    /// Whether it was published.
    #[must_use]
    pub const fn is_published(&self) -> bool {
        self.published_at.is_some()
    }

    /// The graph settings.
    #[must_use]
    pub fn settings_map(&self) -> serde_json::Map<String, Value> {
        super::object(Some(&self.settings))
    }
}

/// Builds draft versions of the minimal graph.
#[factory(WorkflowVersion)]
pub struct WorkflowVersionFactory;

impl WorkflowVersionFactory {
    fn definition(_fake: &mut Faker) -> impl IntoCreate<WorkflowVersion> {
        let now = crate::time::now();
        let minimal = graph::minimal();
        create!(WorkflowVersion {
            definition: WorkflowDefinition::factory(),
            number: 1_i64,
            status: VersionStatus::Draft,
            schema_version: graph::SCHEMA,
            checksum: graph::checksum(&minimal),
            graph: minimal,
            trigger: serde_json::json!({"trigger": "manual"}),
            trigger_type: TriggerType::Manual,
            actor_mode: ActorMode::System,
            settings: serde_json::json!([]),
            created_at: Some(now),
            updated_at: Some(now),
        })
    }
}

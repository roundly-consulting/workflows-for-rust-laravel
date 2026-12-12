use crate::keys::WorkflowId;
use laravel::db;
use laravel::model::{create, update};
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::Value;

use super::drafts;
use crate::actions::versions::ValidateGraph;
use crate::data::{CreateDefinition as CreateDefinitionData, ReviewFlag, ValidationReport};
use crate::engine::definitions;
use crate::enums::{DefinitionStatus, TriggerType, VersionStatus};
use crate::error::{Result, WorkflowsError};
use crate::events::{DefinitionRetired, DraftSaved, VersionPublished};
use crate::graph;
use crate::models::{WorkflowDefinition, WorkflowVersion};
use crate::subjects::{scope, subjects};

/// `^[a-z0-9][a-z0-9._-]{0,99}$`.
pub(crate) fn valid_key(key: &str) -> bool {
    let bytes = key.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 100
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'_' | b'-'))
}

async fn reload(id: WorkflowId) -> Result<WorkflowDefinition> {
    WorkflowDefinition::query()
        .filter(WorkflowDefinition::id.eq(id))
        .filter(WorkflowDefinition::deleted_at.is_null())
        .first()
        .await?
        .ok_or_else(|| WorkflowsError::InvalidUsage("the definition is gone".to_owned()))
}

async fn lock(id: WorkflowId) -> laravel::Result<WorkflowDefinition> {
    // A trashed definition can't be saved or published (PHP's `firstOrFail` under `SoftDeletes`).
    WorkflowDefinition::query()
        .filter(WorkflowDefinition::id.eq(id))
        .filter(WorkflowDefinition::deleted_at.is_null())
        .lock_for_update()
        .first()
        .await?
        .ok_or_else(|| WorkflowsError::InvalidUsage("the definition is gone".to_owned()).into())
}

/// Creates a definition with an empty draft.
#[derive(Debug, Clone, Copy, Default)]
pub struct CreateDefinition;

impl CreateDefinition {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Creates the definition `data.key`.
    ///
    /// # Errors
    ///
    /// An invalid or taken key, an unknown subject type, or a query failure.
    pub async fn execute(&self, data: CreateDefinitionData) -> Result<WorkflowDefinition> {
        if !valid_key(&data.key) {
            return Err(WorkflowsError::InvalidDefinitionKey { key: data.key });
        }
        if let Some(subject_type) = &data.subject_type {
            subjects().await.get(subject_type)?;
        }
        crate::actions::instances::assert_key("owner", data.owner.as_ref())?;
        db::transaction(async |_| {
            let existing = definitions::query(data.owner.as_ref(), true)
                .filter(WorkflowDefinition::key.eq(data.key.clone()))
                .lock_for_update()
                .first()
                .await?;
            if let Some(existing) = existing {
                return Err(WorkflowsError::DefinitionKeyTaken {
                    key: data.key.clone(),
                    trashed: existing.deleted_at.is_some(),
                }
                .into());
            }
            let definition = create!(WorkflowDefinition {
                key: data.key.clone(),
                name: data.name.clone(),
                description: data.description.clone(),
                owner_type: data.owner.as_ref().map(|owner| owner.kind.clone()),
                owner_id: data.owner.as_ref().and_then(crate::keys::owner),
                owner_scope: scope(data.owner.as_ref()),
                subject_key: data.subject_type.clone(),
                status: DefinitionStatus::Draft,
            })
            .await?;
            drafts::create(&definition, 1, &graph::minimal()).await?;
            Ok(definition)
        })
        .await
        .map_err(WorkflowsError::lift)
    }
}

/// Saves the draft graph (optimistically locked by its checksum).
#[derive(Debug, Clone, Copy, Default)]
pub struct SaveDraft;

impl SaveDraft {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Saves `graph` as the draft; `expected_checksum` guards against a concurrent edit.
    ///
    /// # Errors
    ///
    /// A structurally invalid graph, a checksum conflict, or a query failure.
    pub async fn execute(
        &self,
        definition: &WorkflowDefinition,
        raw: &Value,
        expected_checksum: Option<&str>,
    ) -> Result<WorkflowVersion> {
        let structural = graph::structure(raw);
        if !structural.is_empty() {
            return Err(WorkflowsError::InvalidGraph(Box::new(ValidationReport::new(
                structural,
            ))));
        }
        let draft = db::transaction(async |_| {
            let locked = lock(definition.id).await?;
            let mut draft = drafts::find_or_create(&locked).await?;
            if expected_checksum.is_some_and(|expected| expected != draft.checksum) {
                return Err(WorkflowsError::DraftConflict {
                    key: locked.key.clone(),
                }
                .into());
            }
            let before = draft.graph.clone();
            let flags = remaining_flags(&draft.flags(), &before, raw);
            drafts::refill(&mut draft, raw, drafts::stored_flags(&flags)).await?;
            Ok(draft)
        })
        .await
        .map_err(WorkflowsError::lift)?;
        // The draft is saved: a failing host listener is reported, not returned (a retry would
        // only meet `DraftConflict`).
        if let Err(error) = (DraftSaved {
            definition: definition.clone(),
            version: draft.clone(),
        })
        .dispatch()
        .await
        {
            laravel::report(error);
        }
        Ok(draft)
    }
}

fn remaining_flags(flags: &[ReviewFlag], before: &Value, after: &Value) -> Vec<ReviewFlag> {
    flags
        .iter()
        .filter(|flag| {
            let old = at(before, &flag.node, &flag.path);
            let new = at(after, &flag.node, &flag.path);
            new.is_none_or(|new| Some(new) == old)
        })
        .cloned()
        .collect()
}

fn at<'a>(graph: &'a Value, node: &str, path: &str) -> Option<&'a Value> {
    let dotted = path.trim_matches('/').replace('/', ".");
    if node.is_empty() || node == "*" {
        return crate::php::get(graph, &dotted).filter(|value| !value.is_null());
    }
    let nodes = graph.get("nodes")?.as_array()?;
    let found = nodes
        .iter()
        .find(|candidate| candidate.get("id").and_then(Value::as_str) == Some(node))?;
    crate::php::get(found, &dotted).filter(|value| !value.is_null())
}

/// Publishes the draft (validated) and makes the definition active.
#[derive(Debug, Clone, Copy, Default)]
pub struct PublishVersion;

impl PublishVersion {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Publishes the draft as `by`.
    ///
    /// # Errors
    ///
    /// No draft, an invalid graph ([`WorkflowsError::InvalidGraph`] with the report), or a
    /// query failure.
    pub async fn execute(&self, definition: &WorkflowDefinition, by: Option<ModelRef>) -> Result<WorkflowVersion> {
        crate::actions::instances::assert_key("user", by.as_ref())?;
        db::transaction(async |_| {
            let mut locked = lock(definition.id).await?;
            let Some(mut draft) = drafts::find(&locked).await? else {
                return Err(WorkflowsError::NothingToPublish {
                    key: locked.key.clone(),
                }
                .into());
            };
            let report = ValidateGraph::new()
                .execute(
                    &draft.graph,
                    locked.subject_key.as_deref(),
                    locked.owner().as_ref(),
                    &draft.flags(),
                    Some(&locked.key),
                )
                .await?;
            if !report.valid() {
                return Err(WorkflowsError::InvalidGraph(Box::new(report)).into());
            }
            let now = crate::time::now();
            if let Some(mut previous) = definitions::current_version(&locked).await? {
                update!(previous {
                    status: VersionStatus::Superseded
                })
                .await?;
            }
            update!(draft {
                status: VersionStatus::Published,
                published_at: Some(now),
                publisher_type: by.as_ref().map(|user| user.kind.clone()),
                publisher_id: by.as_ref().and_then(crate::keys::user),
                schedule_cursor_at: Some(now),
            })
            .await?;
            let webhook = if draft.trigger_type == TriggerType::Webhook && locked.webhook_id.is_none() {
                Some(laravel::str::ulid().to_string())
            } else {
                locked.webhook_id.clone()
            };
            update!(locked {
                current_version_id: Some(draft.id),
                status: DefinitionStatus::Active,
                webhook_id: webhook
            })
            .await?;
            VersionPublished {
                definition: locked.clone(),
                version: draft.clone(),
                publisher: by.clone(),
            }
            .dispatch()
            .await?;
            Ok(draft)
        })
        .await
        .map_err(WorkflowsError::lift)
    }
}

/// Re-activates a retired definition.
#[derive(Debug, Clone, Copy, Default)]
pub struct ActivateDefinition;

impl ActivateDefinition {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Makes `definition` active again.
    ///
    /// # Errors
    ///
    /// [`WorkflowsError::NothingToPublish`] when it never published, or a query failure.
    pub async fn execute(&self, definition: &WorkflowDefinition) -> Result<WorkflowDefinition> {
        if definition.current_version_id.is_none() {
            return Err(WorkflowsError::NothingToPublish {
                key: definition.key.clone(),
            });
        }
        let mut definition = definition.clone();
        update!(definition {
            status: DefinitionStatus::Active
        })
        .await?;
        Ok(definition)
    }
}

/// Retires a definition: nothing new starts, running instances finish.
#[derive(Debug, Clone, Copy, Default)]
pub struct RetireDefinition;

impl RetireDefinition {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Retires `definition`.
    ///
    /// # Errors
    ///
    /// A query failure.
    pub async fn execute(&self, definition: &WorkflowDefinition) -> Result<WorkflowDefinition> {
        let mut definition = definition.clone();
        update!(definition {
            status: DefinitionStatus::Retired
        })
        .await?;
        // Retired already: a failing host listener is reported, not returned.
        if let Err(error) = (DefinitionRetired {
            definition: definition.clone(),
        })
        .dispatch()
        .await
        {
            laravel::report(error);
        }
        Ok(definition)
    }
}

/// Restores a soft-deleted definition.
#[derive(Debug, Clone, Copy, Default)]
pub struct RestoreDefinition;

impl RestoreDefinition {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Restores the definition `key` of `owner`.
    ///
    /// # Errors
    ///
    /// An unknown key, or a query failure.
    pub async fn execute(&self, key: &str, owner: Option<&ModelRef>) -> Result<WorkflowDefinition> {
        let mut definition = definitions::find(key, owner, true).await?;
        if definition.deleted_at.is_some() {
            update!(definition { deleted_at: None }).await?;
        }
        Ok(definition)
    }
}

/// Discards the draft (an unpublished definition's draft is reset to the minimal graph).
#[derive(Debug, Clone, Copy, Default)]
pub struct DiscardDraft;

impl DiscardDraft {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Discards the draft of `definition`.
    ///
    /// # Errors
    ///
    /// [`WorkflowsError::NothingToPublish`] without a draft, or a query failure.
    pub async fn execute(&self, definition: &WorkflowDefinition) -> Result<WorkflowDefinition> {
        db::transaction(async |_| {
            let locked = lock(definition.id).await?;
            let Some(mut draft) = drafts::find(&locked).await? else {
                return Err(WorkflowsError::NothingToPublish {
                    key: locked.key.clone(),
                }
                .into());
            };
            if locked.current_version_id.is_none() {
                drafts::refill(&mut draft, &graph::minimal(), None).await?;
                return Ok(());
            }
            WorkflowVersion::query()
                .filter(WorkflowVersion::id.eq(draft.id))
                .delete()
                .await?;
            Ok(())
        })
        .await
        .map_err(WorkflowsError::lift)?;
        reload(definition.id).await
    }
}

/// Resolves one import review flag of the draft.
#[derive(Debug, Clone, Copy, Default)]
pub struct ResolveReviewFlag;

impl ResolveReviewFlag {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Drops the flag at `node`/`path`.
    ///
    /// # Errors
    ///
    /// [`WorkflowsError::NothingToPublish`] without a draft, or a query failure.
    pub async fn execute(&self, definition: &WorkflowDefinition, node: &str, path: &str) -> Result<WorkflowVersion> {
        let Some(mut draft) = drafts::find(definition).await? else {
            return Err(WorkflowsError::NothingToPublish {
                key: definition.key.clone(),
            });
        };
        let flags: Vec<ReviewFlag> = draft.flags().into_iter().filter(|flag| !flag.is(node, path)).collect();
        let stored = drafts::stored_flags(&flags);
        update!(draft { review_flags: stored }).await?;
        Ok(draft)
    }
}

/// Rotates a webhook definition's hook id.
#[derive(Debug, Clone, Copy, Default)]
pub struct RotateWebhook;

impl RotateWebhook {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Gives `definition` a new hook id (the old URL stops working).
    ///
    /// # Errors
    ///
    /// A query failure.
    pub async fn execute(&self, definition: &WorkflowDefinition) -> Result<WorkflowDefinition> {
        let mut definition = definition.clone();
        update!(definition {
            webhook_id: Some(laravel::str::ulid().to_string())
        })
        .await?;
        Ok(definition)
    }
}

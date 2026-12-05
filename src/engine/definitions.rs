//! Definition lookups by key and owner scope (the PHP `Definitions`).

use laravel::db::Builder;
use package_toolkit_for_rust_laravel::reference::ModelRef;

use crate::error::{DefinitionLookup, Result, WorkflowsError};
use crate::models::{WorkflowDefinition, WorkflowVersion};
use crate::subjects::scope;

/// The owner's definitions (app-wide when `None`), trashed ones skipped unless asked.
pub(crate) fn query(owner: Option<&ModelRef>, with_trashed: bool) -> Builder<WorkflowDefinition> {
    let query = WorkflowDefinition::query().filter(WorkflowDefinition::owner_scope.eq(scope(owner)));
    if with_trashed {
        query
    } else {
        query.filter(WorkflowDefinition::deleted_at.is_null())
    }
}

/// The definition `key` of `owner`.
pub(crate) async fn find(key: &str, owner: Option<&ModelRef>, with_trashed: bool) -> Result<WorkflowDefinition> {
    query(owner, with_trashed)
        .filter(WorkflowDefinition::key.eq(key.to_owned()))
        .first()
        .await?
        .ok_or_else(|| {
            WorkflowsError::unknown_definition(
                key,
                if owner.is_some() {
                    DefinitionLookup::Owned
                } else {
                    DefinitionLookup::AppWide
                },
            )
        })
}

/// Whether `owner` (or the app) has a definition `key`.
pub(crate) async fn exists(key: &str, owner: Option<&ModelRef>) -> Result<bool> {
    Ok(query(owner, false)
        .filter(WorkflowDefinition::key.eq(key.to_owned()))
        .exists()
        .await?)
}

/// Whose definition `key` resolves to: the owner's own, else the app-wide one.
pub(crate) async fn scope_for(key: &str, owner: Option<&ModelRef>) -> Result<Option<ModelRef>> {
    let Some(owner) = owner else {
        return Ok(None);
    };
    if exists(key, Some(owner)).await? {
        return Ok(Some(owner.clone()));
    }
    Ok(if exists(key, None).await? {
        None
    } else {
        Some(owner.clone())
    })
}

/// The definition's current version.
pub(crate) async fn current_version(definition: &WorkflowDefinition) -> Result<Option<WorkflowVersion>> {
    match definition.current_version_id {
        Some(id) => Ok(WorkflowVersion::query()
            .filter(WorkflowVersion::id.eq(id))
            .filter(WorkflowVersion::deleted_at.is_null())
            .first()
            .await?),
        None => Ok(None),
    }
}

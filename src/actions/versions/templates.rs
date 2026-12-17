use std::collections::BTreeMap;

use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::Value;

use crate::actions::definitions::{CreateDefinition, drafts};
use crate::data::{CreateDefinition as CreateDefinitionData, ImportResult};
use crate::engine::definitions;
use crate::error::{Result, WorkflowsError};
use crate::graph;
use crate::models::{WorkflowDefinition, WorkflowVersion};
use crate::templates::{TemplatePayload, owner_specific};

/// Exports a version as a portable template.
#[derive(Debug, Clone, Copy, Default)]
pub struct ExportTemplate;

impl ExportTemplate {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// The template of `version` (owner-specific references flagged, not cleared).
    ///
    /// # Errors
    ///
    /// [`WorkflowsError::InvalidTemplate`] when its definition is gone, or a query failure.
    pub async fn execute(&self, version: &WorkflowVersion) -> Result<TemplatePayload> {
        let definition = WorkflowDefinition::query()
            .filter(WorkflowDefinition::id.eq(version.definition_id))
            .first()
            .await?
            .ok_or_else(|| WorkflowsError::InvalidTemplate {
                reason: "definition".to_owned(),
            })?;
        let scanned = owner_specific(&version.graph, false, definition.owner().as_ref()).await?;
        Ok(TemplatePayload {
            key: definition.key,
            name: definition.name,
            subject_type: definition.subject_key,
            description: definition.description,
            graph: version.graph.clone(),
            exported_at: crate::time::iso(crate::time::now()),
            checksum: version.checksum.clone(),
            review: scanned.flags,
        })
    }
}

/// Imports a template as a new definition with a draft (fresh node ids).
#[derive(Debug, Clone, Copy, Default)]
pub struct ImportTemplate;

impl ImportTemplate {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Imports `template` for `owner` (as `key`, else the template's key, suffixed while taken).
    ///
    /// # Errors
    ///
    /// [`WorkflowsError::InvalidTemplate`], or the create failing.
    pub async fn execute(
        &self,
        template: &TemplatePayload,
        owner: Option<ModelRef>,
        key: Option<&str>,
    ) -> Result<ImportResult> {
        if let Some(subject_type) = &template.subject_type
            && crate::subjects::subjects().await.find(subject_type).is_none()
        {
            return Err(WorkflowsError::InvalidTemplate {
                reason: "subject_type".to_owned(),
            });
        }
        if !graph::structure(&template.graph).is_empty() {
            return Err(WorkflowsError::InvalidTemplate {
                reason: "graph".to_owned(),
            });
        }
        let mut schemas = BTreeMap::new();
        for step in crate::steps::catalogue().await.all() {
            schemas.insert(step.key(), step.config_schema());
        }
        let remapped = graph::remap(&template.graph, &schemas);
        let cleared = owner_specific(&remapped.graph, true, owner.as_ref()).await?;
        let key = free_key(key.unwrap_or(&template.key), owner.as_ref()).await?;
        let mut data = CreateDefinitionData::new(key, template.name.clone()).owner(owner);
        data.subject_type.clone_from(&template.subject_type);
        data.description.clone_from(&template.description);
        // One transaction: a failing draft fill leaves no empty definition holding the key. Boxed:
        // the future outgrows clippy's `large_futures` in string-key builds.
        let (definition, version) = Box::pin(laravel::db::transaction(async |_| {
            let definition = CreateDefinition::new().execute(data.clone()).await?;
            let Some(mut version) = drafts::find(&definition).await? else {
                return Err(WorkflowsError::InvalidTemplate {
                    reason: "draft".to_owned(),
                }
                .into());
            };
            drafts::refill(&mut version, &cleared.graph, drafts::stored_flags(&cleared.flags)).await?;
            Ok((definition, version))
        }))
        .await
        .map_err(WorkflowsError::lift)?;
        Ok(ImportResult {
            definition,
            version,
            flags: cleared.flags,
            id_map: remapped.map,
        })
    }

    /// Imports a template document.
    ///
    /// # Errors
    ///
    /// [`WorkflowsError::InvalidTemplate`], or the create failing.
    pub async fn execute_value(
        &self,
        payload: &Value,
        owner: Option<ModelRef>,
        key: Option<&str>,
    ) -> Result<ImportResult> {
        self.execute(&TemplatePayload::from_value(payload)?, owner, key).await
    }
}

async fn free_key(key: &str, owner: Option<&ModelRef>) -> Result<String> {
    let mut candidate = key.to_owned();
    let mut suffix = 1;
    loop {
        let taken = definitions::query(owner, true)
            .filter(WorkflowDefinition::key.eq(candidate.clone()))
            .exists()
            .await?;
        if !taken {
            return Ok(candidate);
        }
        suffix += 1;
        candidate = format!("{}-{suffix}", key.chars().take(95).collect::<String>());
    }
}

use std::path::Path;

use package_toolkit_for_rust_laravel::reference::ModelRef;

use super::{CreateDefinition, PublishVersion, SaveDraft, drafts};
use crate::actions::versions::ValidateGraph;
use crate::data::{CreateDefinition as CreateDefinitionData, SyncReport, SyncedDefinition};
use crate::engine::definitions;
use crate::enums::SyncStatus;
use crate::error::{Result, WorkflowsError};
use crate::graph;
use crate::models::WorkflowDefinition;
use crate::templates::TemplatePayload;

/// Syncs definitions from template files (a directory of `*.json`, or one file).
#[derive(Debug, Clone, Copy, Default)]
pub struct SyncDefinitions;

impl SyncDefinitions {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Syncs `path` for `owner`; `publish` publishes, `dry_run` only plans.
    ///
    /// # Errors
    ///
    /// A query failure (per-file problems land in the report).
    pub async fn execute(
        &self,
        path: &Path,
        owner: Option<ModelRef>,
        publish: bool,
        dry_run: bool,
    ) -> Result<SyncReport> {
        let mut files = Vec::new();
        if tokio::fs::metadata(path).await.is_ok_and(|meta| meta.is_dir()) {
            let mut entries = tokio::fs::read_dir(path)
                .await
                .map_err(|error| WorkflowsError::InvalidUsage(error.to_string()))?;
            // PHP `glob('*.json')`: no dotfiles, symlinked files followed, a read error surfaces.
            while let Some(entry) = entries
                .next_entry()
                .await
                .map_err(|error| WorkflowsError::InvalidUsage(error.to_string()))?
            {
                let file = entry.path();
                let hidden = entry.file_name().to_string_lossy().starts_with('.');
                if !hidden
                    && file.extension().is_some_and(|extension| extension == "json")
                    && tokio::fs::metadata(&file).await.is_ok_and(|meta| meta.is_file())
                {
                    files.push(file);
                }
            }
        } else if tokio::fs::metadata(path).await.is_ok_and(|meta| meta.is_file()) {
            files.push(path.to_path_buf());
        }
        files.sort();
        let mut synced = Vec::new();
        let mut keys = Vec::new();
        for file in files {
            let result = self.file(&file, owner.as_ref(), publish, dry_run).await?;
            if let Some(key) = &result.key {
                keys.push(key.clone());
            }
            synced.push(result);
        }
        let mut untracked: Vec<String> = definitions::query(owner.as_ref(), false)
            .pluck(WorkflowDefinition::key)
            .await?
            .into_iter()
            .filter(|key| !keys.contains(key))
            .collect();
        untracked.sort();
        Ok(SyncReport {
            definitions: synced,
            untracked,
            dry_run,
        })
    }

    async fn file(
        &self,
        file: &Path,
        owner: Option<&ModelRef>,
        publish: bool,
        dry_run: bool,
    ) -> Result<SyncedDefinition> {
        let name = file
            .file_name()
            .map_or_default(|name| name.to_string_lossy().into_owned());
        let template = match tokio::fs::read(file).await {
            Ok(bytes) => match crate::php::json_decode(&bytes, 64) {
                Ok(decoded) => TemplatePayload::from_value(&decoded),
                Err(message) => {
                    return Ok(SyncedDefinition {
                        message: Some(message),
                        ..SyncedDefinition::new(&name, None, SyncStatus::Invalid)
                    });
                }
            },
            Err(error) => Err(WorkflowsError::InvalidUsage(error.to_string())),
        };
        let template = match template {
            Ok(template) => template,
            Err(error) => {
                return Ok(SyncedDefinition {
                    message: Some(error.to_string()),
                    ..SyncedDefinition::new(&name, None, SyncStatus::Invalid)
                });
            }
        };
        match self.definition(&name, &template, owner, publish, dry_run).await {
            Ok(result) => Ok(result),
            Err(error @ WorkflowsError::InvalidGraph(_)) => Ok(SyncedDefinition {
                message: Some(error.to_string()),
                report: error.validation_report().cloned(),
                ..SyncedDefinition::new(&name, Some(&template.key), SyncStatus::Invalid)
            }),
            Err(WorkflowsError::Framework(error)) => Err(WorkflowsError::Framework(error)),
            Err(error) => Ok(SyncedDefinition {
                message: Some(error.to_string()),
                ..SyncedDefinition::new(&name, Some(&template.key), SyncStatus::Failed)
            }),
        }
    }

    async fn definition(
        &self,
        file: &str,
        template: &TemplatePayload,
        owner: Option<&ModelRef>,
        publish: bool,
        dry_run: bool,
    ) -> Result<SyncedDefinition> {
        let existing = definitions::query(owner, false)
            .filter(WorkflowDefinition::key.eq(template.key.clone()))
            .first()
            .await?;
        let checksum = graph::checksum(&template.graph);
        let Some(definition) = existing else {
            if dry_run {
                return planned(file, template, owner, publish, SyncStatus::Created, false).await;
            }
            let mut data = CreateDefinitionData::new(template.key.clone(), template.name.clone()).owner(owner.cloned());
            data.subject_type.clone_from(&template.subject_type);
            data.description.clone_from(&template.description);
            let definition = CreateDefinition::new().execute(data).await?;
            SaveDraft::new().execute(&definition, &template.graph, None).await?;
            return if publish {
                published(file, &definition, false).await
            } else {
                Ok(SyncedDefinition::new(file, Some(&template.key), SyncStatus::Created))
            };
        };
        let current = definitions::current_version(&definition).await?;
        let draft = drafts::find(&definition).await?;
        if let Some(current) = &current
            && current.checksum == checksum
        {
            return Ok(SyncedDefinition {
                version: Some(current.number),
                ..SyncedDefinition::new(file, Some(&template.key), SyncStatus::Unchanged)
            });
        }
        let overwrites = draft.as_ref().is_some_and(|draft| {
            draft.checksum != checksum
                && current
                    .as_ref()
                    .is_none_or(|current| draft.checksum != current.checksum)
        });
        let draft_matches = draft.as_ref().is_some_and(|draft| draft.checksum == checksum);
        if dry_run {
            let status = if draft_matches && !publish {
                SyncStatus::Unchanged
            } else {
                SyncStatus::Drafted
            };
            return planned(file, template, owner, publish, status, overwrites).await;
        }
        if !draft_matches {
            SaveDraft::new().execute(&definition, &template.graph, None).await?;
        } else if !publish {
            return Ok(SyncedDefinition::new(file, Some(&template.key), SyncStatus::Unchanged));
        }
        if publish {
            return published(file, &definition, overwrites).await;
        }
        Ok(SyncedDefinition {
            draft_overwritten: overwrites,
            ..SyncedDefinition::new(file, Some(&template.key), SyncStatus::Drafted)
        })
    }
}

async fn published(file: &str, definition: &WorkflowDefinition, overwrites: bool) -> Result<SyncedDefinition> {
    match PublishVersion::new().execute(definition, None).await {
        Ok(version) => Ok(SyncedDefinition {
            draft_overwritten: overwrites,
            version: Some(version.number),
            ..SyncedDefinition::new(file, Some(&definition.key), SyncStatus::Published)
        }),
        Err(error @ WorkflowsError::InvalidGraph(_)) => Ok(SyncedDefinition {
            draft_overwritten: overwrites,
            message: Some(error.to_string()),
            report: error.validation_report().cloned(),
            ..SyncedDefinition::new(file, Some(&definition.key), SyncStatus::Invalid)
        }),
        Err(error) => Err(error),
    }
}

async fn planned(
    file: &str,
    template: &TemplatePayload,
    owner: Option<&ModelRef>,
    publish: bool,
    status: SyncStatus,
    overwrites: bool,
) -> Result<SyncedDefinition> {
    if !publish {
        return Ok(SyncedDefinition {
            draft_overwritten: overwrites,
            ..SyncedDefinition::new(file, Some(&template.key), status)
        });
    }
    let report = ValidateGraph::new()
        .execute(
            &template.graph,
            template.subject_type.as_deref(),
            owner,
            &[],
            Some(&template.key),
        )
        .await?;
    if report.valid() {
        return Ok(SyncedDefinition {
            draft_overwritten: overwrites,
            ..SyncedDefinition::new(file, Some(&template.key), SyncStatus::Published)
        });
    }
    let error = WorkflowsError::InvalidGraph(Box::new(report.clone()));
    Ok(SyncedDefinition {
        draft_overwritten: overwrites,
        message: Some(error.to_string()),
        report: Some(report),
        ..SyncedDefinition::new(file, Some(&template.key), SyncStatus::Invalid)
    })
}

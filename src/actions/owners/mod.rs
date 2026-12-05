//! Owner data portability.

use std::collections::BTreeMap;

use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Value, json};

use crate::actions::versions::ExportTemplate;
use crate::data::{ExportedDefinition, ExportedVersion, OwnerExport, RunSummary};
use crate::engine::definitions;
use crate::error::Result;
use crate::models::{StepRun, WorkflowDefinition, WorkflowInstance, WorkflowVersion};
use crate::time::Timestamp;

const CHUNK: u64 = 200;

fn date(value: Option<Timestamp>) -> Option<String> {
    value.map(crate::time::iso)
}

/// A stored morph as PHP's `class_basename` of its model: the studly morph (`user` → `User`,
/// `purchase_request` → `PurchaseRequest`), which is the model's type name under the default
/// `#[model]` morph. A PHP class path keeps only its last segment.
fn basename(kind: &str) -> String {
    let last = kind.rsplit('\\').next().unwrap_or(kind);
    last.split(['_', '-'])
        .map(|word| {
            let mut characters = word.chars();
            characters.next().map_or_else(String::new, |first| {
                first.to_uppercase().chain(characters).collect::<String>()
            })
        })
        .collect()
}

/// Exports every definition, version and run of one owner.
#[derive(Debug, Clone, Copy, Default)]
pub struct ExportOwner;

impl ExportOwner {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// The export of `owner`.
    ///
    /// # Errors
    ///
    /// A query failure.
    pub async fn execute(&self, owner: &ModelRef) -> Result<OwnerExport> {
        let kind = crate::subjects::subjects()
            .await
            .for_morph(&owner.kind)
            .map_or_else(|| basename(&owner.kind), |kind| kind.key.clone());
        let id = match crate::subjects::bigint(owner) {
            Some(id) => Value::from(id),
            None => Value::from(owner.id.to_string()),
        };
        Ok(OwnerExport {
            owner: json!({"type": kind, "id": id}),
            exported_at: crate::time::iso(crate::time::now()),
            definitions: exported_definitions(owner).await?,
            runs: runs(owner).await?,
        })
    }
}

async fn exported_definitions(owner: &ModelRef) -> Result<Vec<ExportedDefinition>> {
    let mut exported = Vec::new();
    let list = definitions::query(Some(owner), true)
        .order_by(WorkflowDefinition::key.asc())
        .get()
        .await?;
    for definition in list {
        let versions = WorkflowVersion::query()
            .filter(WorkflowVersion::definition_id.eq(definition.id))
            .order_by(WorkflowVersion::number.asc())
            .get()
            .await?;
        let mut items = Vec::new();
        for version in versions {
            items.push(ExportedVersion {
                number: version.number,
                status: version.status.as_str().to_owned(),
                published_at: date(version.published_at),
                created_at: date(version.created_at),
                deleted_at: date(version.deleted_at),
                template: ExportTemplate::new().execute(&version).await?,
            });
        }
        exported.push(ExportedDefinition {
            key: definition.key.clone(),
            name: definition.name.clone(),
            subject_type: definition.subject_key.clone(),
            description: definition.description.clone(),
            status: definition.status.as_str().to_owned(),
            created_at: date(definition.created_at),
            deleted_at: date(definition.deleted_at),
            versions: items,
        });
    }
    Ok(exported)
}

#[allow(clippy::too_many_lines)]
async fn runs(owner: &ModelRef) -> Result<Vec<RunSummary>> {
    let Some(owner_id) = crate::subjects::bigint(owner) else {
        return Ok(Vec::new());
    };
    let mut runs = Vec::new();
    let mut after = 0;
    loop {
        let instances = WorkflowInstance::query()
            .filter(WorkflowInstance::owner_type.eq(owner.kind.clone()))
            .filter(WorkflowInstance::owner_id.eq(owner_id))
            .filter(WorkflowInstance::id.gt(after))
            .order_by(WorkflowInstance::id.asc())
            .limit(CHUNK)
            .get()
            .await?;
        let Some(last) = instances.last() else {
            break;
        };
        after = last.id;
        let definition_ids: Vec<i64> = instances.iter().map(|instance| instance.definition_id).collect();
        let keys: BTreeMap<i64, String> = WorkflowDefinition::query()
            .filter(WorkflowDefinition::id.is_in(definition_ids))
            .get()
            .await?
            .into_iter()
            .map(|definition| (definition.id, definition.key))
            .collect();
        let version_ids: Vec<i64> = instances.iter().map(|instance| instance.version_id).collect();
        let numbers: BTreeMap<i64, i64> = WorkflowVersion::query()
            .filter(WorkflowVersion::id.is_in(version_ids))
            .get()
            .await?
            .into_iter()
            .map(|version| (version.id, version.number))
            .collect();
        let parent_ids: Vec<i64> = instances
            .iter()
            .filter_map(|instance| instance.parent_instance_id)
            .collect();
        let parents: BTreeMap<i64, String> = if parent_ids.is_empty() {
            BTreeMap::new()
        } else {
            WorkflowInstance::query()
                .filter(WorkflowInstance::id.is_in(parent_ids))
                .get()
                .await?
                .into_iter()
                .map(|parent| (parent.id, parent.ulid))
                .collect()
        };
        let ids: Vec<i64> = instances.iter().map(|instance| instance.id).collect();
        let mut steps: BTreeMap<i64, Vec<Value>> = BTreeMap::new();
        for run in StepRun::query()
            .filter(StepRun::instance_id.is_in(ids))
            .order_by(StepRun::id.asc())
            .get()
            .await?
        {
            steps.entry(run.instance_id).or_default().push(json!({
                "node": run.node_id,
                "type": run.node_type,
                "visit": run.visit,
                "attempt": run.attempt,
                "status": run.status.as_str(),
                "outcome": run.outcome,
                "error": run.error_code,
                "started_at": date(run.started_at),
                "finished_at": date(run.finished_at),
            }));
        }
        let full = u64::try_from(instances.len()).unwrap_or(0) == CHUNK;
        for instance in instances {
            let subject = match (&instance.subject_type, instance.subject_id) {
                (Some(kind), Some(id)) => {
                    Some(json!({"type": instance.subject_key.clone().unwrap_or_else(|| basename(kind)), "id": id}))
                }
                _ => None,
            };
            let started_by = match (&instance.starter_type, instance.starter_id) {
                (Some(kind), Some(id)) => Some(json!({"type": basename(kind), "id": id})),
                _ => None,
            };
            runs.push(RunSummary {
                id: instance.ulid.clone(),
                definition: keys.get(&instance.definition_id).cloned(),
                version: numbers.get(&instance.version_id).copied(),
                status: instance.status.as_str().to_owned(),
                trigger: json!({"type": instance.trigger_type.as_str(), "key": instance.trigger_key}),
                subject,
                started_by,
                parent: instance
                    .parent_instance_id
                    .and_then(|parent| parents.get(&parent).cloned()),
                failure: instance
                    .failure_code
                    .as_ref()
                    .map(|code| json!({"code": code, "node": instance.failed_node_id})),
                created_at: date(instance.created_at),
                started_at: date(instance.started_at),
                ended_at: date(instance.ended_at),
                deleted_at: date(instance.deleted_at),
                steps: steps.remove(&instance.id).unwrap_or_default(),
            });
        }
        if !full {
            break;
        }
    }
    Ok(runs)
}

use laravel::db;
use laravel::model::update;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value};

use crate::actions::instances::StartInstance;
use crate::config::WorkflowsConfig;
use crate::data::StartData;
use crate::enums::{DefinitionStatus, TriggerType, VersionStatus};
use crate::error::{Result, WorkflowsError};
use crate::models::{WorkflowDefinition, WorkflowVersion};
use crate::subjects::{HostModel, subjects};
use crate::time::Timestamp;
use crate::values::ValueScope;

/// Starts the due slots of scheduled definitions.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct EvaluateSchedules;

impl EvaluateSchedules {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Evaluates every scheduled definition at `now`; returns how many instances started.
    ///
    /// # Errors
    ///
    /// A query failure.
    pub async fn execute(&self, now: Timestamp) -> Result<i64> {
        let scheduled: Vec<crate::keys::WorkflowId> = WorkflowVersion::query()
            .filter(WorkflowVersion::status.eq(VersionStatus::Published))
            .filter(WorkflowVersion::trigger_type.eq(TriggerType::Schedule))
            .pluck(WorkflowVersion::id)
            .await?;
        if scheduled.is_empty() {
            return Ok(0);
        }
        let definitions = WorkflowDefinition::query()
            .filter(WorkflowDefinition::status.eq(DefinitionStatus::Active))
            .filter(WorkflowDefinition::deleted_at.is_null())
            .filter(WorkflowDefinition::current_version_id.is_in(scheduled))
            .order_by(WorkflowDefinition::id.asc())
            .get()
            .await?;
        let mut started = 0;
        for definition in definitions {
            started += evaluate(definition.id, now).await?;
        }
        Ok(started)
    }
}

async fn evaluate(id: crate::keys::WorkflowId, now: Timestamp) -> Result<i64> {
    db::transaction(async |_| {
        let locked = WorkflowDefinition::query()
            .filter(WorkflowDefinition::id.eq(id))
            .filter(WorkflowDefinition::deleted_at.is_null())
            .lock_for_update()
            .first()
            .await?;
        let Some(locked) = locked else {
            return Ok(0);
        };
        let Some(version_id) = locked.current_version_id else {
            return Ok(0);
        };
        let Some(mut version) = WorkflowVersion::query()
            .filter(WorkflowVersion::id.eq(version_id))
            .lock_for_update()
            .first()
            .await?
        else {
            return Ok(0);
        };
        let trigger = crate::php::map(Some(&version.trigger));
        let cron = crate::steps::cron_of(&trigger);
        let timezone = match trigger.get("timezone").and_then(Value::as_str) {
            Some(zone) if crate::time::is_zone(zone) => zone.to_owned(),
            _ => crate::engine::runtime::timezone(&version),
        };
        let cursor = version.schedule_cursor_at.or(version.published_at).unwrap_or(now);
        let floor = WorkflowsConfig::current().schedule_catch_up.before(now);
        let since = if cursor > floor { cursor } else { floor };
        update!(version {
            schedule_cursor_at: Some(now)
        })
        .await?;
        let owner = locked.owner();
        let Some(cron) = cron else {
            return Ok(0);
        };
        if crate::contracts::is_paused(owner.as_ref()).await {
            return Ok(0);
        }
        let zone = crate::time::zone(&timezone);
        let Some(slot) = cron.previous_before(&now.to_zoned_datetime(zone.clone()), &since.to_zoned_datetime(zone))
        else {
            return Ok(0);
        };
        let local = slot.strftime("%Y-%m-%dT%H:%M").to_string();
        let key = format!("schedule:{}:{local} {timezone}", locked.id);
        let mut payload = Map::new();
        payload.insert("slot".to_owned(), Value::from(local));
        payload.insert("timezone".to_owned(), Value::from(timezone.clone()));
        payload.insert("at".to_owned(), Value::from(crate::time::iso(slot.timestamp())));
        if !trigger.get("for_each").is_some_and(crate::php::is_array) {
            return start(&locked.key, owner.clone(), None, key, payload).await;
        }
        let mut found: Option<Vec<HostModel>> = None;
        let work_owner = owner.clone();
        let calendar = crate::engine::runtime::calendar(&version);
        crate::contracts::owner_context()
            .await
            .run(
                owner.as_ref(),
                Box::pin(async {
                    found = Some(
                        matching(
                            &locked,
                            &trigger,
                            work_owner.as_ref(),
                            now,
                            &timezone,
                            calendar.as_deref(),
                        )
                        .await?,
                    );
                    Ok(())
                }),
            )
            .await?;
        let mut started = 0;
        for subject in found.unwrap_or_default() {
            let key = format!("{key}:{}", subject.reference().id);
            started += start(&locked.key, owner.clone(), Some(subject), key, payload.clone()).await?;
        }
        Ok(started)
    })
    .await
    .map_err(WorkflowsError::lift)
}

async fn start(
    key: &str,
    owner: Option<ModelRef>,
    subject: Option<HostModel>,
    idempotency: String,
    payload: Map<String, Value>,
) -> laravel::Result<i64> {
    let data = StartData::new(key)
        .subject_model(subject)
        .owner(owner)
        .idempotency_key(idempotency)
        .trigger(TriggerType::Schedule, payload);
    match Box::pin(StartInstance::new().execute(data)).await {
        Ok(result) => Ok(i64::from(result.created)),
        Err(WorkflowsError::Framework(error)) => Err(error),
        Err(_) => Ok(0),
    }
}

async fn matching(
    definition: &WorkflowDefinition,
    trigger: &Map<String, Value>,
    owner: Option<&ModelRef>,
    now: Timestamp,
    timezone: &str,
    calendar: Option<&str>,
) -> laravel::Result<Vec<HostModel>> {
    let registry = subjects().await;
    let Some(key) = &definition.subject_key else {
        return Ok(Vec::new());
    };
    let Some(kind) = registry.find(key) else {
        return Ok(Vec::new());
    };
    let kind = std::sync::Arc::new(kind.for_owner(owner).await?);
    let for_each = crate::php::map(trigger.get("for_each"));
    let condition = for_each.get("where").and_then(crate::graph::php_object);
    let batch = WorkflowsConfig::current().wake_batch.get();
    let limit = for_each
        .get("limit")
        .and_then(Value::as_i64)
        .map_or(batch, |limit| limit.min(batch));
    let (owner_model, owner_type) = match owner {
        Some(reference) => match registry.for_morph(&reference.kind) {
            Some(owner_kind) => (
                registry.load(reference).await?,
                Some(std::sync::Arc::new(owner_kind.for_owner(owner).await?)),
            ),
            None => (None, None),
        },
        None => (None, None),
    };
    let mut matches = Vec::new();
    let mut after = None;
    'walk: loop {
        let page = registry.page(key, after.clone(), 500).await?;
        let Some(last) = page.last() else {
            break;
        };
        after = Some(last.reference().id);
        for subject in page {
            if owner.is_some() && !registry.matches(owner, Some(&subject)).await? {
                continue;
            }
            if let Some(condition) = &condition {
                let mut scope = ValueScope::empty(now, timezone);
                scope.calendar = calendar.map(str::to_owned);
                scope.subject = Some(subject.clone());
                scope.subject_type = Some(kind.clone());
                scope.owner = owner.cloned();
                scope.owner_model.clone_from(&owner_model);
                scope.owner_type.clone_from(&owner_type);
                if !crate::conditions::evaluate(condition, &scope).await? {
                    continue;
                }
            }
            matches.push(subject);
            if i64::try_from(matches.len()).unwrap_or(i64::MAX) >= limit {
                break 'walk;
            }
        }
    }
    Ok(matches)
}

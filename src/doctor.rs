//! `workflows:doctor`: checks the installation (the PHP `Support\Doctor`).

use serde_json::{Value, json};

use crate::config::WorkflowsConfig;
use crate::enums::{
    DefinitionStatus, DoctorLevel, EscalationStatus, InstanceStatus, StepRunStatus, TriggerType, VersionStatus,
    WaitStatus,
};
use crate::error::Result;
use crate::listeners::EventMappings;
use crate::models::{StepRun, WorkflowDefinition, WorkflowEscalation, WorkflowInstance, WorkflowVersion, WorkflowWait};
use crate::steps::catalogue;
use crate::time::{Timestamp, now};

/// One doctor finding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorFinding {
    /// How bad.
    pub level: DoctorLevel,
    /// The check.
    pub check: String,
    /// What it found.
    pub message: String,
}

impl DoctorFinding {
    fn new(level: DoctorLevel, check: &str, message: impl Into<String>) -> Self {
        Self {
            level,
            check: check.to_owned(),
            message: message.into(),
        }
    }

    /// `{level, check, message}`.
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({ "level": self.level.as_str(), "check": self.check, "message": self.message })
    }
}

/// Runs every check.
///
/// # Errors
///
/// A query or cache failure.
pub async fn run() -> Result<Vec<DoctorFinding>> {
    let config = WorkflowsConfig::current();
    let mut findings = vec![DoctorFinding::new(
        DoctorLevel::Ok,
        "key types",
        format!(
            "subjects {}, owners {}, users {}",
            config.subject_key_type.as_deref().unwrap_or(&config.key_type),
            config.owner_key_type.as_deref().unwrap_or(&config.key_type),
            config.key_type,
        ),
    )];
    findings.push(if config.queue_enabled {
        DoctorFinding::new(
            DoctorLevel::Ok,
            "queue",
            config.queue_connection.clone().unwrap_or_else(|| "default".to_owned()),
        )
    } else {
        DoctorFinding::new(
            DoctorLevel::Warn,
            "queue",
            "Queue off: steps run inline in the request that starts them.",
        )
    });
    findings.extend(cache_store());
    findings.extend(owner_key_type(&config));
    findings.push(wake().await?);
    let installed = crate::bridges::installed();
    findings.push(DoctorFinding::new(
        DoctorLevel::Ok,
        "bridges",
        if installed.is_empty() {
            "none".to_owned()
        } else {
            installed.join(", ")
        },
    ));
    findings.extend(catalogue_findings().await);
    findings.extend(versions(&config).await?);
    findings.extend(events().await);
    if config.webhooks_enabled {
        findings.push(DoctorFinding::new(
            DoctorLevel::Warn,
            "webhooks",
            "The webhook route trusts every request: mount http::routes only behind middleware that verifies the sender's signature (the doctor cannot check it).",
        ));
    }
    findings.extend(stuck(&config).await?);
    findings.extend(backlog().await?);
    findings.push(failures().await?);
    findings.extend(schema().await?);
    Ok(findings)
}

/// `workflows:wake` records its last run in the cache: a per-process store hides it from every
/// other process (the PHP check on `onOneServer()`'s shared store).
fn cache_store() -> Option<DoctorFinding> {
    laravel::context::Context::current()?;
    let cache = laravel::config().get::<laravel::config::cache::Cache>()?.clone();
    let driver = cache
        .stores
        .get(&cache.default)
        .map_or("memory", |store| store.driver());
    matches!(driver, "memory" | "discard").then(|| {
        DoctorFinding::new(
            DoctorLevel::Warn,
            "cache",
            "workflows:wake records its last run in the cache: use a store every process shares (database, redis).",
        )
    })
}

/// The teams bridge makes the team the owner: its key type must be the owner key type.
#[allow(clippy::unnecessary_wraps)]
fn owner_key_type(config: &WorkflowsConfig) -> Option<DoctorFinding> {
    #[cfg(feature = "teams")]
    {
        laravel::context::Context::current()?;
        let team = teams_for_rust_laravel::TeamsConfig::current().primary_key_type;
        let team = match team.trim() {
            "" => "bigint".to_owned(),
            other => other.to_ascii_lowercase(),
        };
        let owner = config
            .owner_key_type
            .as_deref()
            .unwrap_or(&config.key_type)
            .trim()
            .to_ascii_lowercase();
        if team != owner {
            return Some(DoctorFinding::new(
                DoctorLevel::Fail,
                "owner key type",
                format!(
                    "Teams use {team} keys, but the workflow owner columns hold {owner} keys: keep TEAMS_PRIMARY_KEY_TYPE at {owner}."
                ),
            ));
        }
    }
    let _ = config;
    None
}

/// The 1.4 failure-details columns: without them failures still record, only their details are
/// refused by the database.
async fn schema() -> Result<Option<DoctorFinding>> {
    let connection = laravel::db::default_connection()?;
    let mut missing = Vec::new();
    for (table, column) in [
        ("workflow_step_runs", "error_details"),
        ("workflow_instances", "failure_details"),
    ] {
        let schema = connection.schema();
        if schema.has_table(table).await? && !connection.schema().has_column(table, column).await? {
            missing.push(format!("{table}.{column}"));
        }
    }
    Ok((!missing.is_empty()).then(|| {
        DoctorFinding::new(
            DoctorLevel::Warn,
            "schema",
            format!(
                "Missing {}: run the new migration (laravel migrate).",
                missing.join(", ")
            ),
        )
    }))
}

async fn wake() -> Result<DoctorFinding> {
    let last = if laravel::context::Context::current().is_some() {
        laravel::cache::get::<String>(crate::actions::wake::LAST_RUN).await?
    } else {
        None
    };
    let Some(last) = last else {
        return Ok(DoctorFinding::new(
            DoctorLevel::Warn,
            "wake",
            "workflows:wake has not run yet: schedule it every minute.",
        ));
    };
    let stale = crate::time::parse(&last).is_none_or(|at| at < minutes_ago(5));
    Ok(if stale {
        DoctorFinding::new(
            DoctorLevel::Warn,
            "wake",
            format!("workflows:wake last ran at {last}: check the scheduler."),
        )
    } else {
        DoctorFinding::new(DoctorLevel::Ok, "wake", last)
    })
}

fn minutes_ago(minutes: i64) -> Timestamp {
    now()
        .saturating_sub(laravel::time::SignedDuration::from_secs(minutes * 60))
        .unwrap_or_else(|_| now())
}

async fn catalogue_findings() -> Vec<DoctorFinding> {
    let types = catalogue().await.all();
    let mut findings = vec![DoctorFinding::new(
        DoctorLevel::Ok,
        "step types",
        types.len().to_string(),
    )];
    for step in types {
        if let Err(error) = crate::schema::assert_supported(&step.config_schema(), &step.key()) {
            findings.push(DoctorFinding::new(
                DoctorLevel::Fail,
                "config schema",
                error.to_string(),
            ));
        }
    }
    findings
}

async fn versions(config: &WorkflowsConfig) -> Result<Vec<DoctorFinding>> {
    let mut findings = Vec::new();
    let catalogue = catalogue().await;
    let calendars = crate::registry::calendars().await;
    let subjects = crate::subjects::subjects().await;
    let definitions = WorkflowDefinition::query()
        .filter(WorkflowDefinition::status.eq(DefinitionStatus::Active))
        .filter(WorkflowDefinition::deleted_at.is_null())
        .order_by(WorkflowDefinition::id.asc())
        .get()
        .await?;
    for definition in definitions {
        let Some(version_id) = definition.current_version_id else {
            continue;
        };
        let Some(version) = WorkflowVersion::query()
            .filter(WorkflowVersion::id.eq(version_id))
            .first()
            .await?
        else {
            continue;
        };
        if version.status != VersionStatus::Published {
            continue;
        }
        let owner = definition.owner();
        let mut condition_waits = false;
        for node in version.parsed_graph().nodes {
            condition_waits |= node.kind == "wait" && node.config.get("condition").is_some_and(Value::is_object);
            if let Some(package) = catalogue.missing_adapter(&node.kind).await {
                findings.push(DoctorFinding::new(
                    DoctorLevel::Fail,
                    "adapter",
                    format!("[{}] uses {}, which needs {package}.", definition.key, node.kind),
                ));
            } else if !catalogue.has(&node.kind) {
                findings.push(DoctorFinding::new(
                    DoctorLevel::Fail,
                    "step types",
                    format!(
                        "[{}] uses the step type {}, which is no longer registered.",
                        definition.key, node.kind
                    ),
                ));
            }
        }
        if condition_waits
            && let Some(subject) = &definition.subject_key
            && !subjects.observed(subject)
        {
            findings.push(DoctorFinding::new(
                DoctorLevel::Warn,
                "condition waits",
                format!(
                    "[{}] waits on a condition of {subject}, which is not registered through the provider's subject::<M>(): it re-checks on its poll only.",
                    definition.key
                ),
            ));
        }
        let trigger = version.trigger.as_object().cloned().unwrap_or_default();
        if version.trigger_type == TriggerType::Webhook && crate::engine::webhooks::endpoint_of(&trigger).is_some() {
            if !crate::bridges::available("webhooks") {
                findings.push(DoctorFinding::new(
                    DoctorLevel::Fail,
                    "adapter",
                    format!(
                        "[{}] starts from a webhook endpoint, which needs webhooks-for-rust-laravel.",
                        definition.key
                    ),
                ));
            } else if config.webhooks_handler.0.is_none() {
                findings.push(DoctorFinding::new(
                    DoctorLevel::Warn,
                    "webhooks",
                    format!(
                        "[{}] starts from a webhook endpoint, but the workflows handler alias is off: its handler must call workflows().triggers().delivery().",
                        definition.key
                    ),
                ));
            }
        }
        if let Some(calendar) = version.settings_map().get("calendar").and_then(Value::as_str)
            && !calendars.has(calendar, owner.as_ref()).await
        {
            findings.push(DoctorFinding::new(
                DoctorLevel::Fail,
                "calendar",
                format!("[{}] uses the missing calendar {calendar}.", definition.key),
            ));
        }
    }
    Ok(findings)
}

async fn events() -> Vec<DoctorFinding> {
    crate::registry::instance::<EventMappings>()
        .await
        .duplicates()
        .into_iter()
        .map(|event| {
            DoctorFinding::new(
                DoctorLevel::Warn,
                "events",
                format!("{event} is mapped more than once: the last mapping wins."),
            )
        })
        .collect()
}

async fn stuck(config: &WorkflowsConfig) -> Result<Vec<DoctorFinding>> {
    let before = config.engine_lease.before(now());
    // Subqueries, as PHP: plucked lists bind one parameter per row.
    let busy = laravel::db::table("workflow_step_runs")
        .select(["instance_id"])
        .filter(StepRun::status.is_in([StepRunStatus::Queued, StepRunStatus::Running]));
    let waiting = laravel::db::table("workflow_waits")
        .select(["instance_id"])
        .filter(WorkflowWait::status.eq(WaitStatus::Pending));
    let count = WorkflowInstance::query()
        .filter(WorkflowInstance::status.eq(InstanceStatus::Running))
        .filter(WorkflowInstance::updated_at.lt(before))
        .filter(WorkflowInstance::id.is_not_in(busy))
        .filter(WorkflowInstance::id.is_not_in(waiting))
        .count()
        .await?;
    Ok(if count == 0 {
        Vec::new()
    } else {
        vec![DoctorFinding::new(
            DoctorLevel::Warn,
            "stuck",
            format!(
                "{count} running instance(s) have nothing queued, running or waiting: inspect them with workflows:show."
            ),
        )]
    })
}

async fn backlog() -> Result<Vec<DoctorFinding>> {
    let before = minutes_ago(5);
    let waits = WorkflowWait::query()
        .filter(WorkflowWait::status.eq(WaitStatus::Pending))
        .filter(WorkflowWait::due_at.is_not_null())
        .filter(WorkflowWait::due_at.lt(before))
        .count()
        .await?;
    let escalations = WorkflowEscalation::query()
        .filter(WorkflowEscalation::status.eq(EscalationStatus::Pending))
        .filter(WorkflowEscalation::due_at.lt(before))
        .count()
        .await?;
    let count = waits + escalations;
    Ok(if count == 0 {
        Vec::new()
    } else {
        vec![DoctorFinding::new(
            DoctorLevel::Warn,
            "wake backlog",
            format!(
                "{count} wait(s) or escalation(s) are overdue by more than five minutes: check that workflows:wake runs every minute."
            ),
        )]
    })
}

async fn failures() -> Result<DoctorFinding> {
    let since = minutes_ago(24 * 60);
    let count = WorkflowInstance::query()
        .filter(WorkflowInstance::status.eq(InstanceStatus::Failed))
        .filter(WorkflowInstance::ended_at.gt(since))
        .count()
        .await?;
    Ok(DoctorFinding::new(
        DoctorLevel::Ok,
        "failures",
        format!("{count} instance(s) failed in the last 24 hours."),
    ))
}

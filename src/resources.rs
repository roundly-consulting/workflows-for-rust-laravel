//! JSON resources (the PHP twin's `Http\Resources`), with the same keys.
//!
//! No class name crosses the wire: owners, subjects and users render through the toolkit's
//! [`RenderReference`](package_toolkit_for_rust_laravel::reference::RenderReference) under the
//! roles [`OWNER_ROLE`], [`SUBJECT_ROLE`] and [`USER_ROLE`] (`{"id", "type"}` by default), which a
//! host swaps to add a name or an avatar (the PHP `workflows.resources.*` config).

use enums_for_rust_laravel::Helpers;
use package_toolkit_for_rust_laravel::reference::{ModelRef, RefKey, render_one};
use serde_json::{Map, Value, json};

use crate::data::{CatalogueEntry, DryRunResult, InstanceDetail, OverlayReport, ValidationReport, VersionDiff};
use crate::error::Result;
use crate::models::{StepRun, WorkflowDefinition, WorkflowEscalation, WorkflowInstance, WorkflowVersion, WorkflowWait};
use crate::subjects::SubjectType;
use crate::templates::TemplatePayload;
use crate::time::{Timestamp, iso};

/// The role owners render under.
pub const OWNER_ROLE: &str = "workflows.owner";
/// The role subjects render under.
pub const SUBJECT_ROLE: &str = "workflows.subject";
/// The role users (starters, publishers) render under.
pub const USER_ROLE: &str = "workflows.user";

/// The failure codes whose stored message stays internal.
pub const OPAQUE: &[&str] = &["exception", "worker_timeout"];

fn at(instant: Option<Timestamp>) -> Value {
    instant.map_or(Value::Null, |instant| Value::String(iso(instant)))
}

fn enumeration<E: Helpers + Copy>(value: E, raw: &str) -> Value {
    json!({ "value": raw, "label": value.label() })
}

async fn reference(role: &str, reference: Option<ModelRef>) -> Result<Value> {
    Ok(match reference {
        Some(reference) => render_one(role, &reference).await?,
        None => Value::Null,
    })
}

fn reference_of<K: Into<RefKey>>(kind: Option<&String>, id: Option<K>) -> Option<ModelRef> {
    Some(ModelRef::new(kind?.clone(), id?))
}

/// A stored failure message, unless the code keeps it internal.
#[must_use]
pub fn message(code: Option<&str>, message: Option<&str>) -> Option<String> {
    if code.is_some_and(|code| OPAQUE.contains(&code)) {
        return Some(crate::messages::get("failures.exception", &[]));
    }
    message.map(str::to_owned)
}

/// A definition.
///
/// # Errors
///
/// A query failure, the reference renderer failing.
pub async fn definition(definition: &WorkflowDefinition) -> Result<Value> {
    let current = crate::engine::definitions::current_version(definition)
        .await?
        .map(|version| version.number);
    let draft = crate::actions::definitions::drafts::find(definition).await?.is_some();
    Ok(json!({
        "id": definition.id,
        "key": definition.key,
        "name": definition.name,
        "description": definition.description,
        "subject_type": definition.subject_key,
        "status": enumeration(definition.status, definition.status.as_str()),
        "owner": reference(OWNER_ROLE, definition.owner()).await?,
        "current_version": current,
        "draft": draft,
        "created_at": at(definition.created_at),
        "updated_at": at(definition.updated_at),
    }))
}

/// A version.
///
/// # Errors
///
/// The reference renderer failing.
pub async fn version(version: &WorkflowVersion) -> Result<Value> {
    Ok(json!({
        "id": version.id,
        "number": version.number,
        "status": enumeration(version.status, version.status.as_str()),
        "graph": version.graph,
        "trigger": version.trigger,
        "actor": enumeration(version.actor_mode, version.actor_mode.as_str()),
        "checksum": version.checksum,
        "review_flags": version.review_flags.clone().unwrap_or_else(|| Value::Array(Vec::new())),
        "published_at": at(version.published_at),
        "published_by": reference(USER_ROLE, reference_of(version.publisher_type.as_ref(), version.publisher_id)).await?,
    }))
}

/// An instance; with `detail`, its definition key, version number, step runs, waits and
/// escalations too (the PHP resource's loaded relations).
///
/// # Errors
///
/// The reference renderer failing.
pub async fn instance(instance: &WorkflowInstance, detail: Option<&InstanceDetail>) -> Result<Value> {
    let failure = instance.failure_code.as_ref().map(|code| {
        json!({
            "code": code,
            "message": message(Some(code), instance.failure_message.as_deref()),
            "node": instance.failed_node_id,
            "details": instance.details(),
        })
    });
    let mut rendered = Map::new();
    rendered.insert("id".to_owned(), json!(instance.ulid));
    rendered.insert(
        "definition".to_owned(),
        json!(
            detail
                .and_then(|detail| detail.definition.as_ref())
                .map(|definition| &definition.key)
        ),
    );
    rendered.insert(
        "version".to_owned(),
        json!(
            detail
                .and_then(|detail| detail.version.as_ref())
                .map(|version| version.number)
        ),
    );
    rendered.insert(
        "status".to_owned(),
        enumeration(instance.status, instance.status.as_str()),
    );
    rendered.insert("subject".to_owned(), reference(SUBJECT_ROLE, instance.subject()).await?);
    rendered.insert("subject_type".to_owned(), json!(instance.subject_key));
    rendered.insert("owner".to_owned(), reference(OWNER_ROLE, instance.owner()).await?);
    rendered.insert(
        "trigger".to_owned(),
        json!({ "type": instance.trigger_type.as_str(), "key": instance.trigger_key }),
    );
    rendered.insert("started_by".to_owned(), reference(USER_ROLE, instance.starter()).await?);
    rendered.insert("current_node".to_owned(), json!(instance.current_node_id));
    rendered.insert("steps_count".to_owned(), json!(instance.steps_count));
    rendered.insert("depth".to_owned(), json!(instance.depth));
    rendered.insert("failure".to_owned(), failure.unwrap_or(Value::Null));
    rendered.insert("started_at".to_owned(), at(instance.started_at));
    rendered.insert("ended_at".to_owned(), at(instance.ended_at));
    if let Some(detail) = detail {
        rendered.insert(
            "steps".to_owned(),
            Value::Array(detail.step_runs.iter().map(step_run).collect()),
        );
        rendered.insert(
            "waits".to_owned(),
            Value::Array(detail.waits.iter().map(wait).collect()),
        );
        rendered.insert(
            "escalations".to_owned(),
            Value::Array(detail.escalations.iter().map(escalation).collect()),
        );
    }
    Ok(Value::Object(rendered))
}

/// A step run.
#[must_use]
pub fn step_run(run: &StepRun) -> Value {
    let error = run.error_code.as_ref().map(|code| {
        json!({
            "code": code,
            "message": message(Some(code), run.error_message.as_deref()),
            "retryable": run.error_retryable,
            "details": run.details(),
        })
    });
    json!({
        "node": run.node_id,
        "type": run.node_type,
        "visit": run.visit,
        "attempt": run.attempt,
        "status": enumeration(run.status, run.status.as_str()),
        "outcome": run.outcome,
        "input": run.input,
        "output": run.output,
        "error": error,
        "scheduled_for": at(run.scheduled_for),
        "started_at": at(run.started_at),
        "finished_at": at(run.finished_at),
    })
}

/// A wait.
#[must_use]
pub fn wait(wait: &WorkflowWait) -> Value {
    json!({
        "kind": enumeration(wait.kind, wait.kind.as_str()),
        "due_at": at(wait.due_at),
        "event": wait.event_key,
        "status": enumeration(wait.status, wait.status.as_str()),
    })
}

/// An escalation.
#[must_use]
pub fn escalation(escalation: &WorkflowEscalation) -> Value {
    json!({
        "level": escalation.level,
        "due_at": iso(escalation.due_at),
        "status": enumeration(escalation.status, escalation.status.as_str()),
        "fired_at": at(escalation.fired_at),
    })
}

/// A catalogue entry.
#[must_use]
pub fn catalogue_entry(entry: &CatalogueEntry) -> Value {
    entry.to_value()
}

/// A dry-run result.
#[must_use]
pub fn dry_run(result: &DryRunResult) -> Value {
    result.to_value()
}

/// An overlay.
#[must_use]
pub fn overlay(report: &OverlayReport) -> Value {
    report.to_value()
}

/// A subject type.
#[must_use]
pub fn subject_type(kind: &SubjectType) -> Value {
    kind.to_value()
}

/// A template.
#[must_use]
pub fn template(template: &TemplatePayload) -> Value {
    template.to_value()
}

/// A validation report.
#[must_use]
pub fn validation_report(report: &ValidationReport) -> Value {
    report.to_value()
}

/// A version diff.
#[must_use]
pub fn version_diff(diff: &VersionDiff) -> Value {
    diff.to_value()
}

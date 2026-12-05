//! Delivering event signals to waiting instances (the PHP `Signals`).

use laravel::model::update;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value};

use crate::config::WorkflowsConfig;
use crate::enums::{SignalKind, WaitKind, WaitStatus};
use crate::error::Result;
use crate::models::{WorkflowInstance, WorkflowWait};
use crate::subjects::{HostModel, same};
use crate::values::ValueScope;

/// Claims the pending event waits on `key` that `subject`/`owner` reach and the payload
/// matches, and resumes them. Returns how many it resumed.
pub(crate) async fn send(
    key: &str,
    subject: Option<&HostModel>,
    payload: Map<String, Value>,
    owner: Option<&ModelRef>,
    internal: bool,
) -> Result<i64> {
    let waits = WorkflowWait::query()
        .filter(WorkflowWait::status.eq(WaitStatus::Pending))
        .filter(WorkflowWait::kind.eq(WaitKind::Event))
        .filter(WorkflowWait::event_key.eq(key.to_owned()))
        .filter(WorkflowWait::deleted_at.is_null())
        .order_by(WorkflowWait::id.asc())
        .get()
        .await?;
    let stored = crate::failure::php_value(Value::Object(payload.clone()));
    let mut resumed = 0;
    for wait in waits {
        let Some(instance) = WorkflowInstance::query()
            .filter(WorkflowInstance::id.eq(wait.instance_id))
            .filter(WorkflowInstance::deleted_at.is_null())
            .first()
            .await?
        else {
            continue;
        };
        if !internal && !reaches(&wait, &instance, subject, owner).await? {
            continue;
        }
        if !matches_payload(&wait, &payload).await? {
            continue;
        }
        let token = laravel::str::ulid().to_string();
        let now = Some(crate::time::now());
        let claimed = update!(WorkflowWait::query()
            .filter(WorkflowWait::id.eq(wait.id))
            .filter(WorkflowWait::status.eq(WaitStatus::Pending)) {
            status: WaitStatus::Claimed,
            claim_token: Some(token),
            claimed_at: now,
            payload: Some(stored.clone()),
            updated_at: now,
        })
        .await?;
        if claimed == 1 {
            resumed += 1;
            super::queue::resume(wait.step_run_id, Some(wait.id), SignalKind::Event).await?;
        }
    }
    Ok(resumed)
}

async fn matches_payload(wait: &WorkflowWait, payload: &Map<String, Value>) -> Result<bool> {
    let Some(condition) = wait
        .matching
        .as_ref()
        .and_then(|matching| matching.get("where"))
        .and_then(crate::graph::php_object)
    else {
        return Ok(true);
    };
    let mut scope = ValueScope::empty(crate::time::now(), &WorkflowsConfig::current().default_timezone());
    scope.trigger = payload.clone();
    crate::conditions::evaluate(&condition, &scope).await
}

async fn reaches(
    wait: &WorkflowWait,
    instance: &WorkflowInstance,
    subject: Option<&HostModel>,
    owner: Option<&ModelRef>,
) -> Result<bool> {
    let instance_owner = match instance.owner() {
        Some(_) => match super::runtime::owner(instance).await? {
            Some(found) => Some(found),
            None => return Ok(false),
        },
        None => None,
    };
    if !same(instance_owner.as_ref(), owner) {
        return Ok(false);
    }
    let match_subject =
        wait.matching.as_ref().and_then(|matching| matching.get("subject")) != Some(&Value::Bool(false));
    if !match_subject {
        return Ok(true);
    }
    let Some(subject) = subject else {
        return Ok(instance.subject_type.is_none());
    };
    Ok(same(instance.subject().as_ref(), Some(&subject.reference())))
}

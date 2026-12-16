//! The lifecycle bridge (`lifecycle` feature, the PHP `Bridges\Lifecycle`): the `transition`
//! step runs lifecycle transitions, transitions emit `lifecycle.<lifecycle>.<transition>`
//! events (`WORKFLOWS_LIFECYCLE_EMIT_TRANSITIONS`), and lifecycle errors map to step failures.

use std::sync::Arc;

use laravel::event::Event;
use lifecycle_for_rust_laravel::events::LifecycleTransitioned;
use lifecycle_for_rust_laravel::subject::Subjects as LifecycleSubjects;
use lifecycle_for_rust_laravel::{LifecycleConfig, LifecycleError, LifecycleHandle};
use package_toolkit_for_rust_laravel::async_trait;
use serde_json::{Map, json};

use crate::config::WorkflowsConfig;
use crate::contracts::TransitionAdapter;
use crate::data::{Actor, EmitData, TransitionOutcome};
use crate::engine::StepFailure;
use crate::failure::FailureCode;
use crate::subjects::HostModel;

fn limit(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// Runs transitions through the lifecycle package (the PHP `LifecycleTransitionAdapter`).
#[derive(Debug, Clone, Copy, Default)]
pub struct LifecycleTransitionAdapter;

#[async_trait]
impl TransitionAdapter for LifecycleTransitionAdapter {
    async fn attempt(
        &self,
        subject: &HostModel,
        lifecycle: Option<&str>,
        transition: &str,
        actor: &Actor,
        idempotency_key: &str,
        reason: &str,
    ) -> laravel::Result<TransitionOutcome> {
        let mut handle = LifecycleHandle::new(subject.reference());
        if let Some(lifecycle) = lifecycle {
            handle = handle.on(lifecycle);
        }
        handle = match (&actor.user, actor.is_system()) {
            (Some(user), false) => handle.by_ref(user.clone()),
            _ => handle.as_system(),
        };
        let max = usize::try_from(LifecycleConfig::current().history_reason_max_length.get()).unwrap_or(1000);
        let attempt = handle
            .because(limit(reason, max))
            .idempotency_key(limit(idempotency_key, 191))
            .attempt(transition)
            .await?;
        if attempt.succeeded {
            return Ok(TransitionOutcome::applied());
        }
        let denial = attempt.decision.first();
        Ok(TransitionOutcome::denied(
            denial.map_or_else(|| "denied".to_owned(), |denial| denial.code.clone()),
            denial.map_or_default(|denial| denial.message.clone()),
            attempt.decision.is_retryable(),
            attempt.decision.retry_after,
        ))
    }

    async fn has_transition(&self, morph: &str, lifecycle: Option<&str>, transition: &str) -> Option<bool> {
        let subjects = package_toolkit_for_rust_laravel::app::resolve::<LifecycleSubjects>()
            .await
            .ok()?;
        let entry = subjects.get(morph).ok()?;
        Some(
            entry
                .lifecycle(lifecycle)
                .is_ok_and(|(_, definition)| definition.transition(transition).is_some()),
        )
    }

    async fn state_attributes(&self, morph: &str) -> Vec<String> {
        let Ok(subjects) = package_toolkit_for_rust_laravel::app::resolve::<LifecycleSubjects>().await else {
            return Vec::new();
        };
        subjects.get(morph).map_or_default(|entry| {
            entry
                .lifecycles
                .iter()
                .map(|(attribute, _)| attribute.clone())
                .collect()
        })
    }
}

fn failures(error: &laravel::Error) -> Option<StepFailure> {
    let error = error.downcast_ref::<LifecycleError>()?;
    let message = error.to_string();
    Some(match error {
        LifecycleError::IdempotencyConflict { .. } => {
            StepFailure::permanent(FailureCode::IdempotencyConflict.as_str(), message, None)
        }
        LifecycleError::ConcurrentTransition { .. } => {
            StepFailure::transient(FailureCode::TransitionConflict.as_str(), message, None, None)
        }
        LifecycleError::InvalidUsage(_)
        | LifecycleError::UnknownLifecycle(_)
        | LifecycleError::SubjectTrashed(_)
        | LifecycleError::SubjectNotPersisted(_) => {
            StepFailure::permanent(FailureCode::TransitionUnusable.as_str(), message, None)
        }
        LifecycleError::DirectStateWrite { .. } => StepFailure::permanent(
            FailureCode::FieldWriteRefused.as_str(),
            crate::messages::get("failures.field_write_refused", &[]),
            None,
        ),
        _ => return None,
    })
}

fn segment(value: &str) -> String {
    let lowered = value.to_lowercase();
    let mut out = String::new();
    let mut gap = false;
    for character in lowered.chars() {
        if character.is_ascii_lowercase() || character.is_ascii_digit() || character == '_' {
            out.push(character);
            gap = false;
        } else if !gap {
            out.push('_');
            gap = true;
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        "unnamed".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Emits a lifecycle transition as a workflow event (the PHP `EmitLifecycleTransition`). The
/// transition has committed, so a failure is reported, never returned to the host's
/// `transition()`; `lifecycle:{history_id}` keeps a redelivery idempotent.
#[allow(clippy::unnecessary_wraps)] // the listener signature wants a Result
async fn emit(event: Event<LifecycleTransitioned>) -> laravel::Result<()> {
    if let Err(error) = emitted(event).await {
        laravel::report(error);
    }
    Ok(())
}

async fn emitted(event: Event<LifecycleTransitioned>) -> laravel::Result<()> {
    if !WorkflowsConfig::current().lifecycle_emit_transitions {
        return Ok(());
    }
    let kind = event.kind.as_str();
    let key = format!(
        "lifecycle.{}.{}",
        segment(&event.lifecycle),
        segment(event.transition.as_deref().unwrap_or(kind))
    );
    // A subject workflows can't load (not a registered type, or gone) emits nothing: emitted
    // subject-less, it would reach subject-less waits and definitions PHP never reaches.
    // PHP emits about the event's own model, trashed or not.
    let Some(subject) = crate::subjects::subjects()
        .await
        .load_with_trashed(&event.subject)
        .await?
    else {
        return Ok(());
    };
    let mut payload = Map::new();
    payload.insert("lifecycle".to_owned(), json!(event.lifecycle));
    payload.insert("transition".to_owned(), json!(event.transition));
    payload.insert("kind".to_owned(), json!(kind));
    payload.insert("from".to_owned(), json!(event.from));
    payload.insert("to".to_owned(), json!(event.to));
    payload.insert("history_id".to_owned(), json!(event.history_id));
    let mut data = EmitData::new(key)
        .subject_model(Some(subject))
        .payload(payload)
        .user(event.actor.clone());
    data.idempotency_key = Some(format!("lifecycle:{}", event.history_id));
    crate::handles::workflows().await.emit_with(data).await?;
    Ok(())
}

/// Binds the adapter, maps the errors and listens for transitions.
pub(crate) fn register(app: &mut laravel::container::Registrar, mappers: &crate::engine::ExceptionMappers) {
    app.instance_as(Arc::new(LifecycleTransitionAdapter) as Arc<dyn TransitionAdapter>);
    mappers.register(Arc::new(failures));
    app.events().listen(emit);
}

#[cfg(test)]
mod tests {
    use super::segment;

    #[test]
    fn segments_match_php() {
        assert_eq!(segment("Order Flow!"), "order_flow");
        assert_eq!(segment("---"), "unnamed");
        assert_eq!(segment("a__b"), "a__b");
    }
}

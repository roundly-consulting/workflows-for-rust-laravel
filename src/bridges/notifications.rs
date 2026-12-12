//! The notifications bridge (`notifications` feature, the PHP `Bridges\Notifications`): the
//! `notify` step and escalation action send through the notifications package, and its
//! refusals map to step failures.

use std::sync::Arc;

use notifications_for_rust_laravel::host::Context;
use notifications_for_rust_laravel::types::TypeRegistry;
use notifications_for_rust_laravel::{ContextKey, HostModelKey, NotificationsError, SendNotification, notifications};
use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value, json};

use crate::config::{NotificationContext, WorkflowsConfig};
use crate::contracts::NotifyContext;
use crate::data::{PartyReference, ValidationError};
use crate::engine::StepFailure;
use crate::engine::escalations::{EscalationAction, EscalationActions};
use crate::enums::ValidationCode;
use crate::failure::FailureCode;
use crate::steps::{
    Outcome, StepCatalogue, StepContext, StepError, StepOutcome, StepResult, StepType, ValidationScope,
};

/// The `notify` step (the PHP `NotifyStep`).
#[derive(Debug, Clone, Copy, Default)]
pub struct NotifyStep;

impl NotifyStep {
    /// Validates a `notify` config (the step's or an escalation action's) at `path`.
    pub async fn validate_action(
        config: &Map<String, Value>,
        scope: &ValidationScope,
        path: &str,
    ) -> Vec<ValidationError> {
        let mut errors =
            crate::conditions::validate_parties(config.get("recipients"), scope, &format!("{path}/recipients")).await;
        let kind = config.get("notification").and_then(Value::as_str);
        let known = match kind {
            Some(kind) => TypeRegistry::current().await.has(kind),
            None => false,
        };
        if !known {
            let mut params = Map::new();
            params.insert("notification".to_owned(), json!(kind.unwrap_or_default()));
            errors.push(ValidationError::make(
                ValidationCode::UnknownNotificationType,
                scope.node_id(),
                None,
                Some(&format!("{path}/notification")),
                params,
            ));
        }
        errors
    }

    /// Sends the notification to the config's recipients; how many there were.
    pub async fn send(context: &StepContext, config: &Map<String, Value>, key: &str) -> Result<usize, StepError> {
        let parties = PartyReference::list(config.get("recipients"));
        let recipients = context.parties(&parties).await?;
        if recipients.is_empty() {
            return Ok(0);
        }
        let mut data = Map::new();
        for (name, value) in crate::php::map(config.get("data")) {
            let resolved = crate::values::resolve(&value, context.scope()).await?.plain().await;
            data.insert(name, resolved);
        }
        let actor = (config.get("actor").and_then(Value::as_str) == Some("triggered_by"))
            .then(|| context.scope().starter.clone())
            .flatten();
        let kind = crate::php::read_string(config, "notification", "");
        let count = recipients.len();
        let mut input = SendNotification::new(kind, recipients).data(data);
        if let Some(subject) = context.subject() {
            input = input.about(subject.reference());
        }
        input.actor = actor;
        input.context = notify_context(context).await?;
        input.idempotency_key = Some(key.to_owned());
        notifications().await?.send(input).await.map_err(laravel::Error::from)?;
        Ok(count)
    }
}

/// Whether the notifications context columns can hold `owner`'s key (the PHP `storable`): its key
/// type is notifications' context key type (`uuid-context-keys` / `ulid-context-keys`, which the
/// owner key features forward), and an integer is positive. Any other owner goes without a context
/// rather than failing the send.
fn storable(owner: &ModelRef) -> bool {
    ContextKey::from_ref(&owner.id).is_some() && owner.id.as_int().is_none_or(|id| id > 0)
}

/// The inbox context. `custom` with no resolver bound fails the send, as PHP's container does on
/// a context class it cannot build; it never sends without the context the host asked for.
async fn notify_context(context: &StepContext) -> Result<Option<Context>, StepError> {
    let owner = context.owner();
    Ok(match WorkflowsConfig::current().notifications_context {
        NotificationContext::Off => None,
        NotificationContext::Owner => owner.filter(|owner| storable(owner)).cloned().map(Context::of),
        NotificationContext::Custom => {
            let Some(resolver) = crate::contracts::notification_context().await else {
                return Err(StepError::Workflows(
                    crate::error::WorkflowsError::InvalidConfiguration(
                        "[WORKFLOWS_NOTIFICATIONS_CONTEXT] is custom, but no ResolvesNotificationContext is bound."
                            .to_owned(),
                    ),
                ));
            };
            let subject = context.subject().map(|subject| subject.reference());
            match resolver
                .notification_context(context.instance(), owner, subject.as_ref())
                .await
            {
                Some(NotifyContext::Key(key)) => Some(Context::key(key)),
                Some(NotifyContext::Model(model)) => Some(Context::of(model)),
                None => None,
            }
        }
    })
}

#[async_trait]
impl StepType for NotifyStep {
    fn key(&self) -> String {
        "notify".to_owned()
    }

    fn label(&self) -> String {
        crate::messages::get("steps.types.notify.label", &[])
    }

    fn description(&self) -> Option<String> {
        let line = crate::messages::get("steps.types.notify.description", &[]);
        (!line.starts_with("workflows::")).then_some(line)
    }

    fn category(&self) -> String {
        "action".to_owned()
    }

    fn has_side_effects(&self) -> bool {
        true
    }

    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["notification", "recipients"],
            "additionalProperties": false,
            "properties": {
                "notification": {"type": "string", "minLength": 1, "maxLength": 100},
                "recipients": {"$ref": "#/$defs/parties"},
                "data": {"type": "object"},
                "actor": {"enum": ["triggered_by", null]}
            }
        })
    }

    fn outcomes(&self, _config: &Map<String, Value>) -> Vec<Outcome> {
        vec![Outcome::next()]
    }

    async fn validate_config(&self, config: &Map<String, Value>, scope: &ValidationScope) -> Vec<ValidationError> {
        Self::validate_action(config, scope, "").await
    }

    async fn handle(&self, context: &StepContext) -> StepOutcome {
        let count = Self::send(context, context.config(), context.idempotency_key()).await?;
        let mut output = Map::new();
        output.insert("recipients".to_owned(), json!(count));
        Ok(StepResult::complete("next", output))
    }

    async fn simulate(&self, context: &StepContext) -> Option<StepOutcome> {
        let kind = crate::php::read_string(context.config(), "notification", "");
        let mut output = Map::new();
        output.insert("recipients".to_owned(), Value::Null);
        let mut details = Map::new();
        details.insert("notification".to_owned(), json!(kind));
        Some(Ok(
            StepResult::complete("next", output).would_do(format!("notify {kind}"), details)
        ))
    }
}

/// The `notify` escalation action.
#[derive(Debug, Clone, Copy, Default)]
struct NotifyAction;

#[async_trait]
impl EscalationAction for NotifyAction {
    async fn run(&self, context: &StepContext, config: &Map<String, Value>, key: &str) -> Result<(), StepError> {
        NotifyStep::send(context, config, key).await.map(|_| ())
    }

    async fn validate(&self, config: &Map<String, Value>, scope: &ValidationScope, path: &str) -> Vec<ValidationError> {
        NotifyStep::validate_action(config, scope, path).await
    }
}

fn failures(error: &laravel::Error) -> Option<StepFailure> {
    let error = error.downcast_ref::<NotificationsError>()?;
    let permanent = matches!(
        error,
        NotificationsError::MissingAccessCheck { .. }
            | NotificationsError::InvalidSubject { .. }
            | NotificationsError::UnexpectedSubject { .. }
            | NotificationsError::SubjectRequired { .. }
            | NotificationsError::UnknownType { .. }
            | NotificationsError::InvalidData { .. }
            | NotificationsError::DataTooLarge { .. }
            | NotificationsError::InvalidContext
            | NotificationsError::UnknownChannel { .. }
            | NotificationsError::InvalidRecipient { .. }
    );
    permanent.then(|| {
        StepFailure::permanent(
            format!("{}:{}", FailureCode::NotificationRefused.as_str(), error.code()),
            error.to_string(),
            None,
        )
    })
}

/// Registers the step, the escalation action and the error mapping.
pub(crate) fn register(
    catalogue: &StepCatalogue,
    escalations: &EscalationActions,
    mappers: &crate::engine::ExceptionMappers,
) {
    if let Err(error) = catalogue.register_builtin(Arc::new(NotifyStep)) {
        catalogue.record(error);
    }
    escalations.register("notify", Arc::new(NotifyAction));
    mappers.register(Arc::new(failures));
}

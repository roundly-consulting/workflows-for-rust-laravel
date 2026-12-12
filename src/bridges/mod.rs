//! Optional integrations with sibling crates, each behind a Cargo feature (the PHP twin's
//! `Bridges`, which switch on when the sibling package is installed).

use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value};

use crate::data::ValidationError;
use crate::error::Result;

#[cfg(feature = "approvals")]
pub mod approvals;
#[cfg(feature = "forms")]
mod forms;
#[cfg(feature = "lifecycle")]
pub mod lifecycle;
#[cfg(feature = "notifications")]
pub mod notifications;
#[cfg(feature = "opening-hours")]
pub mod opening_hours;
#[cfg(feature = "teams")]
pub mod teams;
#[cfg(feature = "webhooks")]
pub mod webhooks;

/// The bridges compiled in.
#[must_use]
pub fn installed() -> Vec<&'static str> {
    let mut installed = Vec::new();
    if cfg!(feature = "approvals") {
        installed.push("approvals");
    }
    if cfg!(feature = "forms") {
        installed.push("forms");
    }
    if cfg!(feature = "lifecycle") {
        installed.push("lifecycle");
    }
    if cfg!(feature = "notifications") {
        installed.push("notifications");
    }
    if cfg!(feature = "opening-hours") {
        installed.push("opening-hours");
    }
    if cfg!(feature = "teams") {
        installed.push("teams");
    }
    if cfg!(feature = "webhooks") {
        installed.push("webhooks");
    }
    installed
}

/// The host keys each compiled-in bridge shares with workflows: the workflows setting, the type
/// the bridge stores, the bridge's setting and the type workflows stores. The two types must be
/// equal: the features forward them, and a mismatch left is one no build can hold (approvals keeps
/// approvers and approvables in one type, which a subject type other than the user type splits).
#[must_use]
#[allow(clippy::vec_init_then_push)] // one push per bridge, each behind its feature
pub(crate) fn key_types() -> Vec<(&'static str, &'static str, &'static str, &'static str)> {
    #[allow(unused_mut)] // no bridge compiled in
    let mut pairs: Vec<(&'static str, &'static str, &'static str, &'static str)> = Vec::new();
    #[cfg(feature = "approvals")]
    {
        let approvals = approvals_for_rust_laravel::host_key_type();
        pairs.push((
            "WORKFLOWS_KEY_TYPE",
            approvals,
            "APPROVALS_KEY_TYPE (approvers)",
            crate::keys::key_type(),
        ));
        pairs.push((
            "WORKFLOWS_SUBJECT_KEY_TYPE",
            approvals,
            "APPROVALS_KEY_TYPE (approvables)",
            crate::keys::subject_key_type(),
        ));
    }
    #[cfg(feature = "forms")]
    pairs.push((
        "WORKFLOWS_KEY_TYPE",
        forms_for_rust_laravel::host_key_type(),
        "FORMS_KEY_TYPE (senders)",
        crate::keys::key_type(),
    ));
    #[cfg(feature = "lifecycle")]
    {
        pairs.push((
            "WORKFLOWS_SUBJECT_KEY_TYPE",
            lifecycle_for_rust_laravel::subject_key_type(),
            "LIFECYCLE_KEY_TYPE",
            crate::keys::subject_key_type(),
        ));
        pairs.push((
            "WORKFLOWS_KEY_TYPE",
            lifecycle_for_rust_laravel::actor_key_type(),
            "LIFECYCLE_ACTOR_KEY_TYPE",
            crate::keys::key_type(),
        ));
    }
    #[cfg(feature = "notifications")]
    {
        pairs.push((
            "WORKFLOWS_KEY_TYPE",
            notifications_for_rust_laravel::host_key_type(),
            "NOTIFICATIONS_KEY_TYPE (recipients)",
            crate::keys::key_type(),
        ));
        pairs.push((
            "WORKFLOWS_SUBJECT_KEY_TYPE",
            notifications_for_rust_laravel::subject_key_type(),
            "NOTIFICATIONS_SUBJECT_KEY_TYPE",
            crate::keys::subject_key_type(),
        ));
    }
    #[cfg(feature = "opening-hours")]
    pairs.push((
        "WORKFLOWS_OWNER_KEY_TYPE",
        opening_hours_for_rust_laravel::host_key_type(),
        "OPENING_HOURS_KEY_TYPE (calendar owners)",
        crate::keys::owner_key_type(),
    ));
    #[cfg(feature = "teams")]
    pairs.push((
        "WORKFLOWS_KEY_TYPE",
        teams_for_rust_laravel::host_key_type(),
        "TEAMS_KEY_TYPE (members)",
        crate::keys::key_type(),
    ));
    #[cfg(feature = "webhooks")]
    pairs.push((
        "WORKFLOWS_OWNER_KEY_TYPE",
        webhooks_for_rust_laravel::owner_key_type(),
        "WEBHOOKS_KEY_TYPE (endpoint owners)",
        crate::keys::owner_key_type(),
    ));
    pairs
}

/// Whether the bridge `name` is compiled in.
#[must_use]
pub fn available(name: &str) -> bool {
    installed().contains(&name)
}

/// Whether the form `form` exists (`None`: no forms bridge).
#[cfg_attr(not(feature = "forms"), allow(clippy::unused_async))]
pub(crate) async fn forms_exist(form: &str) -> Option<bool> {
    #[cfg(feature = "forms")]
    return Some(forms::exists(form).await);
    #[cfg(not(feature = "forms"))]
    {
        let _ = form;
        None
    }
}

/// Validates (and optionally submits) a form trigger's input.
#[cfg_attr(not(feature = "forms"), allow(clippy::unused_async))]
pub(crate) async fn validate_form(
    form: &str,
    input: &Map<String, Value>,
    submit: bool,
    by: Option<&ModelRef>,
) -> Result<Map<String, Value>> {
    #[cfg(feature = "forms")]
    return forms::validate(form, input, submit, by).await;
    #[cfg(not(feature = "forms"))]
    {
        let _ = (form, input, submit, by);
        let mut errors = std::collections::BTreeMap::new();
        errors.insert(
            "form".to_owned(),
            vec![
                crate::failure::FailureCode::AdapterMissing
                    .message(&[("package", "forms-for-rust-laravel".to_owned())]),
            ],
        );
        Err(crate::error::WorkflowsError::InvalidTriggerInput { errors })
    }
}

/// Checks a webhook step's event against the webhooks package's catalogue.
// Async for the bridge's deliverer lookup; without the feature nothing is awaited.
#[cfg_attr(not(feature = "webhooks"), allow(clippy::unused_async))]
pub(crate) async fn validate_webhook_event(event: Option<&Value>, node: Option<&str>) -> Vec<ValidationError> {
    #[cfg(feature = "webhooks")]
    {
        let bridged = crate::contracts::webhooks()
            .await
            .is_some_and(|deliverer| deliverer.checks_webhook_event_types());
        if bridged {
            return webhooks::validate_event(event, node);
        }
        Vec::new()
    }
    #[cfg(not(feature = "webhooks"))]
    {
        let _ = (event, node);
        Vec::new()
    }
}

/// Wires the compiled-in bridges into the registries and the container.
#[allow(unused_variables)] // every bridge is optional
pub(crate) fn register(
    app: &mut laravel::container::Registrar,
    catalogue: &crate::steps::StepCatalogue,
    calendars: &crate::calendars::CalendarRegistry,
    escalations: &crate::engine::escalations::EscalationActions,
    mappers: &crate::engine::ExceptionMappers,
) {
    #[cfg(feature = "approvals")]
    approvals::register(app, catalogue, mappers);
    #[cfg(feature = "lifecycle")]
    lifecycle::register(app, mappers);
    #[cfg(feature = "notifications")]
    notifications::register(catalogue, escalations, mappers);
    #[cfg(feature = "opening-hours")]
    opening_hours::register(calendars);
    #[cfg(feature = "teams")]
    teams::register(app);
    #[cfg(feature = "webhooks")]
    webhooks::register(app, mappers);
}

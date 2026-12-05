use std::collections::BTreeMap;
use std::sync::Arc;

use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value};

use crate::config::WorkflowsConfig;
use crate::data::{ReviewFlag, ValidationError, ValidationReport};
use crate::enums::ValidationCode;
use crate::error::Result;
use crate::graph::{self, Edge, Graph, Node, params};
use crate::steps::{ADAPTERS, StepType, ValidationScope, catalogue, declared_inputs};
use crate::subjects::subjects;
use crate::time::Duration;

/// Validates a graph against the catalogue, the subject type and the owner's calendars.
#[derive(Debug, Clone, Copy, Default)]
pub struct ValidateGraph;

fn error(
    code: ValidationCode,
    node: Option<&str>,
    edge: Option<&Edge>,
    path: Option<&str>,
    params: Map<String, Value>,
) -> ValidationError {
    ValidationError::make(code, node, edge.map(Edge::reference), path, params)
}

fn invalid(node: Option<&str>, path: &str, keyword: &str, expected: &str) -> ValidationError {
    error(
        ValidationCode::InvalidConfig,
        node,
        None,
        Some(path),
        params([("keyword", Value::from(keyword)), ("expected", Value::from(expected))]),
    )
}

impl ValidateGraph {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// The validation report of `graph` (as the definition `definition_key` of `owner` with
    /// `subject_type` would publish it, with the draft's open review flags).
    ///
    /// # Errors
    ///
    /// The host's dynamic fields failing to resolve for `owner` (PHP's `forOwner` throws).
    #[allow(clippy::too_many_lines)]
    pub async fn execute(
        &self,
        graph: &Value,
        subject_type: Option<&str>,
        owner: Option<&ModelRef>,
        review_flags: &[ReviewFlag],
        definition_key: Option<&str>,
    ) -> Result<ValidationReport> {
        let structural = graph::structure(graph);
        if !structural.is_empty() {
            return Ok(ValidationReport::new(structural));
        }
        let parsed = Arc::new(graph::parse(graph));
        let mut errors = Vec::new();
        let registry = subjects().await;
        let mut subject_definition = None;
        if let Some(key) = subject_type {
            match registry.find(key) {
                Some(kind) => subject_definition = Some(Arc::new(kind.for_owner(owner).await?)),
                None => errors.push(error(
                    ValidationCode::UnknownSubjectType,
                    None,
                    None,
                    None,
                    params([("subject_type", Value::from(key))]),
                )),
            }
        }
        let owner_definition = match owner.and_then(|owner| registry.for_morph(&owner.kind)) {
            Some(kind) => Some(Arc::new(kind.for_owner(owner).await?)),
            None => None,
        };
        let trigger = parsed.trigger().cloned();
        let scope = ValidationScope::new(
            Arc::clone(&parsed),
            subject_definition.clone(),
            owner_definition,
            owner.cloned(),
            trigger
                .as_ref()
                .map_or_default(|trigger| declared_inputs(&Value::Object(trigger.config.clone()))),
            definition_key.map(str::to_owned),
        );
        errors.extend(settings(&parsed, owner).await);
        let catalogue = catalogue().await;
        let mut types: BTreeMap<String, Arc<dyn StepType>> = BTreeMap::new();
        for node in &parsed.nodes {
            if let Some(package) = catalogue.missing_adapter(&node.kind).await {
                errors.push(error(
                    ValidationCode::AdapterMissing,
                    Some(&node.id),
                    None,
                    None,
                    params([
                        ("type", Value::from(node.kind.clone())),
                        ("package", Value::from(package)),
                    ]),
                ));
                continue;
            }
            let Some(step) = catalogue.find(&node.kind) else {
                errors.push(error(
                    ValidationCode::UnknownNodeType,
                    Some(&node.id),
                    None,
                    None,
                    params([("type", Value::from(node.kind.clone()))]),
                ));
                continue;
            };
            types.insert(node.id.clone(), Arc::clone(&step));
            errors.extend(config(node, step.as_ref(), &scope.for_node(node), owner).await);
        }
        errors.extend(trigger_and_end(&parsed));
        errors.extend(outcomes(&parsed, &types));
        if let Some(trigger) = &trigger {
            for id in parsed.unreachable(&trigger.id) {
                errors.push(error(
                    ValidationCode::UnreachableNode,
                    Some(&id),
                    None,
                    None,
                    Map::new(),
                ));
            }
        }
        for cycle in graph::unguarded_cycles(&parsed, guards) {
            let first = cycle.first().cloned();
            let nodes = Value::Array(cycle.into_iter().map(Value::String).collect());
            errors.push(error(
                ValidationCode::CycleWithoutBreaker,
                first.as_deref(),
                None,
                None,
                params([("nodes", nodes)]),
            ));
        }
        if let (Some(trigger), Some(_), Some(kind)) = (&trigger, owner, &subject_definition)
            && !registry.resolvable(&kind.morph)
        {
            errors.push(error(
                ValidationCode::SubjectOwnerUnresolvable,
                Some(&trigger.id),
                None,
                None,
                params([("subject_type", Value::from(kind.key.clone()))]),
            ));
        }
        let kind = trigger
            .as_ref()
            .and_then(|trigger| trigger.config.get("trigger"))
            .and_then(Value::as_str);
        if parsed.settings.get("actor").and_then(Value::as_str) == Some("on_behalf_of")
            && let Some(kind @ ("schedule" | "webhook")) = kind
        {
            errors.push(error(
                ValidationCode::ActorRequiresUser,
                trigger.as_ref().map(|trigger| trigger.id.as_str()),
                None,
                Some("/trigger"),
                params([("trigger", Value::from(kind))]),
            ));
        }
        for flag in review_flags {
            errors.push(error(
                ValidationCode::UnresolvedImportReference,
                Some(&flag.node),
                None,
                Some(&flag.path),
                params([("reason", Value::from(flag.reason.clone()))]),
            ));
        }
        Ok(ValidationReport::new(errors))
    }
}

async fn settings(graph: &Graph, owner: Option<&ModelRef>) -> Vec<ValidationError> {
    let config = WorkflowsConfig::current();
    let mut errors = Vec::new();
    let settings = &graph.settings;
    if let Some(actor) = settings.get("actor")
        && !matches!(actor.as_str(), Some("system" | "on_behalf_of"))
    {
        errors.push(invalid(None, "/settings/actor", "enum", "system | on_behalf_of"));
    }
    if let Some(zone) = settings.get("timezone").filter(|zone| !zone.is_null())
        && !zone.as_str().is_some_and(crate::time::is_zone)
    {
        errors.push(invalid(None, "/settings/timezone", "format", "timezone"));
    }
    if let Some(calendar) = settings.get("calendar").filter(|calendar| !calendar.is_null()) {
        let known = match calendar.as_str() {
            Some(name) => crate::registry::calendars().await.has(name, owner).await,
            None => false,
        };
        if !known {
            errors.push(error(
                ValidationCode::UnknownCalendar,
                None,
                None,
                Some("/settings/calendar"),
                params([("calendar", Value::from(calendar.as_str().unwrap_or_default()))]),
            ));
        }
    }
    if let Some(limits) = settings.get("limits").filter(|limits| !limits.is_null()) {
        let max = config.max_steps.get();
        let bad = match crate::graph::php_object(limits) {
            None => !crate::php::is_empty_array(limits),
            Some(map) => match map.get("max_steps").filter(|value| !value.is_null()) {
                None => false,
                Some(value) => !value.as_i64().is_some_and(|steps| (2..=max).contains(&steps)),
            },
        };
        if bad {
            errors.push(invalid(None, "/settings/limits/max_steps", "maximum", &max.to_string()));
        }
    }
    if let Some(retry) = settings.get("retry").filter(|retry| !retry.is_null())
        && !retry_block(retry)
    {
        errors.push(invalid(None, "/settings/retry", "retry", "{max_attempts, backoff}"));
    }
    errors
}

async fn config(
    node: &Node,
    step: &dyn StepType,
    scope: &ValidationScope,
    owner: Option<&ModelRef>,
) -> Vec<ValidationError> {
    let config = Value::Object(node.config.clone());
    let mut errors: Vec<ValidationError> =
        crate::schema::validate(&step.config_schema(), &crate::failure::php_value(config.clone()))
            .into_iter()
            .map(|schema| {
                let path = if schema.path.is_empty() {
                    "/".to_owned()
                } else {
                    schema.path
                };
                invalid(Some(&node.id), &path, &schema.keyword, &schema.expected)
            })
            .collect();
    if !errors.is_empty() {
        return errors;
    }
    errors.extend(step.validate_config(&node.config, scope).await);
    errors.extend(calendars_in(&node.config, &node.id, "", owner).await);
    if let Some(retry) = &node.retry
        && !retry_block(&Value::Object(retry.clone()))
    {
        errors.push(invalid(Some(&node.id), "/retry", "retry", "{max_attempts, backoff}"));
    }
    if !node.escalations.is_empty() {
        errors.extend(escalations(node, step, scope, owner).await);
    }
    errors
}

async fn escalations(
    node: &Node,
    step: &dyn StepType,
    scope: &ValidationScope,
    owner: Option<&ModelRef>,
) -> Vec<ValidationError> {
    let id = Some(node.id.as_str());
    if !step.supports_escalations() {
        return vec![invalid(
            id,
            "/escalations",
            "escalations",
            "a type that supports escalations",
        )];
    }
    let max = WorkflowsConfig::current().escalations_max_levels.get();
    if i64::try_from(node.escalations.len()).unwrap_or(i64::MAX) > max {
        return vec![invalid(id, "/escalations", "maxItems", &max.to_string())];
    }
    let mut errors = Vec::new();
    for (level, escalation) in node.escalations.iter().enumerate() {
        let path = format!("/escalations/{level}");
        match escalation.get("after") {
            Some(after) if Duration::parse(after).is_some() => {
                let mut wrapper = Map::new();
                wrapper.insert("after".to_owned(), after.clone());
                errors.extend(calendars_in(&wrapper, &node.id, &path, owner).await);
            }
            _ => errors.push(invalid(id, &format!("{path}/after"), "duration", "duration")),
        }
        let actions = match escalation.get("actions") {
            Some(Value::Array(actions)) if !actions.is_empty() && actions.len() <= 5 => actions.clone(),
            _ => {
                errors.push(invalid(id, &format!("{path}/actions"), "actions", "1 to 5 actions"));
                continue;
            }
        };
        for (index, action) in actions.iter().enumerate() {
            errors.extend(self::action(node, step, action, scope, &format!("{path}/actions/{index}")).await);
        }
    }
    errors
}

async fn action(
    node: &Node,
    step: &dyn StepType,
    action: &Value,
    scope: &ValidationScope,
    path: &str,
) -> Vec<ValidationError> {
    let id = Some(node.id.as_str());
    let Some(map) = crate::graph::php_object(action) else {
        return vec![invalid(id, path, "type", "notify | reassign | start_workflow")];
    };
    let kind = map.get("type").and_then(Value::as_str);
    match kind {
        Some("reassign") => {
            if step.supports_reassign() {
                crate::conditions::validate_parties(map.get("to"), scope, &format!("{path}/to")).await
            } else {
                vec![invalid(
                    id,
                    &format!("{path}/type"),
                    "reassign",
                    "a type that supports reassign",
                )]
            }
        }
        Some("start_workflow") => start_target(&map, scope, path).await,
        Some(kind) if crate::escalation_actions().await.find(kind).is_some() => {
            match crate::escalation_actions().await.find(kind) {
                Some(registered) => registered.validate(&map, scope, path).await,
                None => Vec::new(),
            }
        }
        Some("notify") => {
            let package = ADAPTERS
                .iter()
                .find(|(key, _)| *key == "notify")
                .map_or("", |(_, package)| *package);
            vec![error(
                ValidationCode::AdapterMissing,
                id,
                None,
                Some(path),
                params([("type", Value::from("notify")), ("package", Value::from(package))]),
            )]
        }
        _ => vec![invalid(
            id,
            &format!("{path}/type"),
            "enum",
            "notify | reassign | start_workflow",
        )],
    }
}

async fn start_target(action: &Map<String, Value>, scope: &ValidationScope, path: &str) -> Vec<ValidationError> {
    let step = catalogue().await.find("start_workflow");
    let (Some(step), Some(definition)) = (step, action.get("definition").and_then(Value::as_str)) else {
        return vec![invalid(
            scope.node_id(),
            &format!("{path}/definition"),
            "required",
            "definition",
        )];
    };
    let mut config = Map::new();
    config.insert("definition".to_owned(), Value::from(definition));
    config.insert("wait".to_owned(), Value::Bool(false));
    step.validate_config(&config, scope)
        .await
        .into_iter()
        .map(|error| ValidationError {
            path: Some(format!("{path}{}", error.path.clone().unwrap_or_default())),
            ..error
        })
        .collect()
}

fn trigger_and_end(graph: &Graph) -> Vec<ValidationError> {
    let mut errors = Vec::new();
    let triggers = graph.nodes_of_type("trigger");
    if triggers.len() != 1 {
        errors.push(error(
            ValidationCode::TriggerCount,
            triggers.get(1).map(|trigger| trigger.id.as_str()),
            None,
            None,
            params([("count", Value::from(triggers.len()))]),
        ));
    }
    if graph.nodes_of_type("end").is_empty() {
        errors.push(error(ValidationCode::NoEnd, None, None, None, Map::new()));
    }
    for trigger in &triggers {
        for edge in graph.incoming(&trigger.id) {
            errors.push(error(
                ValidationCode::TriggerHasIncoming,
                Some(&trigger.id),
                Some(edge),
                None,
                Map::new(),
            ));
        }
    }
    for end in graph.nodes_of_type("end") {
        for edge in graph.outgoing(&end.id) {
            errors.push(error(
                ValidationCode::EndHasOutgoing,
                Some(&end.id),
                Some(edge),
                None,
                Map::new(),
            ));
        }
    }
    errors
}

fn guards(edge: &Edge, from: &Node) -> bool {
    match from.kind.as_str() {
        "loop" => edge.outcome.as_deref() == Some("continue"),
        "delay" => from
            .config
            .get("for")
            .and_then(Duration::parse)
            .is_some_and(|duration| duration.is_positive()),
        _ => false,
    }
}

fn outcomes(graph: &Graph, types: &BTreeMap<String, Arc<dyn StepType>>) -> Vec<ValidationError> {
    let mut errors = Vec::new();
    for node in &graph.nodes {
        let Some(step) = types.get(&node.id) else {
            continue;
        };
        if node.kind == "end" {
            continue;
        }
        let mut declared: Vec<(String, bool)> = Vec::new();
        for outcome in step.outcomes(&node.config) {
            match declared.iter_mut().find(|(key, _)| *key == outcome.key) {
                Some(existing) => existing.1 = outcome.required,
                None => declared.push((outcome.key.clone(), outcome.required)),
            }
        }
        let keys: Vec<&str> = declared.iter().map(|(key, _)| key.as_str()).collect();
        let mut seen: Vec<String> = Vec::new();
        for edge in graph.outgoing(&node.id) {
            if edge.outcome.is_none() && keys != ["next"] {
                errors.push(error(
                    ValidationCode::OutcomeLabelRequired,
                    Some(&node.id),
                    Some(edge),
                    None,
                    params([("outcome", Value::from(keys.join(", ")))]),
                ));
                continue;
            }
            let outcome = edge.outcome.clone().unwrap_or_else(|| "next".to_owned());
            if !keys.contains(&outcome.as_str()) {
                errors.push(error(
                    ValidationCode::UnknownOutcome,
                    Some(&node.id),
                    Some(edge),
                    None,
                    params([("outcome", Value::from(edge.outcome.clone().unwrap_or_default()))]),
                ));
                continue;
            }
            if seen.contains(&outcome) {
                errors.push(error(
                    ValidationCode::DuplicateOutcome,
                    Some(&node.id),
                    Some(edge),
                    None,
                    params([("outcome", Value::from(outcome))]),
                ));
                continue;
            }
            seen.push(outcome);
        }
        for (key, required) in &declared {
            if *required && !seen.contains(key) {
                errors.push(error(
                    ValidationCode::MissingOutcome,
                    Some(&node.id),
                    None,
                    None,
                    params([("outcome", Value::from(key.clone()))]),
                ));
            }
        }
    }
    errors
}

fn calendars_in<'a>(
    config: &'a Map<String, Value>,
    node: &'a str,
    path: &'a str,
    owner: Option<&'a ModelRef>,
) -> crate::calendars::BoxFuture<'a, Vec<ValidationError>> {
    Box::pin(async move {
        let mut errors = Vec::new();
        for (key, value) in config {
            let Some(map) = crate::graph::php_object(value) else {
                continue;
            };
            let has_unit = map.get("unit").is_some_and(|unit| !unit.is_null())
                && map.get("amount").is_some_and(|amount| !amount.is_null());
            if has_unit
                && let Some(calendar) = map.get("calendar").and_then(Value::as_str)
                && !crate::registry::calendars().await.has(calendar, owner).await
            {
                errors.push(error(
                    ValidationCode::UnknownCalendar,
                    Some(node),
                    None,
                    Some(&format!("{path}/{key}/calendar")),
                    params([("calendar", Value::from(calendar))]),
                ));
                continue;
            }
            errors.extend(calendars_in(&map, node, &format!("{path}/{key}"), owner).await);
        }
        errors
    })
}

fn retry_block(block: &Value) -> bool {
    let Some(map) = crate::graph::php_object(block) else {
        return false;
    };
    let cap = WorkflowsConfig::current().retry_max_attempts_cap.get();
    let attempts = map.get("max_attempts").cloned().unwrap_or(Value::from(1));
    let backoff = map.get("backoff").cloned().unwrap_or(Value::Array(Vec::new()));
    let attempts_ok = attempts
        .as_i64()
        .is_some_and(|attempts| attempts >= 1 && attempts <= cap)
        && (attempts.is_i64() || attempts.is_u64());
    let backoff_ok = match &backoff {
        Value::Array(items) => items.iter().all(|seconds| {
            seconds
                .as_i64()
                .is_some_and(|seconds| (0..=crate::data::MAX_BACKOFF_SECONDS).contains(&seconds))
        }),
        other => crate::php::is_empty_array(other),
    };
    attempts_ok && backoff_ok
}

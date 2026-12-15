//! The builtin step types.

use std::sync::LazyLock;

use package_toolkit_for_rust_laravel::async_trait;
use serde_json::{Map, Value, json};

use super::{Outcome, StepContext, StepError, StepOutcome, StepResult, StepType, ValidationScope, WaitSpec};
use crate::conditions;
use crate::config::WorkflowsConfig;
use crate::data::{Signal, StartData, ValidationError};
use crate::enums::{DurationUnit, FieldType, InstanceStatus, Severity, SignalKind, TriggerType, ValidationCode};
use crate::failure::FailureCode;
use crate::graph::params;
use crate::models::WorkflowInstance;
use crate::subjects::FieldDefinition;
use crate::time::{self, Duration};
use crate::values::{self, Resolved};

/// A dotted event key (`order.paid`).
pub const EVENT_KEY: &str = r"^[a-z0-9_]+(\.[a-z0-9_]+)*$";

static EVENT: LazyLock<Option<regex::Regex>> = LazyLock::new(|| regex::Regex::new(EVENT_KEY).ok());

/// Whether `event` is a dotted event key.
pub(crate) fn is_event_key(event: &str) -> bool {
    EVENT.as_ref().is_some_and(|regex| regex.is_match(event))
}

fn label(key: &str) -> String {
    crate::messages::get(&format!("steps.types.{key}.label"), &[])
}

#[allow(clippy::unnecessary_wraps)] // the catalogue entry's description is optional
fn description(key: &str) -> Option<String> {
    Some(crate::messages::get(&format!("steps.types.{key}.description"), &[]))
}

fn config_error(scope: &ValidationScope, path: Option<&str>, keyword: &str, expected: &str) -> ValidationError {
    ValidationError::make(
        ValidationCode::InvalidConfig,
        scope.node_id(),
        None,
        path,
        params([("keyword", Value::from(keyword)), ("expected", Value::from(expected))]),
    )
}

fn object(pairs: Vec<(&str, Value)>) -> Map<String, Value> {
    pairs.into_iter().map(|(key, value)| (key.to_owned(), value)).collect()
}

macro_rules! builtin {
    ($name:ident, $key:literal) => {
        #[doc = concat!("The builtin `", $key, "` step.")]
        #[derive(Debug, Clone, Copy, Default)]
        pub struct $name;

        impl $name {
            const KEY: &'static str = $key;
        }
    };
}

builtin!(TriggerStep, "trigger");
builtin!(ConditionStep, "condition");
builtin!(BranchStep, "branch");
builtin!(SetFieldStep, "set_field");
builtin!(TransitionStep, "transition");
builtin!(DelayStep, "delay");
builtin!(WaitStep, "wait");
builtin!(LoopStep, "loop");
builtin!(StartWorkflowStep, "start_workflow");
builtin!(EndStep, "end");
builtin!(WebhookStep, "webhook");

/// The trigger's cron expression (its `cron`, else its compiled `preset`).
#[must_use]
pub fn cron_of(config: &Map<String, Value>) -> Option<crate::schedule::CronExpression> {
    if let Some(cron) = config.get("cron").and_then(Value::as_str) {
        return crate::schedule::CronExpression::parse(cron).ok();
    }
    let preset = config.get("preset").and_then(crate::graph::php_object)?;
    crate::schedule::compile_preset(&preset)
        .ok()
        .and_then(|cron| crate::schedule::CronExpression::parse(&cron).ok())
}

/// The declared input types of a trigger config (PHP `TriggerInputs::declared`).
#[must_use]
pub fn declared_inputs(trigger: &Value) -> std::collections::BTreeMap<String, FieldType> {
    let mut inputs = std::collections::BTreeMap::new();
    for input in crate::php::list(trigger.get("inputs")) {
        let Some(name) = input.get("name").and_then(Value::as_str) else {
            continue;
        };
        let kind = input
            .get("type")
            .and_then(Value::as_str)
            .and_then(FieldType::from_value)
            .unwrap_or(FieldType::String);
        inputs.insert(name.to_owned(), kind);
    }
    inputs
}

/// Whether an input rule is allowed (`max:`, `min:`, `email`, `url`).
#[must_use]
pub fn rule_allowed(rule: &str) -> bool {
    let digits = |text: &str| !text.is_empty() && text.len() <= 9 && text.bytes().all(|byte| byte.is_ascii_digit());
    rule == "email"
        || rule == "url"
        || rule.strip_prefix("max:").is_some_and(digits)
        || rule.strip_prefix("min:").is_some_and(digits)
}

#[async_trait]
impl StepType for TriggerStep {
    fn key(&self) -> String {
        Self::KEY.to_owned()
    }

    fn label(&self) -> String {
        label(Self::KEY)
    }

    fn description(&self) -> Option<String> {
        description(Self::KEY)
    }

    fn category(&self) -> String {
        "trigger".to_owned()
    }

    fn has_side_effects(&self) -> bool {
        false
    }

    fn transactional(&self) -> bool {
        true
    }

    fn config_schema(&self) -> Value {
        let types: Vec<&str> = FieldType::ALL.iter().map(|kind| kind.as_str()).collect();
        json!({
            "type": "object",
            "required": ["trigger"],
            "additionalProperties": false,
            "properties": {
                "trigger": {"enum": ["manual", "event", "schedule", "webhook"]},
                "inputs": {
                    "type": "array",
                    "maxItems": 50,
                    "items": {
                        "type": "object",
                        "required": ["name", "type"],
                        "additionalProperties": false,
                        "properties": {
                            "name": {"type": "string", "pattern": "^[a-z][a-z0-9_]{0,63}$"},
                            "type": {"enum": types},
                            "label": {"type": "string", "maxLength": 200},
                            "required": {"type": "boolean"},
                            "options": {"type": "array", "items": {"type": ["string", "integer"]}},
                            "rules": {"type": "array", "items": {"type": "string", "maxLength": 100}}
                        }
                    }
                },
                "form": {"type": "string", "minLength": 1, "maxLength": 100},
                "event": {"type": "string", "minLength": 1, "maxLength": 191},
                "condition": {"$ref": "#/$defs/condition"},
                "cron": {"type": "string", "format": "cron"},
                "preset": {
                    "type": "object",
                    "required": ["every"],
                    "additionalProperties": false,
                    "properties": {
                        "every": {"enum": ["day", "weekday", "week", "month", "hour", "minutes"]},
                        "at": {"type": "string", "pattern": "^([01][0-9]|2[0-3]):[0-5][0-9]$"},
                        "day": {"type": "integer", "minimum": 0, "maximum": 31},
                        "interval": {"type": "integer", "minimum": 1, "maximum": 59}
                    }
                },
                "timezone": {"type": "string", "format": "timezone"},
                "for_each": {
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "where": {"$ref": "#/$defs/condition"},
                        "limit": {"type": "integer", "minimum": 1}
                    }
                },
                "idempotency": {
                    "type": "object",
                    "required": ["from"],
                    "additionalProperties": false,
                    "properties": {"from": {"type": "string", "pattern": "^(header:[A-Za-z0-9-]{1,100}|payload:[A-Za-z0-9_.]{1,200})$"}}
                },
                "subject": {
                    "type": "object",
                    "required": ["lookup", "value"],
                    "additionalProperties": false,
                    "properties": {
                        "lookup": {"type": "string", "pattern": "^[a-z][a-z0-9_]{0,63}$"},
                        "value": {"$ref": "#/$defs/value"}
                    }
                },
                "endpoint": {"type": ["string", "integer", "null"], "x-workflows-owner-specific": true}
            }
        })
    }

    async fn validate_config(&self, config: &Map<String, Value>, scope: &ValidationScope) -> Vec<ValidationError> {
        let node = scope.node_id();
        let mut errors = Vec::new();
        let trigger = config.get("trigger").and_then(Value::as_str);
        let required: &[&str] = match trigger {
            Some("event") => &["event"],
            Some("webhook") if !config.contains_key("endpoint") => &["idempotency"],
            _ => &[],
        };
        for key in required {
            if !config.contains_key(*key) {
                errors.push(config_error(scope, Some(&format!("/{key}")), "required", key));
            }
        }
        if trigger == Some("event")
            && let Some(event) = config.get("event").and_then(Value::as_str)
            && !is_event_key(event)
        {
            errors.push(config_error(scope, Some("/event"), "pattern", "a dotted event key"));
        }
        if config.contains_key("endpoint") {
            errors.extend(endpoint_errors(config, scope).await);
        }
        if trigger == Some("schedule") {
            errors.extend(schedule_errors(config, scope));
        }
        if config.contains_key("for_each") {
            if trigger != Some("schedule") || scope.subject_type.is_none() {
                errors.push(config_error(
                    scope,
                    Some("/for_each"),
                    "for_each",
                    "a schedule trigger of a definition with a subject type",
                ));
            } else if let Some(condition) = config.get("for_each").and_then(|each| each.get("where")) {
                errors.extend(conditions::validate(condition, scope, "/for_each/where"));
            }
        }
        if let Some(form) = config.get("form").and_then(Value::as_str) {
            match crate::bridges::forms_exist(form).await {
                None => errors.push(ValidationError::make(
                    ValidationCode::AdapterMissing,
                    node,
                    None,
                    Some("/form"),
                    params([("type", json!("form")), ("package", json!("forms-for-rust-laravel"))]),
                )),
                Some(false) => errors.push(ValidationError::make(
                    ValidationCode::UnknownForm,
                    node,
                    None,
                    Some("/form"),
                    params([("form", json!(form))]),
                )),
                Some(true) => {}
            }
        }
        let mut names = std::collections::BTreeSet::new();
        for (index, input) in crate::php::list(config.get("inputs")).iter().enumerate() {
            let name = input.get("name").and_then(Value::as_str);
            if let Some(name) = name
                && !names.insert(name.to_owned())
            {
                errors.push(config_error(
                    scope,
                    Some(&format!("/inputs/{index}/name")),
                    "uniqueItems",
                    "unique input names",
                ));
            }
            for (rule_index, rule) in crate::php::list(input.get("rules")).iter().enumerate() {
                if !rule.as_str().is_some_and(rule_allowed) {
                    errors.push(config_error(
                        scope,
                        Some(&format!("/inputs/{index}/rules/{rule_index}")),
                        "rules",
                        "max:, min:, email or url",
                    ));
                }
            }
        }
        if let Some(condition) = config.get("condition") {
            errors.extend(conditions::validate(condition, scope, "/condition"));
        }
        errors
    }

    async fn handle(&self, context: &StepContext) -> StepOutcome {
        Ok(StepResult::complete("next", context.trigger().clone()))
    }
}

async fn endpoint_errors(config: &Map<String, Value>, scope: &ValidationScope) -> Vec<ValidationError> {
    let node = scope.node_id();
    if config.get("trigger").and_then(Value::as_str) != Some("webhook") {
        return vec![config_error(scope, Some("/endpoint"), "endpoint", "a webhook trigger")];
    }
    if !crate::bridges::available("webhooks") {
        return vec![ValidationError::make(
            ValidationCode::AdapterMissing,
            node,
            None,
            Some("/endpoint"),
            params([
                ("type", json!("endpoint")),
                ("package", json!("webhooks-for-rust-laravel")),
            ]),
        )];
    }
    let Some(endpoint) = crate::engine::webhooks::endpoint_of(config) else {
        return Vec::new();
    };
    let taken = crate::engine::webhooks::definitions(
        &endpoint,
        scope.owner.as_ref(),
        scope.definition_key.as_deref(),
        Some(1),
    )
    .await
    .unwrap_or_default();
    match taken.first() {
        Some(definition) => vec![ValidationError::make(
            ValidationCode::WebhookEndpointTaken,
            node,
            None,
            Some("/endpoint"),
            params([("endpoint", json!(endpoint)), ("definition", json!(definition.key))]),
        )],
        None => Vec::new(),
    }
}

fn schedule_errors(config: &Map<String, Value>, scope: &ValidationScope) -> Vec<ValidationError> {
    let node = scope.node_id();
    let has_cron = config.contains_key("cron");
    if has_cron == config.contains_key("preset") {
        return vec![ValidationError::make(
            ValidationCode::InvalidCron,
            node,
            None,
            Some("/cron"),
            params([("token", json!("cron|preset"))]),
        )];
    }
    let parsed = match config.get("cron") {
        Some(Value::String(cron)) => crate::schedule::CronExpression::parse(cron).map(|_| ()),
        Some(_) => Ok(()),
        None => {
            let preset = config
                .get("preset")
                .and_then(crate::graph::php_object)
                .unwrap_or_default();
            crate::schedule::compile_preset(&preset)
                .and_then(|cron| crate::schedule::CronExpression::parse(&cron).map(|_| ()))
        }
    };
    match parsed {
        Ok(()) => Vec::new(),
        Err(error) => vec![ValidationError::make(
            ValidationCode::InvalidCron,
            node,
            None,
            Some(if has_cron { "/cron" } else { "/preset" }),
            params([("token", json!(error.token))]),
        )],
    }
}

fn condition_of(config: &Map<String, Value>, key: &str) -> Option<Map<String, Value>> {
    config.get(key).and_then(crate::graph::php_object)
}

#[async_trait]
impl StepType for ConditionStep {
    fn key(&self) -> String {
        Self::KEY.to_owned()
    }

    fn label(&self) -> String {
        label(Self::KEY)
    }

    fn description(&self) -> Option<String> {
        description(Self::KEY)
    }

    fn category(&self) -> String {
        "flow".to_owned()
    }

    fn has_side_effects(&self) -> bool {
        false
    }

    fn transactional(&self) -> bool {
        true
    }

    fn config_schema(&self) -> Value {
        json!({"type": "object", "required": ["when"], "additionalProperties": false, "properties": {"when": {"$ref": "#/$defs/condition"}}})
    }

    fn outcomes(&self, _config: &Map<String, Value>) -> Vec<Outcome> {
        vec![Outcome::of("true", true), Outcome::of("false", true)]
    }

    async fn validate_config(&self, config: &Map<String, Value>, scope: &ValidationScope) -> Vec<ValidationError> {
        conditions::validate(config.get("when").unwrap_or(&Value::Null), scope, "/when")
    }

    async fn handle(&self, context: &StepContext) -> StepOutcome {
        let holds = match condition_of(context.config(), "when") {
            Some(when) => conditions::evaluate(&when, context.scope()).await?,
            None => false,
        };
        Ok(StepResult::complete(if holds { "true" } else { "false" }, Map::new()))
    }

    async fn simulate(&self, context: &StepContext) -> Option<StepOutcome> {
        Some(self.handle(context).await)
    }
}

#[async_trait]
impl StepType for BranchStep {
    fn key(&self) -> String {
        Self::KEY.to_owned()
    }

    fn label(&self) -> String {
        label(Self::KEY)
    }

    fn description(&self) -> Option<String> {
        description(Self::KEY)
    }

    fn category(&self) -> String {
        "flow".to_owned()
    }

    fn has_side_effects(&self) -> bool {
        false
    }

    fn transactional(&self) -> bool {
        true
    }

    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["cases", "default"],
            "additionalProperties": false,
            "properties": {
                "cases": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 50,
                    "items": {
                        "type": "object",
                        "required": ["outcome", "when"],
                        "additionalProperties": false,
                        "properties": {
                            "outcome": {"type": "string", "pattern": "^[a-z][a-z0-9_]{0,31}$"},
                            "when": {"$ref": "#/$defs/condition"}
                        }
                    }
                },
                "default": {"type": "string", "pattern": "^[a-z][a-z0-9_]{0,31}$"}
            }
        })
    }

    fn outcomes(&self, config: &Map<String, Value>) -> Vec<Outcome> {
        let mut outcomes: Vec<Outcome> = Vec::new();
        let mut push = |key: &str| {
            if let Some(existing) = outcomes.iter_mut().find(|outcome| outcome.key == key) {
                *existing = Outcome::of(key, true);
            } else {
                outcomes.push(Outcome::of(key, true));
            }
        };
        for case in crate::php::list(config.get("cases")) {
            if let Some(outcome) = case.get("outcome").and_then(Value::as_str) {
                push(outcome);
            }
        }
        if let Some(default) = config.get("default").and_then(Value::as_str) {
            push(default);
        }
        outcomes
    }

    async fn validate_config(&self, config: &Map<String, Value>, scope: &ValidationScope) -> Vec<ValidationError> {
        let mut errors = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        let default = config.get("default").and_then(Value::as_str);
        for (index, case) in crate::php::list(config.get("cases")).iter().enumerate() {
            if !crate::php::is_array(case) {
                continue;
            }
            let outcome = case.get("outcome").and_then(Value::as_str);
            if let Some(outcome) = outcome {
                if seen.contains(outcome) || Some(outcome) == default {
                    errors.push(config_error(
                        scope,
                        Some(&format!("/cases/{index}/outcome")),
                        "uniqueItems",
                        "unique outcomes",
                    ));
                }
                seen.insert(outcome.to_owned());
            }
            errors.extend(conditions::validate(
                case.get("when").unwrap_or(&Value::Null),
                scope,
                &format!("/cases/{index}/when"),
            ));
        }
        errors
    }

    async fn handle(&self, context: &StepContext) -> StepOutcome {
        let config = context.config();
        for case in crate::php::list(config.get("cases")) {
            let (Some(when), Some(outcome)) = (
                case.get("when").and_then(crate::graph::php_object),
                case.get("outcome").and_then(Value::as_str),
            ) else {
                continue;
            };
            if conditions::evaluate(&when, context.scope()).await? {
                return Ok(StepResult::complete(outcome, Map::new()));
            }
        }
        Ok(StepResult::complete(
            config.get("default").and_then(Value::as_str).unwrap_or("default"),
            Map::new(),
        ))
    }

    async fn simulate(&self, context: &StepContext) -> Option<StepOutcome> {
        Some(self.handle(context).await)
    }
}

#[async_trait]
impl StepType for EndStep {
    fn key(&self) -> String {
        Self::KEY.to_owned()
    }

    fn label(&self) -> String {
        label(Self::KEY)
    }

    fn description(&self) -> Option<String> {
        description(Self::KEY)
    }

    fn category(&self) -> String {
        "flow".to_owned()
    }

    fn has_side_effects(&self) -> bool {
        false
    }

    fn transactional(&self) -> bool {
        true
    }

    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {"status": {"enum": ["completed", "failed"]}, "reason": {"type": "string", "maxLength": 500}}
        })
    }

    fn outcomes(&self, _config: &Map<String, Value>) -> Vec<Outcome> {
        Vec::new()
    }

    async fn handle(&self, _context: &StepContext) -> StepOutcome {
        Ok(StepResult::complete("end", Map::new()))
    }

    async fn simulate(&self, context: &StepContext) -> Option<StepOutcome> {
        Some(self.handle(context).await)
    }
}

impl DelayStep {
    /// When the delay is due.
    ///
    /// # Errors
    ///
    /// `delay_field_empty` when `until_field` holds no date.
    pub async fn due(context: &StepContext) -> Result<time::Timestamp, StepError> {
        let config = context.config();
        let now = context.now();
        let owner = context.owner();
        if let Some(raw) = config.get("for") {
            return match Duration::parse(raw) {
                Some(duration) => Ok(crate::calendars::add_duration(
                    &duration,
                    now,
                    context.timezone(),
                    context.default_calendar(),
                    owner,
                )
                .await?),
                None => Ok(now),
            };
        }
        if let Some(until) = config.get("until").and_then(Value::as_str) {
            return Ok(time::parse_in(until, &time::zone(context.timezone())).map_or(now, time::second));
        }
        let path = crate::php::read_string(config, "until_field", "");
        let zone = time::zone(context.timezone());
        let date = match context.field(&path).await? {
            Resolved::Date(zoned) => Some(zoned.timestamp()),
            Resolved::Json(value) => values::date(&value, &zone).map(|zoned| zoned.timestamp()),
            _ => None,
        };
        let Some(date) = date else {
            return Err(StepError::because(FailureCode::DelayFieldEmpty, &[("field", path)]));
        };
        let date = time::second(date);
        match config.get("offset").and_then(Duration::parse) {
            Some(offset) => Ok(crate::calendars::add_duration(
                &offset,
                date,
                context.timezone(),
                context.default_calendar(),
                owner,
            )
            .await?),
            None => Ok(date),
        }
    }
}

#[async_trait]
impl StepType for DelayStep {
    fn key(&self) -> String {
        Self::KEY.to_owned()
    }

    fn label(&self) -> String {
        label(Self::KEY)
    }

    fn description(&self) -> Option<String> {
        description(Self::KEY)
    }

    fn category(&self) -> String {
        "flow".to_owned()
    }

    fn has_side_effects(&self) -> bool {
        false
    }

    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "for": {"$ref": "#/$defs/duration"},
                "until": {"type": "string", "format": "date-time"},
                "until_field": {"$ref": "#/$defs/field"},
                "offset": {"$ref": "#/$defs/duration"}
            }
        })
    }

    async fn validate_config(&self, config: &Map<String, Value>, scope: &ValidationScope) -> Vec<ValidationError> {
        let modes = ["for", "until", "until_field"]
            .iter()
            .filter(|mode| config.contains_key(**mode))
            .count();
        if modes != 1 {
            return vec![config_error(scope, None, "oneOf", "for | until | until_field")];
        }
        if config.contains_key("offset") && !config.contains_key("until_field") {
            return vec![config_error(scope, Some("/offset"), "offset", "until_field")];
        }
        if config
            .get("for")
            .and_then(Duration::parse)
            .is_some_and(|duration| duration.is_negative())
        {
            return vec![config_error(scope, Some("/for"), "minimum", "0")];
        }
        if let Some(field) = config.get("until_field").and_then(Value::as_str) {
            if let Some(error) = conditions::field(field, scope, "/until_field") {
                return vec![error];
            }
            if !matches!(
                conditions::type_of(field, scope),
                Some(FieldType::Date | FieldType::Datetime)
            ) {
                return vec![ValidationError::make(
                    ValidationCode::InvalidValue,
                    scope.node_id(),
                    None,
                    Some("/until_field"),
                    params([("field", json!(field))]),
                )];
            }
        }
        Vec::new()
    }

    async fn handle(&self, context: &StepContext) -> StepOutcome {
        let due = Self::due(context).await?;
        let output = object(vec![("due_at", json!(time::iso(due)))]);
        if due <= context.now() {
            return Ok(StepResult::complete("next", output));
        }
        Ok(StepResult::wait(WaitSpec::until(due), output))
    }

    async fn simulate(&self, context: &StepContext) -> Option<StepOutcome> {
        Some(
            Self::due(context)
                .await
                .map(|due| StepResult::complete("next", object(vec![("due_at", json!(time::iso(due)))]))),
        )
    }
}

fn duration_seconds(duration: &Duration) -> i64 {
    if let Some(iso) = &duration.iso {
        return time::IsoDuration::parse(iso).map_or(0, |iso| iso.total_seconds());
    }
    match duration.unit {
        DurationUnit::Minutes => duration.amount * 60,
        DurationUnit::Hours => duration.amount * 3600,
        _ => duration.amount * 86_400,
    }
}

#[async_trait]
impl StepType for WaitStep {
    fn key(&self) -> String {
        Self::KEY.to_owned()
    }

    fn label(&self) -> String {
        label(Self::KEY)
    }

    fn description(&self) -> Option<String> {
        description(Self::KEY)
    }

    fn category(&self) -> String {
        "flow".to_owned()
    }

    fn has_side_effects(&self) -> bool {
        false
    }

    fn supports_escalations(&self) -> bool {
        true
    }

    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "event": {"type": "string", "minLength": 1, "maxLength": 191},
                "match": {"enum": ["subject", "any"]},
                "where": {"$ref": "#/$defs/condition"},
                "condition": {"$ref": "#/$defs/condition"},
                "poll": {"$ref": "#/$defs/duration"},
                "timeout": {"$ref": "#/$defs/duration"}
            }
        })
    }

    fn outcomes(&self, config: &Map<String, Value>) -> Vec<Outcome> {
        let mut outcomes = vec![if config.contains_key("condition") {
            Outcome::of("met", true)
        } else {
            Outcome::of("received", true)
        }];
        if config.contains_key("timeout") {
            outcomes.push(Outcome::of("timed_out", true));
        }
        outcomes
    }

    async fn validate_config(&self, config: &Map<String, Value>, scope: &ValidationScope) -> Vec<ValidationError> {
        if config.contains_key("event") == config.contains_key("condition") {
            return vec![config_error(scope, None, "oneOf", "event | condition")];
        }
        if let Some(event) = config.get("event").and_then(Value::as_str)
            && !is_event_key(event)
        {
            return vec![config_error(scope, Some("/event"), "pattern", "a dotted event key")];
        }
        if let Some(poll) = config.get("poll") {
            let poll = Duration::parse(poll);
            if poll
                .as_ref()
                .is_none_or(|poll| poll.is_business() || duration_seconds(poll) < 60)
            {
                return vec![config_error(scope, Some("/poll"), "minimum", "PT1M")];
            }
        }
        if let Some(condition) = config.get("where") {
            if !config.contains_key("event") {
                return vec![config_error(scope, Some("/where"), "dependentRequired", "event")];
            }
            return conditions::validate(condition, scope, "/where");
        }
        config
            .get("condition")
            .map_or_default(|condition| conditions::validate(condition, scope, "/condition"))
    }

    async fn handle(&self, context: &StepContext) -> StepOutcome {
        let config = context.config();
        let spec = if let Some(condition) = condition_of(config, "condition") {
            if conditions::evaluate(&condition, context.scope()).await? {
                return Ok(StepResult::complete("met", Map::new()));
            }
            let poll = config.get("poll").and_then(Duration::parse).unwrap_or(Duration {
                iso: None,
                amount: 15,
                unit: DurationUnit::Minutes,
                calendar: None,
            });
            WaitSpec::condition(condition, Some(poll))
        } else {
            let mut matching = Map::new();
            matching.insert(
                "subject".to_owned(),
                Value::Bool(config.get("match").and_then(Value::as_str) != Some("any")),
            );
            if let Some(condition) = condition_of(config, "where") {
                matching.insert("where".to_owned(), Value::Object(condition));
            }
            WaitSpec::event(crate::php::read_string(config, "event", ""), matching)
        };
        let spec = match config.get("timeout").and_then(Duration::parse) {
            Some(timeout) => spec.timeout(timeout, "timed_out"),
            None => spec,
        };
        Ok(StepResult::wait(spec, Map::new()))
    }

    async fn resume(&self, context: &StepContext, signal: &Signal) -> StepOutcome {
        match signal.kind {
            SignalKind::Event => Ok(StepResult::complete(
                "received",
                object(vec![(
                    "payload",
                    crate::failure::php_value(Value::Object(signal.payload.clone())),
                )]),
            )),
            SignalKind::Condition => Ok(StepResult::complete("met", Map::new())),
            SignalKind::Timeout => Ok(StepResult::complete(
                signal.outcome.as_deref().unwrap_or("timed_out"),
                Map::new(),
            )),
            SignalKind::Timer => Ok(StepResult::next()),
            _ => Err(StepError::because(
                FailureCode::ResumeUnsupported,
                &[("type", self.key())],
            )),
        }
        .inspect(|_result| {
            let _ = context;
        })
    }

    async fn simulate(&self, context: &StepContext) -> Option<StepOutcome> {
        let config = context.config();
        if let Some(condition) = condition_of(config, "condition") {
            return Some(match conditions::evaluate(&condition, context.scope()).await {
                Ok(_) => Ok(StepResult::complete("met", Map::new())),
                Err(error) => Err(error.into()),
            });
        }
        Some(Ok(StepResult::complete(
            if config.contains_key("condition") {
                "met"
            } else {
                "received"
            },
            Map::new(),
        )))
    }
}

#[async_trait]
impl StepType for LoopStep {
    fn key(&self) -> String {
        Self::KEY.to_owned()
    }

    fn label(&self) -> String {
        label(Self::KEY)
    }

    fn description(&self) -> Option<String> {
        description(Self::KEY)
    }

    fn category(&self) -> String {
        "flow".to_owned()
    }

    fn has_side_effects(&self) -> bool {
        false
    }

    fn transactional(&self) -> bool {
        true
    }

    fn config_schema(&self) -> Value {
        json!({"type": "object", "required": ["max"], "additionalProperties": false, "properties": {"max": {"type": "integer", "minimum": 1}}})
    }

    fn outcomes(&self, _config: &Map<String, Value>) -> Vec<Outcome> {
        vec![Outcome::of("continue", true), Outcome::of("exhausted", true)]
    }

    async fn validate_config(&self, config: &Map<String, Value>, scope: &ValidationScope) -> Vec<ValidationError> {
        let limit = WorkflowsConfig::current().max_loop_iterations.get();
        match config.get("max").and_then(Value::as_i64) {
            Some(max) if max > limit => vec![config_error(scope, Some("/max"), "maximum", &limit.to_string())],
            _ => Vec::new(),
        }
    }

    async fn handle(&self, context: &StepContext) -> StepOutcome {
        let max = context.config().get("max").and_then(Value::as_i64).unwrap_or(1);
        let outcome = if context.visit() <= max {
            "continue"
        } else {
            "exhausted"
        };
        Ok(StepResult::complete(
            outcome,
            object(vec![("iteration", json!(context.visit()))]),
        ))
    }

    async fn simulate(&self, context: &StepContext) -> Option<StepOutcome> {
        Some(self.handle(context).await)
    }
}

/// PHP `SetFieldStep::normalize`: the value to write, `Err(())` when it doesn't fit the field.
fn normalize_for_write(value: Resolved, field: &FieldDefinition) -> Result<Resolved, ()> {
    let json = match value {
        Resolved::Null | Resolved::Json(Value::Null) => return Ok(Resolved::Null),
        // A date keeps the calendar day of its own zone (the version timezone): converting it to
        // UTC first would move it to the previous day east of UTC.
        Resolved::Date(zoned) if field.kind == FieldType::Date => return Ok(Resolved::Date(zoned)),
        Resolved::Date(zoned) if field.kind == FieldType::Datetime => {
            return Ok(Resolved::Date(
                zoned.timestamp().to_zoned_datetime(laravel::time::tz::TimeZone::UTC),
            ));
        }
        Resolved::Date(zoned) => Value::String(time::iso_in(zoned.timestamp(), zoned.time_zone())),
        Resolved::Model(_) => return Err(()),
        Resolved::Json(value) => value,
    };
    let normalized = match field.kind {
        FieldType::Decimal => crate::support::decimal(&json).map(Value::String),
        FieldType::Integer => match &json {
            Value::Number(number) if number.is_i64() => Some(json.clone()),
            Value::String(text)
                if !text.is_empty()
                    && text.trim_start_matches('-').bytes().all(|byte| byte.is_ascii_digit())
                    && text.trim_start_matches('-').len() == text.len() - usize::from(text.starts_with('-'))
                    && !text.trim_start_matches('-').is_empty() =>
            {
                text.parse::<i64>().ok().map(Value::from)
            }
            _ => None,
        },
        FieldType::Boolean => json.is_boolean().then_some(json.clone()),
        FieldType::Date | FieldType::Datetime => {
            return values::date(&json, &laravel::time::tz::TimeZone::UTC)
                .map(Resolved::Date)
                .ok_or(());
        }
        FieldType::Enum => ((json.is_string() || json.is_i64())
            && (field.options.is_empty() || field.options.contains(&json)))
        .then_some(json.clone()),
        FieldType::Party | FieldType::List => None,
        _ => crate::php::is_scalar(&json).then(|| Value::String(crate::php::string(&json).unwrap_or_default())),
    };
    normalized.map(Resolved::Json).ok_or(())
}

#[async_trait]
impl StepType for SetFieldStep {
    fn key(&self) -> String {
        Self::KEY.to_owned()
    }

    fn label(&self) -> String {
        label(Self::KEY)
    }

    fn description(&self) -> Option<String> {
        description(Self::KEY)
    }

    fn category(&self) -> String {
        "flow".to_owned()
    }

    fn has_side_effects(&self) -> bool {
        true
    }

    fn transactional(&self) -> bool {
        true
    }

    async fn ability_for(&self, context: &StepContext) -> Option<String> {
        Some(
            context
                .scope()
                .subject_type
                .as_ref()
                .map_or_else(|| "update".to_owned(), |kind| kind.ability.clone()),
        )
    }

    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["field", "value"],
            "additionalProperties": false,
            "properties": {"field": {"$ref": "#/$defs/field"}, "value": {"$ref": "#/$defs/value"}}
        })
    }

    async fn validate_config(&self, config: &Map<String, Value>, scope: &ValidationScope) -> Vec<ValidationError> {
        let node = scope.node_id();
        let field = config.get("field").and_then(Value::as_str).unwrap_or_default();
        let not_writable = || {
            vec![ValidationError::make(
                ValidationCode::FieldNotWritable,
                node,
                None,
                Some("/field"),
                params([("field", json!(field))]),
            )]
        };
        let Some(name) = field.strip_prefix("subject.") else {
            return not_writable();
        };
        let Some(definition) = scope.subject_type.as_ref().and_then(|kind| kind.get(name)) else {
            return vec![ValidationError::make(
                ValidationCode::UnknownField,
                node,
                None,
                Some("/field"),
                params([("field", json!(field))]),
            )];
        };
        let lifecycle = match (&scope.subject_type, crate::contracts::transitions().await) {
            (Some(kind), Some(adapter)) => adapter
                .state_attributes(&kind.morph)
                .await
                .iter()
                .any(|column| column == definition.attribute()),
            _ => false,
        };
        if !definition.writable || definition.is_relation_path() || lifecycle {
            return not_writable();
        }
        let value = config.get("value").cloned().unwrap_or(Value::Null);
        if values::is_ref(&value) {
            return conditions::field(value["ref"].as_str().unwrap_or_default(), scope, "/value/ref")
                .into_iter()
                .collect();
        }
        if values::is_relative(&value) {
            return Vec::new();
        }
        match normalize_for_write(Resolved::Json(value), definition) {
            Ok(_) => Vec::new(),
            Err(()) => vec![ValidationError::make(
                ValidationCode::InvalidValue,
                node,
                None,
                Some("/value"),
                params([("field", json!(field))]),
            )],
        }
    }

    async fn handle(&self, context: &StepContext) -> StepOutcome {
        let field = crate::php::read_string(context.config(), "field", "");
        let definition = context
            .scope()
            .subject_type
            .as_ref()
            .and_then(|kind| kind.get(field.strip_prefix("subject.").unwrap_or_default()).cloned());
        let (Some(subject), Some(definition)) = (context.subject(), definition) else {
            return Err(StepError::because(FailureCode::SubjectMissing, &[]));
        };
        let raw = context
            .resolve(context.config().get("value").unwrap_or(&Value::Null))
            .await?;
        let Ok(value) = normalize_for_write(raw, &definition) else {
            return Err(StepError::because(FailureCode::InvalidValue, &[("field", field)]));
        };
        // PHP saves the model, so lifecycle's guard refuses a state column written behind
        // publish validation's back; the default write runs no model hooks, so check here.
        if let Some(adapter) = crate::contracts::transitions().await
            && adapter
                .state_attributes(&subject.reference().kind)
                .await
                .iter()
                .any(|column| column == definition.attribute())
        {
            return Err(StepError::failed(
                FailureCode::FieldWriteRefused.as_str(),
                crate::messages::get("failures.field_write_refused", &[]),
            ));
        }
        subject.write(&definition, &value).await?;
        crate::listeners::subject_written(subject.clone(), definition.attribute()).await?;
        let written = match &value {
            Resolved::Json(value) if crate::php::is_scalar(value) => value.clone(),
            _ => Value::Null,
        };
        Ok(StepResult::complete(
            "next",
            object(vec![("field", json!(field)), ("value", written)]),
        ))
    }

    async fn simulate(&self, context: &StepContext) -> Option<StepOutcome> {
        let field = crate::php::read_string(context.config(), "field", "");
        Some(Ok(StepResult::complete(
            "next",
            object(vec![("field", json!(field.clone()))]),
        )
        .would_do(format!("set {field}"), object(vec![("field", json!(field))]))))
    }
}

#[async_trait]
impl StepType for TransitionStep {
    fn key(&self) -> String {
        Self::KEY.to_owned()
    }

    fn label(&self) -> String {
        label(Self::KEY)
    }

    fn description(&self) -> Option<String> {
        description(Self::KEY)
    }

    fn category(&self) -> String {
        "flow".to_owned()
    }

    fn has_side_effects(&self) -> bool {
        true
    }

    async fn available(&self) -> bool {
        crate::contracts::transitions().await.is_some()
    }

    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["transition"],
            "additionalProperties": false,
            "properties": {
                "transition": {"type": "string", "minLength": 1, "maxLength": 100},
                "lifecycle": {"type": "string", "minLength": 1, "maxLength": 100},
                "reason": {"type": "string", "maxLength": 500}
            }
        })
    }

    fn outcomes(&self, _config: &Map<String, Value>) -> Vec<Outcome> {
        vec![Outcome::of("transitioned", true), Outcome::of("denied", false)]
    }

    async fn validate_config(&self, config: &Map<String, Value>, scope: &ValidationScope) -> Vec<ValidationError> {
        let (Some(kind), Some(adapter), Some(transition)) = (
            &scope.subject_type,
            crate::contracts::transitions().await,
            config.get("transition").and_then(Value::as_str),
        ) else {
            return Vec::new();
        };
        let lifecycle = config.get("lifecycle").and_then(Value::as_str);
        if adapter.has_transition(&kind.morph, lifecycle, transition).await == Some(false) {
            return vec![ValidationError::make(
                ValidationCode::UnknownTransition,
                scope.node_id(),
                None,
                Some("/transition"),
                params([("transition", json!(transition))]),
            )];
        }
        Vec::new()
    }

    async fn handle(&self, context: &StepContext) -> StepOutcome {
        let Some(subject) = context.subject() else {
            return Err(StepError::because(FailureCode::SubjectMissing, &[]));
        };
        let Some(adapter) = crate::contracts::transitions().await else {
            return Err(StepError::because(
                FailureCode::AdapterMissing,
                &[("package", "lifecycle-for-rust-laravel".to_owned())],
            ));
        };
        let config = context.config();
        let reason = match config.get("reason").and_then(Value::as_str) {
            Some(reason) if !reason.is_empty() => reason.to_owned(),
            _ => format!(
                "workflow {} v{} #{}",
                context.definition_key(),
                context.version().number,
                context.instance().ulid
            ),
        };
        let transition = crate::php::read_string(config, "transition", "");
        let outcome = adapter
            .attempt(
                subject,
                config.get("lifecycle").and_then(Value::as_str),
                &transition,
                context.actor(),
                context.idempotency_key(),
                &reason,
            )
            .await?;
        if outcome.applied {
            return Ok(StepResult::complete(
                "transitioned",
                object(vec![("transition", json!(transition))]),
            ));
        }
        let code = outcome.denied_code.clone().unwrap_or_default();
        if context.graph().edge_for(&context.node().id, "denied").is_some() {
            return Ok(StepResult::complete(
                "denied",
                object(vec![("code", json!(code)), ("message", json!(outcome.denied_message))]),
            ));
        }
        let stored = format!("{}:{code}", FailureCode::TransitionDenied.as_str());
        let message = outcome.denied_message.unwrap_or_default();
        if outcome.retryable {
            return Err(StepError::retryable(stored, message, outcome.retry_after));
        }
        Err(StepError::failed(stored, message))
    }
}

#[async_trait]
impl StepType for StartWorkflowStep {
    fn key(&self) -> String {
        Self::KEY.to_owned()
    }

    fn label(&self) -> String {
        label(Self::KEY)
    }

    fn description(&self) -> Option<String> {
        description(Self::KEY)
    }

    fn category(&self) -> String {
        "flow".to_owned()
    }

    fn has_side_effects(&self) -> bool {
        true
    }

    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["definition"],
            "additionalProperties": false,
            "properties": {
                "definition": {"type": "string", "minLength": 1, "maxLength": 100},
                "subject": {
                    "anyOf": [
                        {"const": "same"},
                        {"type": "null"},
                        {"type": "object", "required": ["field"], "additionalProperties": false, "properties": {"field": {"$ref": "#/$defs/field"}}}
                    ]
                },
                "input": {"type": "object"},
                "wait": {"type": "boolean"}
            }
        })
    }

    fn outcomes(&self, config: &Map<String, Value>) -> Vec<Outcome> {
        if config.get("wait") != Some(&Value::Bool(true)) {
            return vec![Outcome::of("started", true)];
        }
        vec![
            Outcome::of("completed", true),
            Outcome::of("failed", true),
            Outcome::of("cancelled", false),
        ]
    }

    async fn validate_config(&self, config: &Map<String, Value>, scope: &ValidationScope) -> Vec<ValidationError> {
        let node = scope.node_id();
        let Some(key) = config.get("definition").and_then(Value::as_str) else {
            return Vec::new();
        };
        let found = crate::engine::definitions::query(scope.owner.as_ref(), false)
            .filter(crate::models::WorkflowDefinition::key.eq(key.to_owned()))
            .first()
            .await
            .ok()
            .flatten();
        let Some(definition) = found else {
            return vec![ValidationError::make(
                ValidationCode::UnknownDefinition,
                node,
                None,
                Some("/definition"),
                params([("definition", json!(key))]),
            )];
        };
        let mut errors = Vec::new();
        if Some(key) == scope.definition_key.as_deref() && config.get("wait") != Some(&Value::Bool(false)) {
            errors.push(ValidationError::with_severity(
                ValidationCode::SelfStart,
                node,
                None,
                Some("/definition"),
                params([("definition", json!(key))]),
                Severity::Warning,
            ));
        }
        if let Ok(Some(version)) = crate::engine::definitions::current_version(&definition).await {
            if version.trigger_type != TriggerType::Manual {
                errors.push(ValidationError::make(
                    ValidationCode::ChildTriggerNotManual,
                    node,
                    None,
                    Some("/definition"),
                    params([("definition", json!(key))]),
                ));
            }
            let mapped = crate::php::map(config.get("input"));
            for input in crate::php::list(version.trigger.get("inputs")) {
                let required = input.get("required") == Some(&Value::Bool(true));
                if let Some(name) = input.get("name").and_then(Value::as_str)
                    && required
                    && !mapped.contains_key(name)
                {
                    errors.push(ValidationError::make(
                        ValidationCode::MissingChildInput,
                        node,
                        None,
                        Some("/input"),
                        params([("input", json!(name))]),
                    ));
                }
            }
        }
        errors
    }

    async fn handle(&self, context: &StepContext) -> StepOutcome {
        let config = context.config();
        let limit = WorkflowsConfig::current().max_depth.get();
        if context.instance().depth + 1 > limit {
            return Err(StepError::because(
                FailureCode::NestingDepthExceeded,
                &[("limit", limit.to_string())],
            ));
        }
        let child = start_child(context, config).await?;
        let output = object(vec![("instance", json!(child.ulid))]);
        if config.get("wait") != Some(&Value::Bool(true)) {
            return Ok(StepResult::complete("started", output));
        }
        if child.status.is_terminal() {
            return Ok(StepResult::complete(child.status.as_str(), output));
        }
        let key = format!("@instance.{}.ended", child.ulid.to_lowercase());
        Ok(StepResult::wait(WaitSpec::event(key, Map::new()).probe(), output))
    }

    async fn resume(&self, context: &StepContext, _signal: &Signal) -> StepOutcome {
        let ulid = context
            .step_run()
            .output_map()
            .get("instance")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let child = match ulid {
            // A trashed child is gone (PHP's soft-delete scope): the parent fails over it.
            Some(ulid) => {
                WorkflowInstance::query()
                    .filter(WorkflowInstance::ulid.eq(ulid))
                    .filter(WorkflowInstance::deleted_at.is_null())
                    .first()
                    .await?
            }
            None => None,
        };
        let Some(child) = child else {
            return Ok(StepResult::complete("failed", Map::new()));
        };
        if !child.status.is_terminal() {
            let key = format!("@instance.{}.ended", child.ulid.to_lowercase());
            return Ok(StepResult::wait(WaitSpec::event(key, Map::new()), Map::new()));
        }
        let outcome = match child.status {
            InstanceStatus::Completed => "completed",
            InstanceStatus::Cancelled => "cancelled",
            _ => "failed",
        };
        Ok(StepResult::complete(
            outcome,
            object(vec![("instance", json!(child.ulid))]),
        ))
    }

    async fn cancel(&self, context: &StepContext) -> laravel::Result<()> {
        let Some(ulid) = context
            .step_run()
            .output_map()
            .get("instance")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            return Ok(());
        };
        let child = WorkflowInstance::query()
            .filter(WorkflowInstance::ulid.eq(ulid))
            .filter(WorkflowInstance::parent_instance_id.eq(context.instance().id))
            .first()
            .await?;
        if let Some(child) = child
            && child.status.is_active()
        {
            match crate::engine::instances::cancel(&child, Some("parent_cancelled".to_owned())).await {
                Ok(_) | Err(crate::WorkflowsError::InstanceNotCancellable { .. }) => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    async fn simulate(&self, context: &StepContext) -> Option<StepOutcome> {
        let definition = crate::php::read_string(context.config(), "definition", "");
        let wait = context.config().get("wait") == Some(&Value::Bool(true));
        Some(Ok(StepResult::complete(
            if wait { "completed" } else { "started" },
            Map::new(),
        )
        .would_do(
            format!("start workflow {definition}"),
            object(vec![("definition", json!(definition))]),
        )))
    }
}

async fn start_child(context: &StepContext, config: &Map<String, Value>) -> Result<WorkflowInstance, StepError> {
    let definition = WorkflowInstance::query()
        .filter(WorkflowInstance::id.eq(context.instance().id))
        .first()
        .await?
        .map(|instance| instance.definition_id);
    let parent_owner = match definition {
        Some(id) => crate::models::WorkflowDefinition::query()
            .filter(crate::models::WorkflowDefinition::id.eq(id))
            .first()
            .await?
            .and_then(|definition| definition.owner()),
        None => None,
    };
    let key = crate::php::read_string(config, "definition", "");
    let child_definition = crate::engine::definitions::query(parent_owner.as_ref(), false)
        .filter(crate::models::WorkflowDefinition::key.eq(key.clone()))
        .first()
        .await?;
    let subject = if child_definition
        .as_ref()
        .is_some_and(|child| child.subject_key.is_none())
    {
        None
    } else {
        match config.get("subject").unwrap_or(&Value::String("same".to_owned())) {
            Value::String(same) if same == "same" => context.subject().cloned(),
            Value::Object(map) => match map.get("field").and_then(Value::as_str) {
                Some(path) => match context.field(path).await? {
                    Resolved::Model(reference) => crate::subjects::subjects().await.load(&reference).await?,
                    _ => None,
                },
                None => None,
            },
            _ => None,
        }
    };
    if let (Some(subject), Some(owner)) = (&subject, context.owner())
        && !crate::subjects::subjects()
            .await
            .matches(Some(owner), Some(subject))
            .await?
    {
        return Err(StepError::because(FailureCode::OwnerMismatch, &[]));
    }
    let mut input = Map::new();
    for (name, value) in crate::php::map(config.get("input")) {
        input.insert(name, values::resolve(&value, context.scope()).await?.plain().await);
    }
    let mut data = StartData::new(key)
        .subject_model(subject)
        .owner(parent_owner)
        .input(input)
        .by(context.actor().user.clone())
        .idempotency_key(format!("child:{}", context.idempotency_key()));
    data.parent = Some(context.step_run().clone());
    data.internal_key = true;
    let result = match crate::engine::instances::start(data).await {
        Ok(result) => result,
        Err(crate::WorkflowsError::OwnerPaused { .. }) => {
            return Err(StepError::retryable(
                FailureCode::OwnerPaused.as_str(),
                FailureCode::OwnerPaused.message(&[]),
                None,
            ));
        }
        Err(crate::WorkflowsError::Framework(error)) => return Err(StepError::Other(error)),
        Err(error) => return Err(StepError::failed(error.code(), error.to_string())),
    };
    assert_not_refused(&result)?;
    result
        .instance
        .ok_or_else(|| StepError::because(FailureCode::ChildNotStarted, &[]))
}

/// A refused child start retries (PHP `StartWorkflowStep::assertNotRefused`).
pub(crate) fn assert_not_refused(result: &crate::data::StartResult) -> Result<(), StepError> {
    if result.was_refused() {
        let limit = WorkflowsConfig::current().starts_per_minute().unwrap_or_default();
        return Err(StepError::retryable(
            FailureCode::ChildNotStarted.as_str(),
            crate::messages::get("failures.start_rate_exceeded", &[("limit", limit.to_string())]),
            None,
        ));
    }
    Ok(())
}

#[async_trait]
impl StepType for WebhookStep {
    fn key(&self) -> String {
        Self::KEY.to_owned()
    }

    fn label(&self) -> String {
        label(Self::KEY)
    }

    fn description(&self) -> Option<String> {
        description(Self::KEY)
    }

    fn category(&self) -> String {
        "flow".to_owned()
    }

    fn has_side_effects(&self) -> bool {
        true
    }

    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["endpoint", "event"],
            "additionalProperties": false,
            "properties": {
                "endpoint": {"type": ["string", "integer", "null"], "x-workflows-owner-specific": true},
                "event": {"type": "string", "maxLength": 100},
                "payload": {"type": "object"}
            }
        })
    }

    fn outcomes(&self, _config: &Map<String, Value>) -> Vec<Outcome> {
        vec![Outcome::of("queued", true)]
    }

    async fn validate_config(&self, config: &Map<String, Value>, scope: &ValidationScope) -> Vec<ValidationError> {
        if let Some(event) = config.get("event").and_then(Value::as_str)
            && !is_event_key(event)
        {
            return vec![config_error(scope, Some("/event"), "pattern", "a dotted event key")];
        }
        crate::bridges::validate_webhook_event(config.get("event"), scope.node_id()).await
    }

    async fn handle(&self, context: &StepContext) -> StepOutcome {
        let config = context.config();
        let mut payload = Map::new();
        for (name, value) in crate::php::map(config.get("payload")) {
            payload.insert(name, values::resolve(&value, context.scope()).await?.plain().await);
        }
        let endpoint = crate::php::read_string(config, "endpoint", "");
        let event = crate::php::read_string(config, "event", "");
        let owner = context.owner().cloned();
        let key = context.idempotency_key().to_owned();
        let delivery = context
            .once("delivery", || async move {
                match crate::contracts::webhooks().await {
                    Some(deliverer) => Ok(deliverer
                        .deliver(owner.as_ref(), &endpoint, &event, payload, &key)
                        .await?),
                    None => Ok(Value::String(String::new())),
                }
            })
            .await?;
        let delivery = if delivery.is_i64() || delivery.is_string() {
            delivery
        } else {
            Value::Null
        };
        Ok(StepResult::complete("queued", object(vec![("delivery", delivery)])))
    }
}

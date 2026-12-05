//! A fluent builder for graph documents (the PHP `GraphBuilder` and its helpers): the JSON it
//! writes is the graph a visual builder stores. Hosts add their own helpers with extension
//! traits on [`GraphBuilder`] (PHP: `Macroable`).

use std::fmt;

use laravel::time::Timestamp;
use serde_json::{Map, Value, json};

use super::SCHEMA;
use crate::enums::{ConditionOperator, DurationUnit, FieldType};

/// A graph duration value: an amount of a unit (business units on an optional calendar) or an
/// ISO 8601 interval.
#[derive(Debug, Clone, PartialEq)]
pub struct After(Value);

impl After {
    fn of(amount: i64, unit: DurationUnit, calendar: Option<&str>) -> Self {
        let mut value = json!({"amount": amount, "unit": unit.as_str()});
        if let (Some(calendar), Some(object)) = (calendar, value.as_object_mut()) {
            object.insert("calendar".to_owned(), Value::String(calendar.to_owned()));
        }
        Self(value)
    }

    /// `n` minutes.
    #[must_use]
    pub fn minutes(amount: i64) -> Self {
        Self::of(amount, DurationUnit::Minutes, None)
    }

    /// `n` hours.
    #[must_use]
    pub fn hours(amount: i64) -> Self {
        Self::of(amount, DurationUnit::Hours, None)
    }

    /// `n` days.
    #[must_use]
    pub fn days(amount: i64) -> Self {
        Self::of(amount, DurationUnit::Days, None)
    }

    /// `n` weeks.
    #[must_use]
    pub fn weeks(amount: i64) -> Self {
        Self::of(amount, DurationUnit::Weeks, None)
    }

    /// `n` months.
    #[must_use]
    pub fn months(amount: i64) -> Self {
        Self::of(amount, DurationUnit::Months, None)
    }

    /// `n` business minutes.
    #[must_use]
    pub fn business_minutes(amount: i64, calendar: Option<&str>) -> Self {
        Self::of(amount, DurationUnit::BusinessMinutes, calendar)
    }

    /// `n` business hours.
    #[must_use]
    pub fn business_hours(amount: i64, calendar: Option<&str>) -> Self {
        Self::of(amount, DurationUnit::BusinessHours, calendar)
    }

    /// `n` business days.
    #[must_use]
    pub fn business_days(amount: i64, calendar: Option<&str>) -> Self {
        Self::of(amount, DurationUnit::BusinessDays, calendar)
    }

    /// An ISO 8601 interval (`P2D`).
    #[must_use]
    pub fn iso(duration: &str) -> Self {
        Self(Value::String(duration.to_owned()))
    }

    /// The JSON value.
    #[must_use]
    pub fn to_value(&self) -> Value {
        self.0.clone()
    }
}

/// A party: who approves, is notified or is assigned.
#[derive(Debug, Clone, PartialEq)]
pub struct Party(Value);

impl Party {
    /// A user by key.
    #[must_use]
    pub fn user(id: impl Into<Value>) -> Self {
        let id = match id.into() {
            id @ (Value::Number(_) | Value::String(_)) => id,
            _ => Value::String(String::new()),
        };
        Self(json!({"kind": "user", "id": id}))
    }

    /// The user (or users) a subject field holds.
    #[must_use]
    pub fn field(path: &str) -> Self {
        Self(json!({"kind": "field", "field": path}))
    }

    /// Everyone with a role in the owner.
    #[must_use]
    pub fn role(role: &str) -> Self {
        Self(json!({"kind": "role", "role": role}))
    }

    /// Whoever started the instance.
    #[must_use]
    pub fn triggered_by() -> Self {
        Self(json!({"kind": "triggered_by"}))
    }

    /// The JSON value.
    #[must_use]
    pub fn to_value(&self) -> Value {
        self.0.clone()
    }

    /// A list of parties as JSON.
    #[must_use]
    pub fn list(parties: &[Self]) -> Value {
        Value::Array(parties.iter().map(Self::to_value).collect())
    }
}

/// A reference a config value reads at run time (`{"ref": "subject.total"}`).
#[derive(Debug, Clone, PartialEq)]
pub struct Ref(Value);

impl Ref {
    /// Any value path.
    #[must_use]
    pub fn path(path: &str) -> Self {
        Self(json!({"ref": path}))
    }

    /// A subject field.
    #[must_use]
    pub fn subject(field: &str) -> Self {
        Self::path(&format!("subject.{field}"))
    }

    /// An owner field.
    #[must_use]
    pub fn owner(field: &str) -> Self {
        Self::path(&format!("owner.{field}"))
    }

    /// A trigger input.
    #[must_use]
    pub fn input(name: &str) -> Self {
        Self::path(&format!("input.{name}"))
    }

    /// A trigger payload key.
    #[must_use]
    pub fn trigger(key: &str) -> Self {
        Self::path(&format!("trigger.{key}"))
    }

    /// A step's output key.
    #[must_use]
    pub fn step(node: &str, key: &str) -> Self {
        Self::path(&format!("steps.{node}.output.{key}"))
    }

    /// The current instant.
    #[must_use]
    pub fn now() -> Self {
        Self::path("now")
    }

    /// Now plus a duration.
    #[must_use]
    pub fn relative(duration: &After) -> Self {
        Self(json!({"relative": duration.to_value()}))
    }
}

/// A condition tree.
#[derive(Debug, Clone, PartialEq)]
pub struct When(Value);

impl When {
    /// Starts a clause on a value path.
    #[must_use]
    pub fn field(path: &str) -> PendingClause {
        PendingClause { field: path.to_owned() }
    }

    /// Every condition holds.
    #[must_use]
    pub fn all(conditions: impl IntoIterator<Item = Self>) -> Self {
        Self(json!({"all": conditions.into_iter().map(|when| when.0).collect::<Vec<_>>()}))
    }

    /// Any condition holds.
    #[must_use]
    pub fn any(conditions: impl IntoIterator<Item = Self>) -> Self {
        Self(json!({"any": conditions.into_iter().map(|when| when.0).collect::<Vec<_>>()}))
    }

    /// The condition doesn't hold.
    #[must_use]
    #[allow(clippy::should_implement_trait)] // the PHP `When::not`; `!when` would read oddly
    pub fn not(condition: Self) -> Self {
        Self(Value::Object(Map::from_iter([("not".to_owned(), condition.0)])))
    }

    /// One clause.
    #[must_use]
    pub fn clause(field: &str, operator: ConditionOperator, value: Option<Value>, insensitive: bool) -> Self {
        let mut clause = Map::new();
        clause.insert("field".to_owned(), Value::String(field.to_owned()));
        clause.insert("op".to_owned(), Value::String(operator.as_str().to_owned()));
        if let Some(value) = value {
            clause.insert("value".to_owned(), value);
        }
        if insensitive {
            clause.insert("case".to_owned(), Value::String("insensitive".to_owned()));
        }
        Self(Value::Object(clause))
    }

    /// The JSON value.
    #[must_use]
    pub fn to_value(&self) -> Value {
        self.0.clone()
    }
}

/// A clause waiting for its operator.
#[derive(Debug, Clone)]
pub struct PendingClause {
    field: String,
}

impl PendingClause {
    fn with(&self, operator: ConditionOperator, value: impl Into<Value>) -> When {
        When::clause(&self.field, operator, Some(value.into()), false)
    }

    /// Equal to.
    #[must_use]
    pub fn equals(&self, value: impl Into<Value>) -> When {
        self.with(ConditionOperator::Equals, value)
    }

    /// One of.
    #[must_use]
    pub fn is_in(&self, values: impl Into<Value>) -> When {
        self.with(ConditionOperator::In, values)
    }

    /// Greater than.
    #[must_use]
    pub fn gt(&self, value: impl Into<Value>) -> When {
        self.with(ConditionOperator::Gt, value)
    }

    /// Less than.
    #[must_use]
    pub fn lt(&self, value: impl Into<Value>) -> When {
        self.with(ConditionOperator::Lt, value)
    }

    /// Between, inclusive.
    #[must_use]
    pub fn between(&self, from: impl Into<Value>, to: impl Into<Value>) -> When {
        self.with(ConditionOperator::Between, Value::Array(vec![from.into(), to.into()]))
    }

    /// Empty.
    #[must_use]
    pub fn is_empty(&self) -> When {
        When::clause(&self.field, ConditionOperator::IsEmpty, None, false)
    }

    /// Contains (a substring or a list item).
    #[must_use]
    pub fn contains(&self, value: impl Into<Value>, insensitive: bool) -> When {
        When::clause(
            &self.field,
            ConditionOperator::Contains,
            Some(value.into()),
            insensitive,
        )
    }

    /// Before an instant.
    #[must_use]
    pub fn before(&self, value: impl Into<Value>) -> When {
        self.with(ConditionOperator::Before, value)
    }

    /// After an instant.
    #[must_use]
    pub fn after(&self, value: impl Into<Value>) -> When {
        self.with(ConditionOperator::After, value)
    }
}

/// A manual-trigger input.
#[derive(Debug, Clone, PartialEq)]
pub struct Input(Value);

impl Input {
    fn of(kind: FieldType, name: &str, label: Option<&str>, required: bool, options: &[&str], rules: &[&str]) -> Self {
        let mut input = Map::new();
        input.insert("name".to_owned(), Value::String(name.to_owned()));
        input.insert("type".to_owned(), Value::String(kind.as_str().to_owned()));
        if let Some(label) = label {
            input.insert("label".to_owned(), Value::String(label.to_owned()));
        }
        if required {
            input.insert("required".to_owned(), Value::Bool(true));
        }
        if !options.is_empty() {
            input.insert("options".to_owned(), json!(options));
        }
        if !rules.is_empty() {
            input.insert("rules".to_owned(), json!(rules));
        }
        Self(Value::Object(input))
    }

    /// A string input.
    #[must_use]
    pub fn string(name: &str, label: Option<&str>, required: bool, rules: &[&str]) -> Self {
        Self::of(FieldType::String, name, label, required, &[], rules)
    }

    /// An integer input.
    #[must_use]
    pub fn integer(name: &str, label: Option<&str>, required: bool, rules: &[&str]) -> Self {
        Self::of(FieldType::Integer, name, label, required, &[], rules)
    }

    /// A decimal input.
    #[must_use]
    pub fn decimal(name: &str, label: Option<&str>, required: bool, rules: &[&str]) -> Self {
        Self::of(FieldType::Decimal, name, label, required, &[], rules)
    }

    /// A boolean input.
    #[must_use]
    pub fn boolean(name: &str, label: Option<&str>, required: bool) -> Self {
        Self::of(FieldType::Boolean, name, label, required, &[], &[])
    }

    /// A date input.
    #[must_use]
    pub fn date(name: &str, label: Option<&str>, required: bool, rules: &[&str]) -> Self {
        Self::of(FieldType::Date, name, label, required, &[], rules)
    }

    /// A choice among options.
    #[must_use]
    pub fn choice(name: &str, options: &[&str], label: Option<&str>, required: bool) -> Self {
        Self::of(FieldType::Enum, name, label, required, options, &[])
    }
}

/// A trigger node's config.
#[derive(Debug, Clone, PartialEq)]
pub struct Trigger(Map<String, Value>);

impl Trigger {
    fn of(value: Value) -> Self {
        Self(object(value))
    }

    /// Started by hand (or the API), with optional inputs.
    #[must_use]
    pub fn manual(inputs: impl IntoIterator<Item = Input>) -> Self {
        let inputs: Vec<Value> = inputs.into_iter().map(|input| input.0).collect();
        let mut trigger = Self::of(json!({"trigger": "manual"}));
        if !inputs.is_empty() {
            trigger.0.insert("inputs".to_owned(), Value::Array(inputs));
        }
        trigger
    }

    /// Started from a form (the forms bridge).
    #[must_use]
    pub fn form(form: &str) -> Self {
        Self::of(json!({"trigger": "manual", "form": form}))
    }

    /// Started by an emitted event.
    #[must_use]
    pub fn event(event: &str, condition: Option<When>) -> Self {
        let trigger = Self::of(json!({"trigger": "event", "event": event}));
        match condition {
            Some(condition) => trigger.when(condition),
            None => trigger,
        }
    }

    /// Started on a schedule (cron or preset).
    #[must_use]
    pub fn schedule(cron: Option<&str>, preset: Option<Value>, timezone: Option<&str>) -> Self {
        let mut trigger = Self::of(json!({"trigger": "schedule"}));
        if let Some(cron) = cron {
            trigger.0.insert("cron".to_owned(), Value::String(cron.to_owned()));
        }
        if let Some(preset) = preset {
            trigger.0.insert("preset".to_owned(), preset);
        }
        if let Some(timezone) = timezone {
            trigger
                .0
                .insert("timezone".to_owned(), Value::String(timezone.to_owned()));
        }
        trigger
    }

    /// Started by an inbound webhook.
    #[must_use]
    pub fn webhook(idempotency_from: Option<&str>, endpoint: Option<Value>) -> Self {
        let mut trigger = Self::of(json!({"trigger": "webhook"}));
        if let Some(from) = idempotency_from {
            trigger.0.insert("idempotency".to_owned(), json!({"from": from}));
        }
        if let Some(endpoint) = endpoint {
            trigger.0.insert("endpoint".to_owned(), endpoint);
        }
        trigger
    }

    /// A schedule that starts one instance per matching subject.
    #[must_use]
    pub fn for_each(mut self, filter: Option<When>, limit: Option<i64>) -> Self {
        let mut for_each = Map::new();
        if let Some(filter) = filter {
            for_each.insert("where".to_owned(), filter.0);
        }
        if let Some(limit) = limit {
            for_each.insert("limit".to_owned(), Value::from(limit));
        }
        self.0.insert("for_each".to_owned(), Value::Object(for_each));
        self
    }

    /// Starts only when the condition holds.
    #[must_use]
    pub fn when(mut self, condition: When) -> Self {
        self.0.insert("condition".to_owned(), condition.0);
        self
    }
}

/// An approval stage.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Stage {
    name: Option<String>,
    approvers: Vec<Party>,
    rule: Option<String>,
    quorum: Option<i64>,
    required: Option<i64>,
}

impl Stage {
    /// A stage, optionally named.
    #[must_use]
    pub fn named(name: Option<&str>) -> Self {
        Self {
            name: name.map(ToOwned::to_owned),
            ..Self::default()
        }
    }

    /// Adds approvers.
    #[must_use]
    pub fn from(mut self, approvers: impl IntoIterator<Item = Party>) -> Self {
        self.approvers.extend(approvers);
        self
    }

    /// Any one approval.
    #[must_use]
    pub fn any(self) -> Self {
        Self {
            rule: Some("any".to_owned()),
            quorum: None,
            required: None,
            ..self
        }
    }

    /// Every approver.
    #[must_use]
    pub fn unanimous(self) -> Self {
        Self {
            rule: Some("unanimous".to_owned()),
            quorum: None,
            required: None,
            ..self
        }
    }

    /// `n` approvals.
    #[must_use]
    pub fn quorum(self, quorum: i64) -> Self {
        Self {
            rule: Some("quorum".to_owned()),
            quorum: Some(quorum),
            required: None,
            ..self
        }
    }

    /// Weighted approvals reaching `required`.
    #[must_use]
    pub fn weighted(self, required: i64) -> Self {
        Self {
            rule: Some("weighted".to_owned()),
            quorum: None,
            required: Some(required),
            ..self
        }
    }

    /// The JSON value.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut stage = Map::new();
        if let Some(name) = &self.name {
            stage.insert("name".to_owned(), Value::String(name.clone()));
        }
        stage.insert("approvers".to_owned(), Party::list(&self.approvers));
        if let Some(rule) = &self.rule {
            stage.insert("rule".to_owned(), Value::String(rule.clone()));
        }
        if let Some(quorum) = self.quorum {
            stage.insert("quorum".to_owned(), Value::from(quorum));
        }
        if let Some(required) = self.required {
            stage.insert("required".to_owned(), Value::from(required));
        }
        Value::Object(stage)
    }
}

/// An escalation action.
#[derive(Debug, Clone, PartialEq)]
pub struct Escalate(Value);

impl Escalate {
    /// Reassigns the waiting step.
    #[must_use]
    pub fn reassign(to: &[Party]) -> Self {
        Self(json!({"type": "reassign", "to": Party::list(to)}))
    }

    /// Sends a notification.
    #[must_use]
    pub fn notify(notification: &str, recipients: &[Party]) -> Self {
        Self(json!({"type": "notify", "notification": notification, "recipients": Party::list(recipients)}))
    }

    /// Starts another workflow.
    #[must_use]
    pub fn start_workflow(definition: &str) -> Self {
        Self(json!({"type": "start_workflow", "definition": definition}))
    }
}

macro_rules! into_value {
    ($($name:ident),*) => {$(
        impl From<$name> for Value {
            fn from(value: $name) -> Self {
                value.0
            }
        }
    )*};
}
into_value!(After, Party, Ref, When, Input, Escalate);

impl From<Trigger> for Value {
    fn from(value: Trigger) -> Self {
        Value::Object(value.0)
    }
}

impl From<Stage> for Value {
    fn from(value: Stage) -> Self {
        value.to_value()
    }
}

/// When a delay ends.
#[derive(Debug, Clone)]
pub enum DelayFor {
    /// A graph duration.
    After(After),
    /// An instant.
    Until(Timestamp),
    /// An ISO 8601 interval text.
    Iso(String),
}

/// Builds a graph document node by node.
#[derive(Debug, Clone, Default)]
pub struct GraphBuilder {
    settings: Map<String, Value>,
    keep_settings: bool,
    nodes: Vec<Map<String, Value>>,
    edges: Vec<Map<String, Value>>,
    last: Option<usize>,
}

/// Graph-level settings for [`GraphBuilder::settings`].
#[derive(Debug, Clone, Default)]
pub struct Settings {
    /// `system` or `on_behalf_of`.
    pub actor: Option<String>,
    /// The version zone.
    pub timezone: Option<String>,
    /// The default business calendar.
    pub calendar: Option<String>,
    /// The step limit.
    pub max_steps: Option<i64>,
    /// The default retry policy: attempts and backoff seconds.
    pub retry: Option<(i64, Vec<i64>)>,
}

impl GraphBuilder {
    /// An empty builder.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A builder seeded with an existing graph document.
    #[must_use]
    pub fn from(graph: &Value) -> Self {
        let mut builder = Self::default();
        if let Some(settings) = graph.get("settings").and_then(super::php_object) {
            builder.settings = settings;
            builder.keep_settings = true;
        }
        for node in graph.get("nodes").and_then(Value::as_array).into_iter().flatten() {
            if let Some(node) = super::php_object(node) {
                builder.nodes.push(node);
            }
        }
        for edge in graph.get("edges").and_then(Value::as_array).into_iter().flatten() {
            if let Some(edge) = super::php_object(edge) {
                builder.edges.push(edge);
            }
        }
        builder.last = builder.nodes.len().checked_sub(1);
        builder
    }

    /// Merges graph settings.
    #[must_use]
    pub fn settings(mut self, settings: Settings) -> Self {
        for (key, value) in [
            ("actor", settings.actor),
            ("timezone", settings.timezone),
            ("calendar", settings.calendar),
        ] {
            if let Some(value) = value {
                self.settings.insert(key.to_owned(), Value::String(value));
            }
        }
        if let Some(max_steps) = settings.max_steps {
            self.settings
                .insert("limits".to_owned(), json!({"max_steps": max_steps}));
        }
        if let Some((max_attempts, backoff)) = settings.retry {
            self.settings.insert(
                "retry".to_owned(),
                json!({"max_attempts": max_attempts, "backoff": backoff}),
            );
        }
        self
    }

    /// Adds a node of any type.
    #[must_use]
    pub fn node(mut self, id: &str, kind: &str, config: Map<String, Value>) -> Self {
        let mut node = Map::new();
        node.insert("id".to_owned(), Value::String(id.to_owned()));
        node.insert("type".to_owned(), Value::String(kind.to_owned()));
        if !config.is_empty() {
            node.insert("config".to_owned(), Value::Object(config));
        }
        self.nodes.push(node);
        self.last = Some(self.nodes.len() - 1);
        self
    }

    fn with(self, id: &str, kind: &str, config: Value) -> Self {
        self.node(id, kind, object(config))
    }

    /// Removes a node and its edges.
    #[must_use]
    pub fn remove(mut self, id: &str) -> Self {
        self.nodes
            .retain(|node| node.get("id").and_then(Value::as_str) != Some(id));
        self.edges.retain(|edge| {
            edge.get("from").and_then(Value::as_str) != Some(id) && edge.get("to").and_then(Value::as_str) != Some(id)
        });
        self.last = self.nodes.len().checked_sub(1);
        self
    }

    /// The trigger.
    #[must_use]
    pub fn trigger(self, id: &str, trigger: Trigger) -> Self {
        self.node(id, "trigger", trigger.0)
    }

    /// A condition (`true` / `false` outcomes).
    #[must_use]
    pub fn condition(self, id: &str, when: When) -> Self {
        self.with(
            id,
            "condition",
            Value::Object(Map::from_iter([("when".to_owned(), when.0)])),
        )
    }

    /// A multi-way branch: the first matching case's outcome, else `default`.
    #[must_use]
    pub fn branch(self, id: &str, cases: impl IntoIterator<Item = (&'static str, When)>, default: &str) -> Self {
        let list: Vec<Value> = cases
            .into_iter()
            .map(|(outcome, when)| json!({"outcome": outcome, "when": when.0}))
            .collect();
        self.with(id, "branch", json!({"cases": list, "default": default}))
    }

    /// Writes a subject field.
    #[must_use]
    pub fn set_field(self, id: &str, field: &str, value: impl Into<Value>) -> Self {
        self.with(id, "set_field", json!({"field": field, "value": value.into()}))
    }

    /// Applies a lifecycle transition.
    #[must_use]
    pub fn transition(self, id: &str, transition: &str, lifecycle: Option<&str>, reason: Option<&str>) -> Self {
        let mut config = Map::new();
        config.insert("transition".to_owned(), Value::String(transition.to_owned()));
        if let Some(lifecycle) = lifecycle {
            config.insert("lifecycle".to_owned(), Value::String(lifecycle.to_owned()));
        }
        if let Some(reason) = reason {
            config.insert("reason".to_owned(), Value::String(reason.to_owned()));
        }
        self.node(id, "transition", config)
    }

    /// Waits for a duration or until an instant.
    #[must_use]
    pub fn delay(self, id: &str, delay: DelayFor) -> Self {
        let config = match delay {
            DelayFor::Until(at) => json!({"until": crate::time::iso(at)}),
            DelayFor::After(after) => json!({"for": after.0}),
            DelayFor::Iso(iso) => json!({"for": iso}),
        };
        self.with(id, "delay", config)
    }

    /// Waits until a subject date field (plus an offset).
    #[must_use]
    pub fn delay_until_field(self, id: &str, field: &str, offset: Option<After>) -> Self {
        let config = match offset {
            None => json!({"until_field": field}),
            Some(offset) => json!({"until_field": field, "offset": offset.0}),
        };
        self.with(id, "delay", config)
    }

    /// Waits for an emitted event.
    #[must_use]
    pub fn wait_for_event(
        self,
        id: &str,
        event: &str,
        matching: &str,
        timeout: Option<After>,
        filter: Option<When>,
    ) -> Self {
        let mut config = Map::new();
        config.insert("event".to_owned(), Value::String(event.to_owned()));
        if matching != "subject" {
            config.insert("match".to_owned(), Value::String(matching.to_owned()));
        }
        if let Some(filter) = filter {
            config.insert("where".to_owned(), filter.0);
        }
        if let Some(timeout) = timeout {
            config.insert("timeout".to_owned(), timeout.0);
        }
        self.node(id, "wait", config)
    }

    /// Waits until a condition holds.
    #[must_use]
    pub fn wait_until(self, id: &str, when: When, poll: Option<After>, timeout: Option<After>) -> Self {
        let mut config = Map::new();
        config.insert("condition".to_owned(), when.0);
        if let Some(poll) = poll {
            config.insert("poll".to_owned(), poll.0);
        }
        if let Some(timeout) = timeout {
            config.insert("timeout".to_owned(), timeout.0);
        }
        self.node(id, "wait", config)
    }

    /// A loop breaker (`continue` up to `max` times, then `exhausted`).
    #[must_use]
    pub fn r#loop(self, id: &str, max: i64) -> Self {
        self.with(id, "loop", json!({"max": max}))
    }

    /// Starts another workflow (`subject`: `None` = the same subject).
    #[must_use]
    pub fn start_workflow(
        self,
        id: &str,
        definition: &str,
        subject: Option<Value>,
        input: Map<String, Value>,
        wait: bool,
    ) -> Self {
        let mut config = Map::new();
        config.insert("definition".to_owned(), Value::String(definition.to_owned()));
        if let Some(subject) = subject.filter(|subject| subject.as_str() != Some("same")) {
            config.insert("subject".to_owned(), subject);
        }
        if !input.is_empty() {
            config.insert("input".to_owned(), Value::Object(input));
        }
        if wait {
            config.insert("wait".to_owned(), Value::Bool(true));
        }
        self.node(id, "start_workflow", config)
    }

    /// Ends the instance (`completed` by default, or `failed`).
    #[must_use]
    pub fn end(self, id: &str, status: Option<&str>, reason: Option<&str>) -> Self {
        let mut config = Map::new();
        if let Some(status) = status {
            config.insert("status".to_owned(), Value::String(status.to_owned()));
        }
        if let Some(reason) = reason {
            config.insert("reason".to_owned(), Value::String(reason.to_owned()));
        }
        self.node(id, "end", config)
    }

    /// An approval (the approvals bridge).
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn approval(
        self,
        id: &str,
        approvers: &[Party],
        rule: &str,
        stages: &[Stage],
        expires_in: Option<After>,
        preset: Option<&str>,
        exclude: &[Party],
    ) -> Self {
        let mut config = Map::new();
        if !approvers.is_empty() {
            config.insert("approvers".to_owned(), Party::list(approvers));
            config.insert("rule".to_owned(), Value::String(rule.to_owned()));
        }
        if !stages.is_empty() {
            config.insert(
                "stages".to_owned(),
                Value::Array(stages.iter().map(Stage::to_value).collect()),
            );
        }
        if let Some(preset) = preset {
            config.insert("preset".to_owned(), Value::String(preset.to_owned()));
        }
        if let Some(expires_in) = expires_in {
            config.insert("expires_in".to_owned(), expires_in.0);
        }
        if !exclude.is_empty() {
            config.insert("exclude".to_owned(), Party::list(exclude));
        }
        self.node(id, "approval", config)
    }

    /// A notification (the notifications bridge).
    #[must_use]
    pub fn notify(self, id: &str, notification: &str, to: &[Party], data: Map<String, Value>) -> Self {
        let mut config = Map::new();
        config.insert("notification".to_owned(), Value::String(notification.to_owned()));
        config.insert("recipients".to_owned(), Party::list(to));
        if !data.is_empty() {
            config.insert("data".to_owned(), Value::Object(data));
        }
        self.node(id, "notify", config)
    }

    /// An outbound webhook (the webhooks bridge).
    #[must_use]
    pub fn webhook(self, id: &str, endpoint: impl Into<Value>, event: &str, payload: Map<String, Value>) -> Self {
        let mut config = Map::new();
        config.insert("endpoint".to_owned(), endpoint.into());
        config.insert("event".to_owned(), Value::String(event.to_owned()));
        if !payload.is_empty() {
            config.insert("payload".to_owned(), Value::Object(payload));
        }
        self.node(id, "webhook", config)
    }

    /// Sets the retry policy of the last node.
    ///
    /// # Panics
    ///
    /// When no node was added yet.
    #[must_use]
    #[track_caller]
    pub fn retry(self, max_attempts: i64, backoff: Option<Vec<i64>>) -> Self {
        let value = match backoff {
            None => json!({"max_attempts": max_attempts}),
            Some(backoff) => json!({"max_attempts": max_attempts, "backoff": backoff}),
        };
        self.modify("retry", value)
    }

    /// Adds an escalation level to the last node.
    ///
    /// # Panics
    ///
    /// When no node was added yet (the PHP `LogicException`: a programming error).
    #[must_use]
    #[track_caller]
    pub fn escalate(mut self, after: &After, actions: impl IntoIterator<Item = Escalate>) -> Self {
        let node = self.last_node("escalate()");
        {
            let mut levels = node
                .get("escalations")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            levels.push(json!({
                "after": after.0,
                "actions": actions.into_iter().map(|action| action.0).collect::<Vec<_>>(),
            }));
            node.insert("escalations".to_owned(), Value::Array(levels));
        }
        self
    }

    #[track_caller]
    fn last_node(&mut self, method: &str) -> &mut Map<String, Value> {
        match self.last.and_then(|index| self.nodes.get_mut(index)) {
            Some(node) => node,
            None => panic!("{method} needs a node: add one before calling it."),
        }
    }

    /// Sets the canvas position of the last node.
    ///
    /// # Panics
    ///
    /// When no node was added yet.
    #[must_use]
    #[track_caller]
    pub fn ui(self, x: i64, y: i64, label: Option<&str>) -> Self {
        let value = match label {
            None => json!({"x": x, "y": y}),
            Some(label) => json!({"x": x, "y": y, "label": label}),
        };
        self.modify("ui", value)
    }

    /// Connects two nodes, optionally on outcomes.
    #[must_use]
    pub fn connect(mut self, from: &str, to: &str, on: &[&str]) -> Self {
        if on.is_empty() {
            self.edges.push(edge(from, to, None));
        }
        for outcome in on {
            self.edges.push(edge(from, to, Some(outcome)));
        }
        self
    }

    /// Connects the nodes one after the other.
    #[must_use]
    pub fn chain(mut self, ids: &[&str]) -> Self {
        for pair in ids.windows(2) {
            self.edges.push(edge(pair[0], pair[1], None));
        }
        self
    }

    /// The graph document.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut graph = Map::new();
        graph.insert("schema".to_owned(), Value::String(SCHEMA.to_owned()));
        if !self.settings.is_empty() || self.keep_settings {
            graph.insert("settings".to_owned(), Value::Object(self.settings.clone()));
        }
        graph.insert(
            "nodes".to_owned(),
            Value::Array(self.nodes.iter().cloned().map(Value::Object).collect()),
        );
        graph.insert(
            "edges".to_owned(),
            Value::Array(self.edges.iter().cloned().map(Value::Object).collect()),
        );
        Value::Object(graph)
    }

    #[track_caller]
    fn modify(mut self, key: &str, value: Value) -> Self {
        self.last_node(&format!("{key}()")).insert(key.to_owned(), value);
        self
    }
}

impl From<GraphBuilder> for Value {
    fn from(builder: GraphBuilder) -> Self {
        builder.to_value()
    }
}

impl fmt::Display for GraphBuilder {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&crate::support::php_json(
            &self.to_value(),
            crate::support::PhpJson::CANONICAL,
        ))
    }
}

fn edge(from: &str, to: &str, outcome: Option<&str>) -> Map<String, Value> {
    let mut edge = Map::new();
    edge.insert("from".to_owned(), Value::String(from.to_owned()));
    edge.insert("to".to_owned(), Value::String(to.to_owned()));
    if let Some(outcome) = outcome {
        edge.insert("outcome".to_owned(), Value::String(outcome.to_owned()));
    }
    edge
}

/// The object `value` holds (anything else is empty).
fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

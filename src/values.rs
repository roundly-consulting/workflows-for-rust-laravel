//! Runtime values: what a path (`subject.amount`, `steps.a.output.id`, `now`) resolves to, the
//! scope it resolves in, and field normalisation (the PHP `Values`, `ValueScope` and
//! `FieldReader`).

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, PoisonError, RwLock};

use laravel::time::civil::Date;
use laravel::time::tz::TimeZone;
use laravel::time::{Timestamp, ZonedDateTime};
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value};

use crate::enums::FieldType;
use crate::error::Result;
use crate::subjects::{FieldDefinition, HostModel, SubjectType};
use crate::time;

/// A resolved value: JSON, a date (in the scope's zone) or a model.
#[derive(Debug, Clone, PartialEq)]
pub enum Resolved {
    /// Nothing.
    Null,
    /// A JSON value.
    Json(Value),
    /// A date or datetime.
    Date(ZonedDateTime),
    /// A model (a party).
    Model(ModelRef),
}

impl Resolved {
    /// Whether it is null (`Json(null)` included).
    #[must_use]
    pub const fn is_null(&self) -> bool {
        matches!(self, Self::Null | Self::Json(Value::Null))
    }

    /// The JSON value, if it is one.
    #[must_use]
    pub const fn json(&self) -> Option<&Value> {
        match self {
            Self::Json(value) => Some(value),
            _ => None,
        }
    }

    /// PHP `Values::plain`: models as `{id, type}` (the subject type key, else the morph),
    /// dates as ISO 8601.
    pub async fn plain(&self) -> Value {
        match self {
            Self::Null => Value::Null,
            Self::Json(value) => value.clone(),
            Self::Date(zoned) => Value::String(time::iso_in(zoned.timestamp(), zoned.time_zone())),
            Self::Model(reference) => model_plain(reference).await,
        }
    }
}

async fn model_plain(reference: &ModelRef) -> Value {
    let kind = crate::subjects::subjects()
        .await
        .for_morph(&reference.kind)
        .map_or_else(|| reference.kind.clone(), |kind| kind.key.clone());
    serde_json::json!({"id": reference.id, "type": kind})
}

impl From<Value> for Resolved {
    fn from(value: Value) -> Self {
        Self::Json(value)
    }
}

/// Step outputs by node id (shared, so a dry run can add as it goes).
#[derive(Debug, Clone, Default)]
pub struct Outputs(Arc<RwLock<BTreeMap<String, Map<String, Value>>>>);

impl Outputs {
    /// Outputs from a map.
    #[must_use]
    pub fn new(outputs: BTreeMap<String, Map<String, Value>>) -> Self {
        Self(Arc::new(RwLock::new(outputs)))
    }

    /// The output of `node`.
    #[must_use]
    pub fn get(&self, node: &str) -> Option<Map<String, Value>> {
        self.0.read().unwrap_or_else(PoisonError::into_inner).get(node).cloned()
    }

    /// Records the output of `node`.
    pub fn set(&self, node: &str, output: Map<String, Value>) {
        self.0
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(node.to_owned(), output);
    }
}

/// What values resolve against.
#[derive(Clone)]
pub struct ValueScope {
    /// The subject.
    pub subject: Option<HostModel>,
    /// Its type (with the owner's dynamic fields).
    pub subject_type: Option<Arc<SubjectType>>,
    /// The owner.
    pub owner: Option<ModelRef>,
    /// The owner model, when its type is registered.
    pub owner_model: Option<HostModel>,
    /// The owner's type.
    pub owner_type: Option<Arc<SubjectType>>,
    /// The instance input.
    pub input: Map<String, Value>,
    /// The trigger payload.
    pub trigger: Map<String, Value>,
    /// Step outputs.
    pub outputs: Outputs,
    /// The clock.
    pub now: Timestamp,
    /// The version's timezone.
    pub timezone: String,
    /// Who started the instance.
    pub starter: Option<ModelRef>,
    /// The declared input types.
    pub input_types: BTreeMap<String, FieldType>,
    /// The graph's default calendar: business units of a `{relative}` value without their own
    /// count on it (else on `weekdays`).
    pub calendar: Option<String>,
}

impl fmt::Debug for ValueScope {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ValueScope")
            .field("subject", &self.subject.as_ref().map(|subject| subject.reference()))
            .field("owner", &self.owner)
            .field("now", &self.now)
            .field("timezone", &self.timezone)
            .finish_non_exhaustive()
    }
}

impl ValueScope {
    /// An empty scope at `now` in `timezone`.
    #[must_use]
    pub fn empty(now: Timestamp, timezone: &str) -> Self {
        Self {
            subject: None,
            subject_type: None,
            owner: None,
            owner_model: None,
            owner_type: None,
            input: Map::new(),
            trigger: Map::new(),
            outputs: Outputs::default(),
            now,
            timezone: timezone.to_owned(),
            starter: None,
            input_types: BTreeMap::new(),
            calendar: None,
        }
    }

    /// The same scope at another instant.
    #[must_use]
    pub fn at(&self, now: Timestamp) -> Self {
        Self { now, ..self.clone() }
    }

    /// The zone.
    #[must_use]
    pub fn zone(&self) -> TimeZone {
        time::zone(&self.timezone)
    }
}

/// `{"ref": "<path>"}`.
#[must_use]
pub fn is_ref(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|map| map.len() == 1 && map.get("ref").is_some_and(Value::is_string))
}

/// `{"relative": <duration>}`.
#[must_use]
pub fn is_relative(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|map| map.len() == 1 && map.contains_key("relative"))
}

/// Resolves a literal, a `ref` or a `relative` duration.
///
/// # Errors
///
/// A host field read or calendar lookup failing.
pub async fn resolve(value: &Value, scope: &ValueScope) -> Result<Resolved> {
    if is_ref(value) {
        return path(value["ref"].as_str().unwrap_or_default(), scope).await;
    }
    if is_relative(value) {
        let Some(duration) = time::Duration::parse(&value["relative"]) else {
            return Ok(Resolved::Null);
        };
        let at = crate::calendars::add_duration(
            &duration,
            scope.now,
            &scope.timezone,
            // Business units without their own `calendar` count on the graph's (owner Q21).
            scope.calendar.as_deref(),
            scope.owner.as_ref(),
        )
        .await?;
        return Ok(Resolved::Date(at.to_zoned_datetime(scope.zone())));
    }
    Ok(Resolved::Json(value.clone()))
}

/// Resolves every value of a map.
///
/// # Errors
///
/// As [`resolve`].
pub async fn resolve_map(map: &Map<String, Value>, scope: &ValueScope) -> Result<BTreeMap<String, Resolved>> {
    let mut resolved = BTreeMap::new();
    for (key, value) in map {
        resolved.insert(key.clone(), resolve(value, scope).await?);
    }
    Ok(resolved)
}

/// The value at `path`.
///
/// # Errors
///
/// A host field read failing.
pub async fn path(path: &str, scope: &ValueScope) -> Result<Resolved> {
    if path == "now" {
        return Ok(Resolved::Date(scope.now.to_zoned_datetime(scope.zone())));
    }
    let (root, rest) = path.split_once('.').unwrap_or((path, ""));
    match root {
        "subject" => field(scope.subject.as_ref(), scope.subject_type.as_deref(), rest, scope).await,
        "owner" => field(scope.owner_model.as_ref(), scope.owner_type.as_deref(), rest, scope).await,
        "input" if !rest.is_empty() => input(rest, scope).await,
        "trigger" if !rest.is_empty() => Ok(crate::php::get_in(&scope.trigger, rest)
            .cloned()
            .map_or(Resolved::Null, Resolved::Json)),
        "steps" => Ok(step(rest, scope)),
        _ => Ok(Resolved::Null),
    }
}

async fn input(name: &str, scope: &ValueScope) -> Result<Resolved> {
    let value = crate::php::get_in(&scope.input, name).cloned();
    if scope.input_types.get(name) != Some(&FieldType::Party) {
        return Ok(value.map_or(Resolved::Null, Resolved::Json));
    }
    let Some(value) = value else {
        return Ok(Resolved::Null);
    };
    Ok(crate::subjects::subjects()
        .await
        .user(&value)
        .await?
        .map_or(Resolved::Null, Resolved::Model))
}

/// The declared type of `path`.
#[must_use]
pub fn type_of(path: &str, scope: &ValueScope) -> Option<FieldType> {
    if path == "now" {
        return Some(FieldType::Datetime);
    }
    let (root, rest) = path.split_once('.').unwrap_or((path, ""));
    match root {
        "subject" => scope.subject_type.as_ref()?.get(rest).map(|field| field.kind),
        "owner" => scope.owner_type.as_ref()?.get(rest).map(|field| field.kind),
        "input" => scope.input_types.get(rest).copied(),
        _ => None,
    }
}

async fn field(
    model: Option<&HostModel>,
    kind: Option<&SubjectType>,
    name: &str,
    scope: &ValueScope,
) -> Result<Resolved> {
    let (Some(model), Some(kind)) = (model, kind) else {
        return Ok(Resolved::Null);
    };
    if name.is_empty() {
        return Ok(Resolved::Null);
    }
    let Some(definition) = kind.get(name) else {
        return Ok(Resolved::Null);
    };
    read(model, definition, &scope.zone()).await
}

/// Reads and normalises a field of `model` (PHP `FieldReader::read`).
///
/// # Errors
///
/// The host's read failing.
pub async fn read(model: &HostModel, field: &FieldDefinition, zone: &TimeZone) -> Result<Resolved> {
    let raw = model.field(field).await?;
    Ok(normalize(raw, field.kind, zone).await)
}

/// PHP `FieldReader::normalize`.
pub async fn normalize(value: Resolved, kind: FieldType, zone: &TimeZone) -> Resolved {
    let value = match value {
        Resolved::Null | Resolved::Json(Value::Null) => return Resolved::Null,
        Resolved::Model(reference) => {
            return if kind == FieldType::Party {
                Resolved::Model(reference)
            } else {
                Resolved::Null
            };
        }
        Resolved::Date(zoned) => {
            return match kind {
                FieldType::Date => calendar_date_of(&zoned, zone),
                FieldType::Datetime => Resolved::Date(zoned.timestamp().to_zoned_datetime(zone.clone())),
                _ => Resolved::Json(Value::String(time::iso_in(zoned.timestamp(), zoned.time_zone()))),
            };
        }
        Resolved::Json(value) => value,
    };
    match kind {
        FieldType::Decimal => {
            crate::support::decimal(&value).map_or(Resolved::Null, |text| Resolved::Json(Value::String(text)))
        }
        FieldType::Integer => integer(&value).map_or(Resolved::Null, |int| Resolved::Json(Value::from(int))),
        FieldType::Boolean => match value {
            Value::Bool(flag) => Resolved::Json(Value::Bool(flag)),
            ref scalar if crate::php::is_scalar(scalar) => Resolved::Json(Value::Bool(truthy(scalar))),
            _ => Resolved::Null,
        },
        FieldType::Date => calendar_date(&value, zone).map_or(Resolved::Null, Resolved::Date),
        FieldType::Datetime => date(&value, zone).map_or(Resolved::Null, Resolved::Date),
        FieldType::Party => match crate::subjects::subjects().await.user(&value).await {
            Ok(Some(user)) => Resolved::Model(user),
            _ => Resolved::Null,
        },
        FieldType::List => match value {
            Value::Array(items) => Resolved::Json(Value::Array(items)),
            Value::Object(map) => Resolved::Json(Value::Array(map.into_iter().map(|(_, item)| item).collect())),
            _ => Resolved::Null,
        },
        _ => crate::php::string(&value)
            .filter(|_| crate::php::is_scalar(&value))
            .map_or(Resolved::Null, |text| Resolved::Json(Value::String(text))),
    }
}

/// PHP truthiness of a scalar.
#[must_use]
pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|float| float != 0.0),
        Value::String(text) => !text.is_empty() && text != "0",
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
        Value::Null => false,
    }
}

/// PHP `is_numeric` → `(int)`.
fn integer(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number.as_i64().or_else(|| {
            // PHP's (int) of a float truncates toward zero.
            #[allow(clippy::cast_possible_truncation)]
            number.as_f64().map(|float| float as i64)
        }),
        Value::String(text) => {
            let text = text.trim();
            text.parse::<i64>().ok().or_else(|| {
                #[allow(clippy::cast_possible_truncation)]
                text.parse::<f64>()
                    .ok()
                    .filter(|float| float.is_finite())
                    .map(|float| float as i64)
            })
        }
        _ => None,
    }
}

fn calendar_date_of(zoned: &ZonedDateTime, zone: &TimeZone) -> Resolved {
    let midnight = zoned.time() == laravel::time::civil::Time::midnight();
    if midnight {
        return midnight_in(zoned.date(), zone).map_or(Resolved::Null, Resolved::Date);
    }
    Resolved::Date(zoned.timestamp().to_zoned_datetime(zone.clone()))
}

fn midnight_in(date: Date, zone: &TimeZone) -> Option<ZonedDateTime> {
    date.to_zoned_datetime(zone.clone()).ok()
}

/// PHP `FieldReader::calendarDate`: a midnight date string as that day in `zone`, anything else
/// as an instant.
#[must_use]
pub fn calendar_date(value: &Value, zone: &TimeZone) -> Option<ZonedDateTime> {
    if let Some(text) = value.as_str()
        && let Some(day) = midnight_day(text)
    {
        return Date::strptime("%Y-%m-%d", day)
            .ok()
            .and_then(|date| midnight_in(date, zone));
    }
    date(value, zone)
}

fn midnight_day(text: &str) -> Option<&str> {
    static PATTERN: std::sync::LazyLock<Option<regex::Regex>> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"^(\d{4}-\d{2}-\d{2})(?:[T ]00:00(?::00(?:\.0+)?)?)?$").ok());
    let captures = PATTERN.as_ref()?.captures(text)?;
    captures.get(1).map(|day| day.as_str())
}

/// PHP `FieldReader::date`: a string parsed as UTC, in `zone`.
#[must_use]
pub fn date(value: &Value, zone: &TimeZone) -> Option<ZonedDateTime> {
    let text = value.as_str().filter(|text| !text.is_empty())?;
    time::parse(text).map(|instant| instant.to_zoned_datetime(zone.clone()))
}

fn step(rest: &str, scope: &ValueScope) -> Resolved {
    let mut parts = rest.splitn(3, '.');
    let (Some(node), Some("output")) = (parts.next(), parts.next()) else {
        return Resolved::Null;
    };
    let Some(output) = scope.outputs.get(node) else {
        return Resolved::Null;
    };
    match parts.next() {
        Some(key) => crate::php::get_in(&output, key)
            .cloned()
            .map_or(Resolved::Null, Resolved::Json),
        None => Resolved::Json(Value::Object(output)),
    }
}

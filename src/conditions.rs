//! Declarative conditions: `{"all"|"any": [...]}`, `{"not": {...}}` and
//! `{"field", "op", "value"}` clauses (the PHP `Evaluator` and `ConditionValidator`).

use std::cmp::Ordering;
use std::future::Future;
use std::pin::Pin;

use serde_json::{Map, Value};

use crate::config::WorkflowsConfig;
use crate::data::ValidationError;
use crate::enums::{ConditionOperator, FieldType, ValidationCode};
use crate::error::Result;
use crate::graph::params;
use crate::steps::ValidationScope;
use crate::values::{self, Resolved, ValueScope};

type Boxed<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Whether `condition` holds in `scope`.
///
/// # Errors
///
/// A host field read failing.
pub fn evaluate<'a>(condition: &'a Map<String, Value>, scope: &'a ValueScope) -> Boxed<'a, Result<bool>> {
    Box::pin(async move {
        if let Some(children) = condition.get("all") {
            for child in children_of(children) {
                if !evaluate(child, scope).await? {
                    return Ok(false);
                }
            }
            return Ok(true);
        }
        if let Some(children) = condition.get("any") {
            for child in children_of(children) {
                if evaluate(child, scope).await? {
                    return Ok(true);
                }
            }
            return Ok(false);
        }
        if let Some(inner) = condition.get("not") {
            return match inner.as_object() {
                Some(inner) => Ok(!evaluate(inner, scope).await?),
                None if crate::php::is_empty_array(inner) => Ok(!evaluate(&Map::new(), scope).await?),
                None => Ok(false),
            };
        }
        clause(condition, scope).await
    })
}

fn children_of(children: &Value) -> Vec<&Map<String, Value>> {
    match children {
        Value::Array(items) => items.iter().filter_map(Value::as_object).collect(),
        Value::Object(map) => map.values().filter_map(Value::as_object).collect(),
        _ => Vec::new(),
    }
}

async fn clause(clause: &Map<String, Value>, scope: &ValueScope) -> Result<bool> {
    let (Some(field), Some(operator)) = (
        clause.get("field").and_then(Value::as_str),
        clause
            .get("op")
            .and_then(Value::as_str)
            .and_then(ConditionOperator::from_value),
    ) else {
        return Ok(false);
    };
    let left = values::path(field, scope).await?;
    let kind = values::type_of(field, scope).or_else(|| infer(&left));
    if operator == ConditionOperator::IsEmpty {
        return Ok(match &left {
            Resolved::Null | Resolved::Json(Value::Null) => true,
            Resolved::Json(Value::String(text)) => text.is_empty(),
            Resolved::Json(value) => crate::php::is_empty_array(value),
            _ => false,
        });
    }
    if left.is_null() {
        return Ok(false);
    }
    let insensitive = clause.get("case").and_then(Value::as_str) == Some("insensitive");
    let value = clause.get("value").cloned().unwrap_or(Value::Null);
    Ok(match operator {
        ConditionOperator::Equals => {
            compare(&left, &values::resolve(&value, scope).await?, kind, scope) == Some(Ordering::Equal)
        }
        ConditionOperator::In => within(&left, &value, kind, scope).await?,
        ConditionOperator::Gt => {
            compare(&left, &values::resolve(&value, scope).await?, kind, scope) == Some(Ordering::Greater)
        }
        ConditionOperator::Lt => {
            compare(&left, &values::resolve(&value, scope).await?, kind, scope) == Some(Ordering::Less)
        }
        ConditionOperator::Before => {
            is_date_type(kind)
                && compare(&left, &values::resolve(&value, scope).await?, kind, scope) == Some(Ordering::Less)
        }
        ConditionOperator::After => {
            is_date_type(kind)
                && compare(&left, &values::resolve(&value, scope).await?, kind, scope) == Some(Ordering::Greater)
        }
        ConditionOperator::Between => between(&left, &value, kind, scope).await?,
        _ => contains(&left, &values::resolve(&value, scope).await?, insensitive),
    })
}

/// PHP `Evaluator::compare`: `None` when the two can't be compared.
#[must_use]
pub fn compare(left: &Resolved, right: &Resolved, kind: Option<FieldType>, scope: &ValueScope) -> Option<Ordering> {
    if right.is_null() {
        return None;
    }
    match kind {
        Some(FieldType::Party) => same_party(left, right, scope).then_some(Ordering::Equal),
        Some(FieldType::Date) => compare_dates(left, right, scope, true),
        Some(FieldType::Datetime) => compare_dates(left, right, scope, false),
        Some(FieldType::Decimal | FieldType::Integer) => crate::support::compare_decimals(left.json()?, right.json()?),
        Some(FieldType::Boolean) => match (left.json(), right.json()) {
            (Some(Value::Bool(a)), Some(Value::Bool(b))) if a == b => Some(Ordering::Equal),
            _ => None,
        },
        _ => compare_scalars(left.json()?, right.json()?),
    }
}

async fn within(left: &Resolved, value: &Value, kind: Option<FieldType>, scope: &ValueScope) -> Result<bool> {
    let Resolved::Json(candidates) = values::resolve(value, scope).await? else {
        return Ok(false);
    };
    let candidates: Vec<Value> = match candidates {
        Value::Array(items) => items,
        Value::Object(map) => map.into_iter().map(|(_, item)| item).collect(),
        _ => return Ok(false),
    };
    for candidate in &candidates {
        if compare(left, &values::resolve(candidate, scope).await?, kind, scope) == Some(Ordering::Equal) {
            return Ok(true);
        }
    }
    Ok(false)
}

async fn between(left: &Resolved, value: &Value, kind: Option<FieldType>, scope: &ValueScope) -> Result<bool> {
    let Some([low, high]) = value.as_array().map(Vec::as_slice) else {
        return Ok(false);
    };
    let low = compare(left, &values::resolve(low, scope).await?, kind, scope);
    let high = compare(left, &values::resolve(high, scope).await?, kind, scope);
    Ok(matches!((low, high), (Some(low), Some(high)) if low != Ordering::Less && high != Ordering::Greater))
}

fn contains(left: &Resolved, right: &Resolved, insensitive: bool) -> bool {
    let Some(right) = right.json() else {
        return false;
    };
    match left.json() {
        Some(Value::Array(items)) => items.iter().any(|item| {
            crate::php::is_scalar(item)
                && crate::php::is_scalar(right)
                && crate::php::string(item) == crate::php::string(right)
        }),
        Some(Value::String(text)) => {
            let Some(needle) =
                crate::php::string(right).filter(|needle| crate::php::is_scalar(right) && !needle.is_empty())
            else {
                return false;
            };
            if insensitive {
                text.to_lowercase().contains(&needle.to_lowercase())
            } else {
                text.contains(&needle)
            }
        }
        _ => false,
    }
}

fn same_party(left: &Resolved, right: &Resolved, scope: &ValueScope) -> bool {
    let Resolved::Model(left) = left else {
        return false;
    };
    let starter;
    let right = match right {
        Resolved::Json(value) if value.get("kind").and_then(Value::as_str) == Some("triggered_by") => {
            match &scope.starter {
                Some(found) => {
                    starter = Resolved::Model(found.clone());
                    &starter
                }
                None => return false,
            }
        }
        other => other,
    };
    match right {
        Resolved::Model(right) => crate::subjects::same(Some(left), Some(right)),
        Resolved::Json(value) if crate::php::is_scalar(value) => {
            crate::php::string(value).as_deref() == Some(&left.id.to_string())
        }
        _ => false,
    }
}

fn compare_dates(left: &Resolved, right: &Resolved, scope: &ValueScope, date_only: bool) -> Option<Ordering> {
    let zone = scope.zone();
    let a = match left {
        Resolved::Date(zoned) => zoned.timestamp().to_zoned_datetime(zone.clone()),
        Resolved::Json(value) if date_only => values::calendar_date(value, &zone)?,
        Resolved::Json(value) => values::date(value, &zone)?,
        _ => return None,
    };
    let b = match right {
        Resolved::Date(zoned) => zoned.timestamp().to_zoned_datetime(zone.clone()),
        Resolved::Json(Value::String(text)) if !text.is_empty() => parse_date(text, &zone)?,
        _ => return None,
    };
    if date_only {
        return Some(a.date().cmp(&b.date()));
    }
    Some(a.timestamp().as_second().cmp(&b.timestamp().as_second()))
}

fn parse_date(text: &str, zone: &laravel::time::tz::TimeZone) -> Option<laravel::time::ZonedDateTime> {
    let plain_date = text.len() == 10 && text.as_bytes().get(4) == Some(&b'-') && text.as_bytes().get(7) == Some(&b'-');
    if plain_date {
        return laravel::time::civil::Date::strptime("%Y-%m-%d", text)
            .ok()
            .and_then(|date| date.to_zoned_datetime(zone.clone()).ok());
    }
    values::date(&Value::String(text.to_owned()), zone)
}

fn compare_scalars(left: &Value, right: &Value) -> Option<Ordering> {
    if let Some(ordering) = crate::support::compare_decimals(left, right) {
        return Some(ordering);
    }
    if left.is_boolean() || right.is_boolean() {
        return (left == right).then_some(Ordering::Equal);
    }
    if !crate::php::is_scalar(left) || !crate::php::is_scalar(right) {
        return None;
    }
    Some(crate::php::string(left)?.cmp(&crate::php::string(right)?))
}

fn infer(value: &Resolved) -> Option<FieldType> {
    match value {
        Resolved::Model(_) => Some(FieldType::Party),
        Resolved::Date(_) => Some(FieldType::Datetime),
        Resolved::Json(Value::Bool(_)) => Some(FieldType::Boolean),
        Resolved::Json(Value::Array(_) | Value::Object(_)) => Some(FieldType::List),
        _ => None,
    }
}

const fn is_date_type(kind: Option<FieldType>) -> bool {
    matches!(kind, Some(FieldType::Date | FieldType::Datetime))
}

fn operators(kind: FieldType) -> &'static [ConditionOperator] {
    use ConditionOperator::{After, Before, Between, Contains, Equals, Gt, In, IsEmpty, Lt};
    match kind {
        FieldType::String | FieldType::Text => &[Equals, In, IsEmpty, Contains],
        FieldType::Integer | FieldType::Decimal => &[Equals, In, Gt, Lt, Between, IsEmpty],
        FieldType::Boolean => &[Equals, IsEmpty],
        FieldType::Date | FieldType::Datetime => &[Equals, Before, After, Between, IsEmpty],
        FieldType::Enum | FieldType::Party => &[Equals, In, IsEmpty],
        FieldType::List => &[Contains, IsEmpty],
    }
}

/// Validates a condition (PHP `ConditionValidator::validate`).
#[must_use]
pub fn validate(condition: &Value, scope: &ValidationScope, path: &str) -> Vec<ValidationError> {
    let mut errors = Vec::new();
    let mut clauses = 0;
    walk(condition, scope, path, 1, &mut clauses, &mut errors);
    let limit = WorkflowsConfig::current().conditions_max_clauses.get();
    if clauses > limit {
        errors.push(ValidationError::make(
            ValidationCode::ConditionTooComplex,
            scope.node_id(),
            None,
            Some(path),
            params([("limit", Value::from(limit)), ("kind", Value::from("clauses"))]),
        ));
    }
    errors
}

/// Checks a value path (PHP `ConditionValidator::field`).
#[must_use]
pub fn field(field: &str, scope: &ValidationScope, path: &str) -> Option<ValidationError> {
    if field == "now" {
        return None;
    }
    let node = scope.node_id();
    let unknown = |code| {
        Some(ValidationError::make(
            code,
            node,
            None,
            Some(path),
            params([("field", Value::from(field))]),
        ))
    };
    let (root, rest) = field.split_once('.').unwrap_or((field, ""));
    match root {
        "subject" if scope.subject_type.as_ref().is_some_and(|kind| kind.get(rest).is_some()) => None,
        "owner" if scope.owner_type.as_ref().is_some_and(|kind| kind.get(rest).is_some()) => None,
        "input" if scope.inputs.contains_key(rest) => None,
        "input" => unknown(ValidationCode::UnknownInput),
        "trigger" if !rest.is_empty() => None,
        "steps" => step_ref(rest, scope, path, field),
        _ => unknown(ValidationCode::UnknownField),
    }
}

/// The declared type of a value path at validation time.
#[must_use]
pub fn type_of(field: &str, scope: &ValidationScope) -> Option<FieldType> {
    if field == "now" {
        return Some(FieldType::Datetime);
    }
    let (root, rest) = field.split_once('.').unwrap_or((field, ""));
    match root {
        "subject" => scope.subject_type.as_ref()?.get(rest).map(|field| field.kind),
        "owner" => scope.owner_type.as_ref()?.get(rest).map(|field| field.kind),
        "input" => scope.inputs.get(rest).copied(),
        _ => None,
    }
}

fn invalid_config(scope: &ValidationScope, path: &str, keyword: &str, expected: &str) -> ValidationError {
    ValidationError::make(
        ValidationCode::InvalidConfig,
        scope.node_id(),
        None,
        Some(path),
        params([("keyword", Value::from(keyword)), ("expected", Value::from(expected))]),
    )
}

fn walk(
    condition: &Value,
    scope: &ValidationScope,
    path: &str,
    depth: i64,
    clauses: &mut i64,
    errors: &mut Vec<ValidationError>,
) {
    let limit = WorkflowsConfig::current().conditions_max_depth.get();
    if depth > limit {
        errors.push(ValidationError::make(
            ValidationCode::ConditionTooComplex,
            scope.node_id(),
            None,
            Some(path),
            params([("limit", Value::from(limit)), ("kind", Value::from("depth"))]),
        ));
        return;
    }
    let Some(map) = condition.as_object().filter(|map| !map.is_empty()) else {
        errors.push(invalid_config(scope, path, "condition", "object"));
        return;
    };
    for group in ["all", "any"] {
        if let Some(children) = map.get(group) {
            let list = children.as_array().filter(|list| !list.is_empty());
            let Some(list) = list.filter(|_| map.len() == 1) else {
                errors.push(invalid_config(scope, path, group, "array"));
                return;
            };
            for (index, child) in list.iter().enumerate() {
                walk(
                    child,
                    scope,
                    &format!("{path}/{group}/{index}"),
                    depth + 1,
                    clauses,
                    errors,
                );
            }
            return;
        }
    }
    if let Some(inner) = map.get("not") {
        if map.len() != 1 {
            errors.push(invalid_config(scope, path, "not", "object"));
            return;
        }
        walk(inner, scope, &format!("{path}/not"), depth + 1, clauses, errors);
        return;
    }
    *clauses += 1;
    check_clause(map, scope, path, errors);
}

fn check_clause(clause: &Map<String, Value>, scope: &ValidationScope, path: &str, errors: &mut Vec<ValidationError>) {
    let node = scope.node_id();
    let field_path = clause.get("field").and_then(Value::as_str);
    let operator = clause
        .get("op")
        .and_then(Value::as_str)
        .and_then(ConditionOperator::from_value);
    let unknown = clause
        .keys()
        .any(|key| !["field", "op", "value", "case"].contains(&key.as_str()));
    let (Some(field_path), Some(operator), false) = (field_path, operator, unknown) else {
        errors.push(invalid_config(scope, path, "clause", "{field, op, value}"));
        return;
    };
    if let Some(error) = field(field_path, scope, &format!("{path}/field")) {
        errors.push(error);
        return;
    }
    let kind = type_of(field_path, scope);
    if let Some(kind) = kind
        && !operators(kind).contains(&operator)
    {
        errors.push(ValidationError::make(
            ValidationCode::OperatorNotAllowed,
            node,
            None,
            Some(&format!("{path}/op")),
            params([
                ("field", Value::from(field_path)),
                ("op", Value::from(operator.as_str())),
                ("type", Value::from(kind.as_str())),
            ]),
        ));
        return;
    }
    if operator == ConditionOperator::IsEmpty {
        return;
    }
    let invalid_value = |at: &str| {
        ValidationError::make(
            ValidationCode::InvalidValue,
            node,
            None,
            Some(at),
            params([("field", Value::from(field_path))]),
        )
    };
    let Some(value) = clause.get("value") else {
        errors.push(invalid_value(&format!("{path}/value")));
        return;
    };
    if matches!(operator, ConditionOperator::In | ConditionOperator::Between) {
        if values::is_ref(value) {
            return;
        }
        let items = value
            .as_array()
            .filter(|items| !items.is_empty() && (operator != ConditionOperator::Between || items.len() == 2));
        let Some(items) = items else {
            errors.push(invalid_value(&format!("{path}/value")));
            return;
        };
        for (index, item) in items.iter().enumerate() {
            literal(item, kind, scope, &format!("{path}/value/{index}"), field_path, errors);
        }
        return;
    }
    literal(value, kind, scope, &format!("{path}/value"), field_path, errors);
}

fn literal(
    value: &Value,
    kind: Option<FieldType>,
    scope: &ValidationScope,
    path: &str,
    field_path: &str,
    errors: &mut Vec<ValidationError>,
) {
    let node = scope.node_id();
    let invalid = || {
        ValidationError::make(
            ValidationCode::InvalidValue,
            node,
            None,
            Some(path),
            params([("field", Value::from(field_path))]),
        )
    };
    if values::is_ref(value) {
        if let Some(error) = field(value["ref"].as_str().unwrap_or_default(), scope, &format!("{path}/ref")) {
            errors.push(error);
        }
        return;
    }
    if values::is_relative(value) {
        if !is_date_type(kind) || crate::time::Duration::parse(&value["relative"]).is_none() {
            errors.push(invalid());
        }
        return;
    }
    let triggered_by = || value.get("kind").and_then(Value::as_str) == Some("triggered_by");
    let mut valid = match kind {
        None => crate::php::is_scalar(value) || value.is_null() || triggered_by(),
        Some(FieldType::Integer | FieldType::Decimal) => crate::support::decimal(value).is_some(),
        Some(FieldType::Boolean) => value.is_boolean(),
        Some(FieldType::Date | FieldType::Datetime) => {
            value.as_str().is_some_and(|text| crate::time::parse(text).is_some())
        }
        Some(FieldType::Party) => value.is_i64() || value.is_u64() || value.is_string() || triggered_by(),
        Some(FieldType::Enum) => value.is_string() || value.is_i64() || value.is_u64(),
        Some(_) => crate::php::is_scalar(value),
    };
    if valid && kind == Some(FieldType::Enum) {
        let options = enum_options(field_path, scope);
        valid = options.is_empty() || options.contains(value);
    }
    if !valid {
        errors.push(invalid());
    }
}

fn enum_options(field_path: &str, scope: &ValidationScope) -> Vec<Value> {
    let (root, rest) = field_path.split_once('.').unwrap_or((field_path, ""));
    let kind = match root {
        "subject" => scope.subject_type.as_ref(),
        "owner" => scope.owner_type.as_ref(),
        _ => None,
    };
    kind.and_then(|kind| kind.get(rest))
        .map(|field| field.options.clone())
        .unwrap_or_default()
}

fn step_ref(rest: &str, scope: &ValidationScope, path: &str, field_path: &str) -> Option<ValidationError> {
    let parts: Vec<&str> = rest.splitn(3, '.').collect();
    let valid =
        parts.len() >= 2 && parts[1] == "output" && scope.graph.node(parts[0]).is_some() && scope.is_ancestor(parts[0]);
    (!valid).then(|| {
        ValidationError::make(
            ValidationCode::InvalidReference,
            scope.node_id(),
            None,
            Some(path),
            params([("field", Value::from(field_path))]),
        )
    })
}

/// Validates a party list at `path` (PHP `PartyValidator::validate`).
pub(crate) async fn validate_parties(
    parties: Option<&Value>,
    scope: &ValidationScope,
    path: &str,
) -> Vec<ValidationError> {
    let node = scope.node_id();
    let list = match parties {
        Some(Value::Array(list)) if !list.is_empty() => list.clone(),
        _ => {
            return vec![ValidationError::make(
                ValidationCode::InvalidConfig,
                node,
                None,
                Some(path),
                crate::graph::params([("keyword", Value::from("minItems")), ("expected", Value::from("1"))]),
            )];
        }
    };
    let mut errors = Vec::new();
    for (index, party) in list.iter().enumerate() {
        let Some(party) = party.as_object() else {
            continue;
        };
        let kind = party.get("kind").and_then(Value::as_str);
        if kind == Some("field")
            && let Some(name) = party.get("field").and_then(Value::as_str)
        {
            let at = format!("{path}/{index}/field");
            match field(name, scope, &at) {
                Some(error) => errors.push(error),
                None if type_of(name, scope) != Some(FieldType::Party) => errors.push(ValidationError::make(
                    ValidationCode::InvalidValue,
                    node,
                    None,
                    Some(&at),
                    crate::graph::params([("field", Value::from(name))]),
                )),
                None => {}
            }
        }
        if kind == Some("role") && crate::contracts::roles().await.is_none() {
            let role = party.get("role").and_then(Value::as_str).unwrap_or_default();
            errors.push(ValidationError::make(
                ValidationCode::RolesUnavailable,
                node,
                None,
                Some(&format!("{path}/{index}")),
                crate::graph::params([("role", Value::from(role))]),
            ));
        }
    }
    errors
}

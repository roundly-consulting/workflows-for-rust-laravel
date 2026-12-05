//! Manual-trigger input validation (the PHP `TriggerInputs::validate`, which runs Laravel's
//! validator). Laravel Rust validates typed structs, not a rule list chosen at runtime, so the
//! handful of rules a trigger may declare are applied here with the PHP validator's semantics and
//! its default English messages.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use serde_json::{Map, Value};

use crate::enums::FieldType;
use crate::error::{Result, WorkflowsError};

static EMAIL: LazyLock<Option<regex::Regex>> = LazyLock::new(|| regex::Regex::new(r"^[^\s@]+@[^\s@]+$").ok());
static URL: LazyLock<Option<regex::Regex>> = LazyLock::new(|| {
    regex::Regex::new(r"^(?i)[a-z][a-z0-9+.-]*://(?:[^\s@/?#]+@)?(?:[a-z0-9-]+(?:\.[a-z0-9-]+)*|\[[0-9a-f:.]+\])(?::[0-9]{1,5})?(?:[/?#][^\s]*)?$").ok()
});

enum Rule {
    Required,
    Nullable,
    Kind(&'static str),
    Party,
    In(Vec<String>),
    Max(u64),
    Min(u64),
    Email,
    Url,
}

fn attribute(name: &str) -> String {
    name.replace('_', " ")
}

fn line(template: &str, name: &str, replace: &[(&str, String)]) -> String {
    let mut message = template.replace(":attribute", &attribute(name));
    for (key, value) in replace {
        message = message.replace(&format!(":{key}"), value);
    }
    message
}

fn trimmed_int(text: &str) -> bool {
    let text = text.trim();
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    !digits.is_empty()
        && digits.bytes().all(|byte| byte.is_ascii_digit())
        && (digits == "0" || !digits.starts_with('0'))
        && text.parse::<i64>().is_ok()
}

/// PHP `filter_var($value, FILTER_VALIDATE_INT) !== false`.
fn is_integer(value: &Value) -> bool {
    match value {
        Value::Number(number) => {
            number.is_i64()
                || number
                    .as_f64()
                    .is_some_and(|float| float.fract() == 0.0 && float.abs() < 9.2e18)
        }
        Value::Bool(flag) => *flag,
        Value::String(text) => trimmed_int(text),
        _ => false,
    }
}

/// PHP `is_numeric`.
fn is_numeric(value: &Value) -> bool {
    match value {
        Value::Number(_) => true,
        Value::String(text) => {
            let text = text
                .trim_start_matches([' ', '\t', '\n', '\r', '\x0B', '\x0C'])
                .trim_end();
            !text.is_empty()
                && text.parse::<f64>().is_ok_and(f64::is_finite)
                && !text.contains(['x', 'X', '_'])
                && !text.eq_ignore_ascii_case("inf")
        }
        _ => false,
    }
}

/// Laravel `validateDate`: a string or number `strtotime` reads and `checkdate` accepts.
fn is_date(value: &Value) -> bool {
    let text = match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => crate::php::number_string(number),
        _ => return false,
    };
    if text.trim().is_empty() {
        return false;
    }
    compact_date(&text) || crate::values::date(&Value::String(text), &laravel::time::tz::TimeZone::UTC).is_some()
}

/// `YYYYMMDD`, a `strtotime` format of its own.
fn compact_date(text: &str) -> bool {
    text.len() == 8
        && text.bytes().all(|byte| byte.is_ascii_digit())
        && laravel::time::civil::Date::strptime("%Y%m%d", text).is_ok()
}

fn size(value: &Value, numeric: bool) -> f64 {
    #[allow(clippy::cast_precision_loss)]
    match value {
        Value::Number(number) if numeric => number.as_f64().unwrap_or_default(),
        Value::String(text) if numeric && is_numeric(value) => text.trim().parse::<f64>().unwrap_or_default(),
        Value::Array(items) => items.len() as f64,
        Value::Object(map) => map.len() as f64,
        other => crate::php::string(other).map_or(0, |text| text.chars().count()) as f64,
    }
}

/// The attribute type a size message names (Laravel `getAttributeType`): by the rules, never by
/// the value.
fn kind_of(rules: &[Rule]) -> &'static str {
    if rules.iter().any(|rule| matches!(rule, Rule::Kind("array"))) {
        "array"
    } else {
        "string"
    }
}

/// Validates `input` against the trigger's declared inputs; returns the validated values.
pub(crate) async fn validate(trigger: &Value, input: &Map<String, Value>) -> Result<Map<String, Value>> {
    let definitions = crate::php::list(trigger.get("inputs"));
    if definitions.is_empty() {
        return Ok(input.clone());
    }
    let mut rules: Vec<(String, Vec<Rule>, bool)> = Vec::new();
    for definition in &definitions {
        let Some(name) = definition.get("name").and_then(Value::as_str) else {
            continue;
        };
        let kind = definition
            .get("type")
            .and_then(Value::as_str)
            .and_then(FieldType::from_value)
            .unwrap_or(FieldType::String);
        let mut field = vec![if definition.get("required") == Some(&Value::Bool(true)) {
            Rule::Required
        } else {
            Rule::Nullable
        }];
        let options: Vec<Value> = crate::php::list(definition.get("options"));
        let has_options = !options.is_empty();
        let numeric = matches!(kind, FieldType::Integer | FieldType::Decimal);
        match kind {
            FieldType::Integer => field.push(Rule::Kind("integer")),
            FieldType::Decimal => field.push(Rule::Kind("numeric")),
            FieldType::Boolean => field.push(Rule::Kind("boolean")),
            FieldType::Date | FieldType::Datetime => field.push(Rule::Kind("date")),
            FieldType::List => field.push(Rule::Kind("array")),
            FieldType::Party => field.push(Rule::Party),
            FieldType::Enum if has_options => {}
            _ => field.push(Rule::Kind("string")),
        }
        if has_options {
            field.push(Rule::In(
                options
                    .iter()
                    .filter(|option| crate::php::is_scalar(option))
                    .filter_map(crate::php::string)
                    .collect(),
            ));
        }
        for rule in crate::php::list(definition.get("rules")) {
            let Some(rule) = rule.as_str().filter(|rule| crate::steps::rule_allowed(rule)) else {
                continue;
            };
            match rule {
                "email" => field.push(Rule::Email),
                "url" => field.push(Rule::Url),
                _ => {
                    let (name, amount) = rule.split_once(':').unwrap_or((rule, "0"));
                    let amount = amount.parse::<u64>().unwrap_or_default();
                    field.push(if name == "max" {
                        Rule::Max(amount)
                    } else {
                        Rule::Min(amount)
                    });
                }
            }
        }
        rules.push((name.to_owned(), field, numeric));
    }
    let mut errors: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut order = Vec::new();
    for (name, field, numeric) in &rules {
        let messages = check(name, input.get(name), field, *numeric).await?;
        if !messages.is_empty() {
            order.push(name.clone());
            errors.insert(name.clone(), messages);
        }
    }
    if !errors.is_empty() {
        return Err(WorkflowsError::InvalidTriggerInput { errors });
    }
    let mut validated = Map::new();
    for (name, _, _) in &rules {
        if let Some(value) = input.get(name) {
            validated.insert(name.clone(), value.clone());
        }
    }
    Ok(validated)
}

async fn check(name: &str, value: Option<&Value>, rules: &[Rule], numeric: bool) -> Result<Vec<String>> {
    let mut messages = Vec::new();
    let empty = match value {
        None | Some(Value::Null) => true,
        Some(Value::String(text)) => text.trim().is_empty(),
        Some(Value::Array(items)) => items.is_empty(),
        Some(Value::Object(map)) => map.is_empty(),
        _ => false,
    };
    let nullable = rules.iter().any(|rule| matches!(rule, Rule::Nullable));
    for rule in rules {
        if let Rule::Required = rule {
            if empty {
                messages.push(line("The :attribute field is required.", name, &[]));
                return Ok(messages);
            }
            continue;
        }
        let Some(value) = value else {
            continue;
        };
        if matches!(value, Value::String(text) if text.trim().is_empty()) || (nullable && value.is_null()) {
            continue;
        }
        let failed = match rule {
            Rule::Required | Rule::Nullable => None,
            Rule::Kind("integer") => {
                (!is_integer(value)).then(|| line("The :attribute field must be an integer.", name, &[]))
            }
            Rule::Kind("numeric") => {
                (!is_numeric(value)).then(|| line("The :attribute field must be a number.", name, &[]))
            }
            Rule::Kind("boolean") => {
                let ok = matches!(value, Value::Bool(_))
                    || value.as_i64().is_some_and(|number| number == 0 || number == 1)
                    || matches!(value.as_str(), Some("0" | "1"));
                (!ok).then(|| line("The :attribute field must be true or false.", name, &[]))
            }
            Rule::Kind("date") => {
                (!is_date(value)).then(|| line("The :attribute field must be a valid date.", name, &[]))
            }
            Rule::Kind("array") => {
                (!crate::php::is_array(value)).then(|| line("The :attribute field must be an array.", name, &[]))
            }
            Rule::Kind(_) => (!value.is_string()).then(|| line("The :attribute field must be a string.", name, &[])),
            Rule::Party => {
                let found = crate::subjects::subjects().await.user(value).await?;
                found
                    .is_none()
                    .then(|| line("The selected :attribute is invalid.", name, &[]))
            }
            Rule::In(options) => {
                let ok = !crate::php::is_array(value)
                    && crate::php::string(value).is_some_and(|text| options.contains(&text));
                (!ok).then(|| line("The selected :attribute is invalid.", name, &[]))
            }
            Rule::Email => {
                let ok = value
                    .as_str()
                    .is_some_and(|text| EMAIL.as_ref().is_some_and(|regex| regex.is_match(text)));
                (!ok).then(|| line("The :attribute field must be a valid email address.", name, &[]))
            }
            Rule::Url => {
                let ok = value
                    .as_str()
                    .is_some_and(|text| URL.as_ref().is_some_and(|regex| regex.is_match(text)));
                (!ok).then(|| line("The :attribute field must be a valid URL.", name, &[]))
            }
            #[allow(clippy::cast_precision_loss)]
            Rule::Max(max) => (size(value, numeric && is_numeric(value)) > *max as f64).then(|| {
                let template = match (numeric, kind_of(rules)) {
                    (true, _) => "The :attribute field must not be greater than :max.",
                    (false, "array") => "The :attribute field must not have more than :max items.",
                    _ => "The :attribute field must not be greater than :max characters.",
                };
                line(template, name, &[("max", max.to_string())])
            }),
            #[allow(clippy::cast_precision_loss)]
            Rule::Min(min) => (size(value, numeric && is_numeric(value)) < *min as f64).then(|| {
                let template = match (numeric, kind_of(rules)) {
                    (true, _) => "The :attribute field must be at least :min.",
                    (false, "array") => "The :attribute field must have at least :min items.",
                    _ => "The :attribute field must be at least :min characters.",
                };
                line(template, name, &[("min", min.to_string())])
            }),
        };
        if let Some(message) = failed {
            messages.push(message);
        }
    }
    Ok(messages)
}

/// The PHP twin's validator, pinned by `trigger-inputs.json`.
#[cfg(test)]
mod tests {
    use serde_json::{Map, Value};

    use crate::error::WorkflowsError;

    #[test]
    fn validation_matches_the_php_twin() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/goldens/contract/trigger-inputs.json"
        );
        let golden: Value = serde_json::from_str(&std::fs::read_to_string(path).expect("golden")).expect("json");
        let runtime = tokio::runtime::Builder::new_current_thread().build().expect("runtime");
        let vectors = golden["vectors"].as_array().expect("vectors");
        assert_eq!(vectors.len(), 11);
        for vector in vectors {
            let input: Map<String, Value> = vector["input"].as_object().cloned().unwrap_or_default();
            let actual = match runtime.block_on(super::validate(&golden["trigger"], &input)) {
                Ok(validated) => (Value::Object(validated), Value::Null),
                Err(WorkflowsError::InvalidTriggerInput { errors }) => {
                    (Value::Null, serde_json::to_value(errors).expect("errors"))
                }
                Err(other) => panic!("{other}"),
            };
            assert_eq!(
                actual,
                (vector["validated"].clone(), vector["errors"].clone()),
                "{}",
                vector["input"]
            );
        }
    }
}

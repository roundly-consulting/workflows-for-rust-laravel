//! PHP array semantics over JSON values: the twin stores and reads `array`s, which are lists
//! and maps at once when empty.

use serde_json::{Map, Value};

/// Whether `value` is a PHP list (a JSON array, or an empty object).
pub(crate) fn is_list(value: &Value) -> bool {
    match value {
        Value::Array(_) => true,
        Value::Object(map) => map.is_empty(),
        _ => false,
    }
}

/// Whether `value` is a PHP array (a JSON array or object).
pub(crate) fn is_array(value: &Value) -> bool {
    value.is_array() || value.is_object()
}

/// Whether `value` is an empty PHP array.
pub(crate) fn is_empty_array(value: &Value) -> bool {
    match value {
        Value::Array(list) => list.is_empty(),
        Value::Object(map) => map.is_empty(),
        _ => false,
    }
}

/// The items of a PHP list (`[]` for anything else).
pub(crate) fn list(value: Option<&Value>) -> Vec<Value> {
    match value {
        Some(Value::Array(list)) => list.clone(),
        _ => Vec::new(),
    }
}

/// The entries of a PHP array as a map (list indexes become string keys).
pub(crate) fn map(value: Option<&Value>) -> Map<String, Value> {
    value.and_then(crate::graph::php_object).unwrap_or_default()
}

/// The child `key` of a PHP array (a list by its index). Only a plain decimal key is an index:
/// PHP keeps `01` and `+1` as string keys, which a list never has.
pub(crate) fn child<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match value {
        Value::Object(map) => map.get(key),
        Value::Array(list) => key
            .parse::<usize>()
            .ok()
            .filter(|index| index.to_string() == key)
            .and_then(|index| list.get(index)),
        _ => None,
    }
}

/// Laravel's `Arr::get($array, 'a.b')`: the dotted path into `value`, or `None`. A key that
/// exists whole (dots included) at the top wins, as in PHP; below it, each segment is one key.
pub(crate) fn get<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    if let Some(found) = child(value, path) {
        return Some(found);
    }
    walk(value, path)
}

fn walk<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    let mut current = value;
    for segment in path.split('.') {
        current = child(current, segment)?;
    }
    Some(current)
}

/// `Arr::get` on a map.
pub(crate) fn get_in<'a>(map: &'a Map<String, Value>, path: &str) -> Option<&'a Value> {
    if let Some(found) = map.get(path) {
        return Some(found);
    }
    let (first, rest) = path.split_once('.')?;
    walk(map.get(first)?, rest)
}

/// PHP's `(string)` of a scalar (`true` → `1`, `false`/`null` → empty).
pub(crate) fn string(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number_string(number)),
        Value::Bool(true) => Some("1".to_owned()),
        Value::Bool(false) | Value::Null => Some(String::new()),
        _ => None,
    }
}

/// A number as PHP prints it (`1.0` → `1`).
pub(crate) fn number_string(number: &serde_json::Number) -> String {
    if let Some(int) = number.as_i64() {
        return int.to_string();
    }
    if let Some(int) = number.as_u64() {
        return int.to_string();
    }
    let float = number.as_f64().unwrap_or_default();
    if float.fract() == 0.0 && float.abs() < 1e15 {
        // Truncation is exact: the value has no fraction and fits.
        #[allow(clippy::cast_possible_truncation)]
        return (float as i64).to_string();
    }
    float.to_string()
}

/// Whether `value` is a PHP scalar (string, number or bool).
pub(crate) const fn is_scalar(value: &Value) -> bool {
    matches!(value, Value::String(_) | Value::Number(_) | Value::Bool(_))
}

/// `Read::string`: a string, an integer as a string, else `default`.
pub(crate) fn read_string(map: &Map<String, Value>, key: &str, default: &str) -> String {
    match map.get(key) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) if number.is_i64() || number.is_u64() => number.to_string(),
        _ => default.to_owned(),
    }
}

fn nesting(value: &Value) -> usize {
    match value {
        Value::Array(list) => 1 + list.iter().map(nesting).max().unwrap_or(0),
        Value::Object(map) => 1 + map.values().map(nesting).max().unwrap_or(0),
        _ => 0,
    }
}

/// PHP `json_decode($json, true, $depth, JSON_THROW_ON_ERROR)`: the value, or PHP's error message.
pub(crate) fn json_decode(bytes: &[u8], depth: usize) -> Result<Value, String> {
    // serde_json stops at 128 levels where PHP reads up to `depth`. The stored JSON columns are
    // read back through serde too, so the lower limit stands (port.md §8).
    let value: Value = serde_json::from_slice(bytes).map_err(|_| "Syntax error".to_owned())?;
    if nesting(&value) >= depth {
        return Err("Maximum stack depth exceeded".to_owned());
    }
    Ok(value)
}

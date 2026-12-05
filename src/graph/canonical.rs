//! Canonical encoding: object keys sorted (byte order), lists kept, PHP's JSON flags.

use serde_json::{Map, Value};

use crate::support::{PhpJson, php_json};

/// The value with every object's keys sorted.
#[must_use]
pub fn canonical(value: &Value) -> Value {
    match value {
        Value::Array(list) => Value::Array(list.iter().map(canonical).collect()),
        Value::Object(map) => {
            let in_order: Vec<&String> = map.keys().collect();
            let mut keys = in_order.clone();
            keys.sort();
            // PHP decodes `{"0": a, "1": b}` to an array: keyed 0..n-1 in order it is a list;
            // otherwise its keys sort as strings, and a sorted run of 0..n-1 encodes as a list too.
            let run = |keys: &[&String]| keys.iter().enumerate().all(|(index, key)| **key == index.to_string());
            if run(&in_order) {
                return Value::Array(map.values().map(canonical).collect());
            }
            if run(&keys) {
                return Value::Array(keys.into_iter().filter_map(|key| map.get(key).map(canonical)).collect());
            }
            let sorted: Map<String, Value> = keys
                .into_iter()
                .filter_map(|key| map.get(key).map(|item| (key.clone(), canonical(item))))
                .collect();
            Value::Object(sorted)
        }
        other => other.clone(),
    }
}

/// The canonical JSON text (`JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE |
/// JSON_PRESERVE_ZERO_FRACTION`).
#[must_use]
pub fn encode(value: &Value) -> String {
    php_json(&canonical(value), PhpJson::CANONICAL)
}

/// The SHA-256 hex of the canonical text (crypto's digest, as the PHP twin).
#[must_use]
pub fn checksum(value: &Value) -> String {
    crypto_for_rust_laravel::crypto()
        .digest(crypto_for_rust_laravel::hash::HashAlgorithm::Sha256)
        .hex(encode(value).as_bytes())
}

/// Whether two values encode the same.
#[must_use]
pub fn equal(a: &Value, b: &Value) -> bool {
    encode(a) == encode(b)
}

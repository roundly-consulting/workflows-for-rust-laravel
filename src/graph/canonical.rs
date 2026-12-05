//! Canonical encoding: object keys sorted (byte order), lists kept, PHP's JSON flags.

use serde_json::{Map, Value};

use crate::support::{PhpJson, php_json};

/// The value with every object's keys sorted.
#[must_use]
pub fn canonical(value: &Value) -> Value {
    match value {
        Value::Array(list) => Value::Array(list.iter().map(canonical).collect()),
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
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

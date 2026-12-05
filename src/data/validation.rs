use serde_json::{Map, Value};

use crate::enums::{Severity, ValidationCode};

/// An edge as a builder highlights it: its endpoints and outcome label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EdgeReference {
    /// The source node.
    pub from: String,
    /// The target node.
    pub to: String,
    /// The outcome label.
    pub outcome: Option<String>,
}

impl EdgeReference {
    /// `{from, to, outcome}`.
    #[must_use]
    pub fn to_value(&self) -> Value {
        serde_json::json!({"from": self.from, "to": self.to, "outcome": self.outcome})
    }
}

/// One machine-readable finding: the code, the node and/or edge it is about, a JSON pointer
/// within the node, scalar params, a translated message (never a type name) and its severity.
#[derive(Debug, Clone, PartialEq)]
pub struct ValidationError {
    /// The code.
    pub code: ValidationCode,
    /// The node it is about.
    pub node: Option<String>,
    /// The edge it is about.
    pub edge: Option<EdgeReference>,
    /// A JSON pointer within the node.
    pub path: Option<String>,
    /// Scalar (or list of scalar) params.
    pub params: Map<String, Value>,
    /// Error or warning.
    pub severity: Severity,
    /// The translated message.
    pub message: String,
}

impl ValidationError {
    /// A finding with its translated message.
    #[must_use]
    pub fn make(
        code: ValidationCode,
        node: Option<&str>,
        edge: Option<EdgeReference>,
        path: Option<&str>,
        params: Map<String, Value>,
    ) -> Self {
        Self::with_severity(code, node, edge, path, params, Severity::Error)
    }

    /// A finding of `severity`.
    #[must_use]
    pub fn with_severity(
        code: ValidationCode,
        node: Option<&str>,
        edge: Option<EdgeReference>,
        path: Option<&str>,
        params: Map<String, Value>,
        severity: Severity,
    ) -> Self {
        let mut replace: Vec<(String, String)> = vec![
            ("node".to_owned(), node.unwrap_or_default().to_owned()),
            ("path".to_owned(), path.unwrap_or_default().to_owned()),
        ];
        for (key, value) in &params {
            let text = match value {
                Value::Array(items) => items
                    .iter()
                    .filter_map(crate::php::string)
                    .collect::<Vec<_>>()
                    .join(", "),
                Value::Bool(flag) => if *flag { "true" } else { "false" }.to_owned(),
                other => crate::php::string(other).unwrap_or_default(),
            };
            match replace.iter_mut().find(|(name, _)| name == key) {
                Some(entry) => entry.1 = text,
                None => replace.push((key.clone(), text)),
            }
        }
        let pairs: Vec<(&str, String)> = replace
            .iter()
            .map(|(key, value)| (key.as_str(), value.clone()))
            .collect();
        let message = crate::messages::get(&format!("validation.{}", code.as_str()), &pairs);
        Self {
            code,
            node: node.map(str::to_owned),
            edge,
            path: path.map(str::to_owned),
            params,
            severity,
            message,
        }
    }

    /// Whether it blocks.
    #[must_use]
    pub fn is_error(&self) -> bool {
        self.severity == Severity::Error
    }

    /// The wire shape.
    #[must_use]
    pub fn to_value(&self) -> Value {
        serde_json::json!({
            "code": self.code.as_str(),
            "severity": self.severity.as_str(),
            "message": self.message,
            "node": self.node,
            "edge": self.edge.as_ref().map(EdgeReference::to_value),
            "path": self.path,
            "params": crate::failure::php_value(Value::Object(self.params.clone())),
        })
    }
}

/// The result of validating a graph: valid when no finding is an error.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ValidationReport {
    /// Every finding.
    pub errors: Vec<ValidationError>,
}

impl ValidationReport {
    /// A report of `errors`.
    #[must_use]
    pub const fn new(errors: Vec<ValidationError>) -> Self {
        Self { errors }
    }

    /// Whether no finding is an error.
    #[must_use]
    pub fn valid(&self) -> bool {
        self.errors.iter().all(|error| !error.is_error())
    }

    /// The blocking findings.
    #[must_use]
    pub fn errors_only(&self) -> Vec<&ValidationError> {
        self.errors.iter().filter(|error| error.is_error()).collect()
    }

    /// The warnings.
    #[must_use]
    pub fn warnings(&self) -> Vec<&ValidationError> {
        self.errors.iter().filter(|error| !error.is_error()).collect()
    }

    /// Whether a finding of `code` (on `node`) exists.
    #[must_use]
    pub fn has(&self, code: ValidationCode, node: Option<&str>) -> bool {
        self.find(code, node).is_some()
    }

    /// The first finding of `code` (on `node`).
    #[must_use]
    pub fn find(&self, code: ValidationCode, node: Option<&str>) -> Option<&ValidationError> {
        self.errors
            .iter()
            .find(|error| error.code == code && node.is_none_or(|node| error.node.as_deref() == Some(node)))
    }

    /// `{valid, errors}`.
    #[must_use]
    pub fn to_value(&self) -> Value {
        serde_json::json!({
            "valid": self.valid(),
            "errors": self.errors.iter().map(ValidationError::to_value).collect::<Vec<_>>(),
        })
    }
}

/// An owner-specific value a template import cleared: the node (`*` for settings), the JSON
/// pointer and why. Publish is blocked until it is set or dismissed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewFlag {
    /// The node, or `*`.
    pub node: String,
    /// The JSON pointer.
    pub path: String,
    /// Why (`owner_specific`).
    pub reason: String,
}

impl ReviewFlag {
    /// A flag.
    #[must_use]
    pub fn new(node: impl Into<String>, path: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            node: node.into(),
            path: path.into(),
            reason: reason.into(),
        }
    }

    /// A stored flag, `None` when malformed.
    #[must_use]
    pub fn from_value(flag: &Value) -> Option<Self> {
        let node = flag.get("node")?.as_str()?;
        let path = flag.get("path")?.as_str()?;
        let reason = flag.get("reason").and_then(Value::as_str).unwrap_or("owner_specific");
        Some(Self::new(node, path, reason))
    }

    /// Whether it flags `path` of `node`.
    #[must_use]
    pub fn is(&self, node: &str, path: &str) -> bool {
        self.node == node && self.path == path
    }

    /// `{node, path, reason}`.
    #[must_use]
    pub fn to_value(&self) -> Value {
        serde_json::json!({"node": self.node, "path": self.path, "reason": self.reason})
    }
}

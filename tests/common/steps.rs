//! The host step types of the PHP twin's test app (`acme.spy`, `acme.review`,
//! `acme.create_task`).

use std::sync::atomic::{AtomicUsize, Ordering};

use laravel::model::create;
use serde_json::{Map, Value, json};
use workflows_for_rust_laravel::async_trait;
use workflows_for_rust_laravel::data::Signal;
use workflows_for_rust_laravel::steps::{Outcome, StepContext, StepError, StepOutcome, StepResult, StepType, WaitSpec};

pub static SPY_CALLS: AtomicUsize = AtomicUsize::new(0);
pub static TASK_CALLS: AtomicUsize = AtomicUsize::new(0);

#[laravel::model::model]
pub struct Task {
    pub id: i64,
    pub title: String,
    pub workflow_key: Option<String>,
    pub created_at: Option<laravel::time::Timestamp>,
    pub updated_at: Option<laravel::time::Timestamp>,
}

pub struct SpyStep;

#[async_trait]
impl StepType for SpyStep {
    fn key(&self) -> String {
        "acme.spy".to_owned()
    }

    fn label(&self) -> String {
        "Spy".to_owned()
    }

    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "additionalProperties": true,
            "properties": {"mode": {"enum": ["ok", "throw", "model", "nan", "retryable", "fail"]}}
        })
    }

    fn has_side_effects(&self) -> bool {
        true
    }

    async fn handle(&self, context: &StepContext) -> StepOutcome {
        SPY_CALLS.fetch_add(1, Ordering::SeqCst);
        match context.config().get("mode").and_then(Value::as_str).unwrap_or("ok") {
            "throw" => Err(StepError::from(laravel::Error::msg(
                "No query results for model [App\\Models\\User] 42",
            ))),
            "retryable" => Err(StepError::retryable("busy", "Try later.", None)),
            "fail" => Ok(StepResult::fail("refused", "Refused.", None)?),
            _ => {
                let mut output = Map::new();
                output.insert("ok".to_owned(), json!(true));
                output.insert(
                    "subject".to_owned(),
                    context
                        .subject()
                        .map_or(Value::Null, |subject| json!(subject.reference().id)),
                );
                Ok(StepResult::complete("next", output))
            }
        }
    }
}

pub struct ReviewStep;

#[async_trait]
impl StepType for ReviewStep {
    fn key(&self) -> String {
        "acme.review".to_owned()
    }

    fn label(&self) -> String {
        "Review".to_owned()
    }

    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "reviewer": {"type": ["integer", "null"], "x-workflows-owner-specific": true},
                "after": {"type": "string", "format": "node-id"}
            }
        })
    }

    fn has_side_effects(&self) -> bool {
        false
    }

    fn supports_escalations(&self) -> bool {
        true
    }

    fn outcomes(&self, _config: &Map<String, Value>) -> Vec<Outcome> {
        vec![
            Outcome::of("approved", true),
            Outcome::of("rejected", true),
            Outcome::of("expired", true),
        ]
    }

    async fn handle(&self, _context: &StepContext) -> StepOutcome {
        Ok(StepResult::wait(
            WaitSpec::event("review.decided", Map::new()),
            Map::new(),
        ))
    }

    async fn resume(&self, _context: &StepContext, signal: &Signal) -> StepOutcome {
        let decision = signal
            .payload
            .get("decision")
            .and_then(Value::as_str)
            .unwrap_or("approved");
        Ok(StepResult::complete(decision, Map::new()))
    }
}

pub struct CreateTaskStep;

#[async_trait]
impl StepType for CreateTaskStep {
    fn key(&self) -> String {
        "acme.create_task".to_owned()
    }

    fn label(&self) -> String {
        "Create task".to_owned()
    }

    fn config_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["title"],
            "additionalProperties": false,
            "properties": {
                "title": {"type": "string", "maxLength": 200},
                "crash_after_effect": {"type": "boolean"},
                "fail_for_good": {"type": "boolean"}
            }
        })
    }

    fn has_side_effects(&self) -> bool {
        true
    }

    fn ability(&self) -> Option<String> {
        Some("createTask".to_owned())
    }

    async fn handle(&self, context: &StepContext) -> StepOutcome {
        TASK_CALLS.fetch_add(1, Ordering::SeqCst);
        let title = context
            .config()
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let key = context.idempotency_key().to_owned();
        let id = context
            .once("task", || async move {
                let task = create!(Task {
                    title: title,
                    workflow_key: Some(key)
                })
                .await?;
                Ok(json!(task.id))
            })
            .await?;
        if context.config().get("crash_after_effect") == Some(&Value::Bool(true)) && context.attempt() == 1 {
            return Err(StepError::from(laravel::Error::msg(
                "Worker died after the write in App\\Models\\Task.",
            )));
        }
        if context.config().get("fail_for_good") == Some(&Value::Bool(true)) {
            return Err(StepError::failed("downstream_refused", "The downstream refused."));
        }
        let mut output = Map::new();
        output.insert("task_id".to_owned(), id);
        Ok(StepResult::complete("next", output))
    }

    async fn simulate(&self, context: &StepContext) -> Option<StepOutcome> {
        let title = context
            .config()
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let mut output = Map::new();
        output.insert("task_id".to_owned(), Value::Null);
        Some(Ok(
            StepResult::complete("next", output).would_do(format!("Create task \"{title}\""), Map::new())
        ))
    }
}

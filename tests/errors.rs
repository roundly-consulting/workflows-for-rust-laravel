//! The error family: every variant's PHP code, HTTP status, context and translated message.

// The fixtures key users, companies and documents by integers: the string-key builds run
// `string_keys.rs` instead.
#![cfg(not(any(
    feature = "uuid-keys",
    feature = "ulid-keys",
    feature = "uuid-owner-keys",
    feature = "ulid-owner-keys",
    feature = "uuid-subject-keys",
    feature = "ulid-subject-keys"
)))]
// The test harness wants async test bodies, also where nothing is awaited.
#![allow(clippy::unused_async)]
// One row per error variant.
#![allow(clippy::too_many_lines)]

mod common;

use std::collections::BTreeMap;

use laravel::testing::prelude::*;
use workflows_for_rust_laravel::{DefinitionLookup, StepTypeProblem, WorkflowsError};

fn s(text: &str) -> String {
    text.to_owned()
}

#[laravel::test(app = common::create)]
async fn every_error_carries_its_code_status_and_message(app: Application) {
    let _ = &app;
    let cases: Vec<(WorkflowsError, &str, u16, &str)> = vec![
        (
            WorkflowsError::UnknownDefinition {
                key: s("flow"),
                lookup: DefinitionLookup::Any,
            },
            "unknown_definition",
            404,
            "flow",
        ),
        (
            WorkflowsError::UnknownDefinition {
                key: s("flow"),
                lookup: DefinitionLookup::Owned,
            },
            "unknown_definition",
            404,
            "flow",
        ),
        (
            WorkflowsError::UnknownDefinition {
                key: s("flow"),
                lookup: DefinitionLookup::AppWide,
            },
            "unknown_definition",
            404,
            "app-wide",
        ),
        (
            WorkflowsError::UnknownDefinition {
                key: s("wh_1"),
                lookup: DefinitionLookup::Endpoint,
            },
            "unknown_definition",
            404,
            "",
        ),
        (
            WorkflowsError::DefinitionKeyTaken {
                key: s("flow"),
                trashed: false,
            },
            "definition_key_taken",
            409,
            "flow",
        ),
        (
            WorkflowsError::DefinitionKeyTaken {
                key: s("flow"),
                trashed: true,
            },
            "definition_key_trashed",
            409,
            "flow",
        ),
        (
            WorkflowsError::DefinitionNotActive { key: s("flow") },
            "definition_not_active",
            409,
            "flow",
        ),
        (
            WorkflowsError::NothingToPublish { key: s("flow") },
            "nothing_to_publish",
            409,
            "flow",
        ),
        (
            WorkflowsError::NoVersion {
                key: s("flow"),
                number: None,
            },
            "no_version",
            404,
            "flow",
        ),
        (
            WorkflowsError::NoVersion {
                key: s("flow"),
                number: Some(3),
            },
            "no_version",
            404,
            "3",
        ),
        (WorkflowsError::InvalidGraph(Box::default()), "invalid_graph", 422, ""),
        (
            WorkflowsError::PublishedVersionImmutable { column: s("graph") },
            "published_version_immutable",
            409,
            "graph",
        ),
        (
            WorkflowsError::DraftConflict { key: s("flow") },
            "draft_conflict",
            409,
            "flow",
        ),
        (
            WorkflowsError::UnknownStepType {
                key: s("acme.nope"),
                suggestion: None,
                package: None,
            },
            "unknown_step_type",
            422,
            "acme.nope",
        ),
        (
            WorkflowsError::UnknownStepType {
                key: s("acme.spi"),
                suggestion: Some(s("acme.spy")),
                package: None,
            },
            "unknown_step_type",
            422,
            "acme.spy",
        ),
        (
            WorkflowsError::UnknownStepType {
                key: s("approval"),
                suggestion: None,
                package: Some(s("approvals-for-rust-laravel")),
            },
            "unknown_step_type",
            422,
            "approvals-for-rust-laravel",
        ),
        (
            WorkflowsError::DuplicateStepType { key: s("acme.spy") },
            "duplicate_step_type",
            500,
            "acme.spy",
        ),
        (
            WorkflowsError::InvalidStepType {
                key: s("Bad"),
                problem: StepTypeProblem::Key,
            },
            "invalid_step_key",
            500,
            "Bad",
        ),
        (
            WorkflowsError::InvalidStepType {
                key: s("acme.x"),
                problem: StepTypeProblem::Keyword {
                    keyword: s("if"),
                    path: s("/a"),
                },
            },
            "unsupported_schema_keyword",
            500,
            "if",
        ),
        (
            WorkflowsError::InvalidStepType {
                key: s("acme.x"),
                problem: StepTypeProblem::Pattern { path: s("/a") },
            },
            "invalid_schema_pattern",
            500,
            "/a",
        ),
        (
            WorkflowsError::UnknownSubjectType {
                key: s("docs"),
                suggestion: Some(s("document")),
            },
            "unknown_subject_type",
            422,
            "document",
        ),
        (
            WorkflowsError::UnknownSubjectType {
                key: s("nope"),
                suggestion: None,
            },
            "unknown_subject_type",
            422,
            "nope",
        ),
        (
            WorkflowsError::UnregisteredSubjectModel { model: s("invoice") },
            "unregistered_subject_model",
            422,
            "invoice",
        ),
        (
            WorkflowsError::SubjectTypeMismatch {
                expected: s("document"),
                given: s("company"),
            },
            "subject_type_mismatch",
            422,
            "company",
        ),
        (WorkflowsError::SubjectOwnerMismatch, "subject_owner_mismatch", 404, ""),
        (
            WorkflowsError::TriggerMismatch {
                key: s("flow"),
                trigger: s("event"),
                path: s("start"),
            },
            "trigger_mismatch",
            409,
            "flow",
        ),
        (
            WorkflowsError::InvalidTriggerInput {
                errors: BTreeMap::from([(s("title"), vec![s("The title field is required.")])]),
            },
            "invalid_trigger_input",
            422,
            "",
        ),
        (
            WorkflowsError::MissingIdempotencyKey,
            "missing_idempotency_key",
            422,
            "",
        ),
        (
            WorkflowsError::MissingTriggeringUser { key: s("flow") },
            "missing_triggering_user",
            422,
            "flow",
        ),
        (
            WorkflowsError::InstanceNotRetryable {
                status: Some(s("completed")),
            },
            "instance_not_retryable",
            409,
            "completed",
        ),
        (
            WorkflowsError::InstanceNotRetryable { status: None },
            "instance_not_retryable",
            409,
            "",
        ),
        (
            WorkflowsError::InstanceNotCancellable { status: s("completed") },
            "instance_not_cancellable",
            409,
            "completed",
        ),
        (
            WorkflowsError::InvalidTemplate { reason: s("no graph") },
            "invalid_template",
            422,
            "no graph",
        ),
        (WorkflowsError::InvalidDiff, "invalid_diff", 422, ""),
        (
            WorkflowsError::BusinessCalendarNeverOpen { days: 14 },
            "calendar_never_open",
            422,
            "14",
        ),
        (
            WorkflowsError::UnknownCalendar {
                calendar: s("ofice"),
                suggestion: Some(s("office")),
            },
            "unknown_calendar",
            422,
            "office",
        ),
        (
            WorkflowsError::UnknownCalendar {
                calendar: s("nope"),
                suggestion: None,
            },
            "unknown_calendar",
            422,
            "nope",
        ),
        (
            WorkflowsError::StepAuthorizationDenied {
                reason: None,
                ability: None,
                node: s("task"),
            },
            "authorization_denied",
            403,
            "",
        ),
        (
            WorkflowsError::StepAuthorizationDenied {
                reason: Some(s("Not yours.")),
                ability: Some(s("update")),
                node: s("task"),
            },
            "authorization_denied",
            403,
            "",
        ),
        (
            WorkflowsError::StepAuthorizationDenied {
                reason: None,
                ability: Some(s("update")),
                node: s("task"),
            },
            "authorization_denied",
            403,
            "",
        ),
        (
            WorkflowsError::InvalidDefinitionKey { key: s("Bad Key") },
            "invalid_definition_key",
            422,
            "Bad Key",
        ),
        (
            WorkflowsError::DefinitionNeedsSubject { key: s("flow") },
            "definition_needs_subject",
            422,
            "flow",
        ),
        (
            WorkflowsError::InvalidEventKey { key: s("Bad") },
            "invalid_event_key",
            422,
            "Bad",
        ),
        (WorkflowsError::EndpointOwnerMismatch, "owner_mismatch", 404, ""),
        (WorkflowsError::OwnerPaused { key: s("flow") }, "owner_paused", 423, ""),
        (
            WorkflowsError::InvalidFailureDetails { path: Some(s("a.b")) },
            "invalid_failure_details",
            500,
            "a.b",
        ),
        (
            WorkflowsError::InvalidFailureDetails { path: None },
            "invalid_failure_details",
            500,
            "",
        ),
        (
            WorkflowsError::InvalidConfiguration(s("WORKFLOWS_X")),
            "invalid_configuration",
            500,
            "WORKFLOWS_X",
        ),
        (
            WorkflowsError::InvalidUsage(s("Not like this.")),
            "invalid_usage",
            500,
            "Not like this.",
        ),
        (
            WorkflowsError::Framework(laravel::Error::msg("boom")),
            "framework",
            500,
            "boom",
        ),
    ];
    for (error, code, status, needle) in cases {
        let message = error.to_string();
        assert_eq!(error.code(), code, "{error:?}");
        assert_eq!(error.status(), status, "{error:?}");
        assert!(!message.is_empty(), "{error:?}");
        assert!(!message.contains("workflows::"), "{error:?}: {message}");
        assert!(message.contains(needle), "{error:?}: {message} lacks {needle}");
        assert_eq!(error.context()["code"], code);
        let lifted = WorkflowsError::lift(laravel::Error::from(error.clone()));
        assert_eq!(lifted.code(), code);
    }
    let input = WorkflowsError::InvalidTriggerInput {
        errors: BTreeMap::new(),
    };
    assert!(input.field_errors().is_some());
    assert!(input.validation_report().is_none());
    let graph = WorkflowsError::InvalidGraph(Box::default());
    assert!(graph.validation_report().is_some());
    assert!(graph.field_errors().is_none());
    assert_eq!(
        WorkflowsError::UnknownDefinition {
            key: s("flow"),
            lookup: DefinitionLookup::Any
        }
        .context()
        .get("key"),
        Some(&s("flow"))
    );
    assert_eq!(
        WorkflowsError::UnknownDefinition {
            key: s("wh"),
            lookup: DefinitionLookup::Endpoint
        }
        .context()
        .get("key"),
        None
    );
    assert_eq!(
        WorkflowsError::StepAuthorizationDenied {
            reason: None,
            ability: None,
            node: s("task")
        }
        .context()
        .get("node"),
        Some(&s("task"))
    );
    assert_eq!(WorkflowsError::lift(laravel::Error::msg("other")).code(), "framework");
}

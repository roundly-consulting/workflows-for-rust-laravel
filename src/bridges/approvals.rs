//! The approvals bridge (`approvals` feature, the PHP `Bridges\Approvals`): the `approval` step
//! opens approval rounds (flat, staged or a preset), waits for their resolution, expires,
//! cancels and reassigns them; resolved rounds signal their waiting step.

use std::sync::Arc;

use approvals_for_rust_laravel::data::{
    Close, OpenRequest, OpenStagedRequest, OpenWorkflowRequest, ReplaceStageApprovers, StageDefinition,
};
use approvals_for_rust_laravel::events::ApprovalRequestResolved;
use approvals_for_rust_laravel::{ApprovalRequest, ApprovalRule, ApprovalStatus, ApprovalsError, approvals};
use laravel::event::Event;
use laravel::model::update;
use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value, json};

use crate::config::WorkflowsConfig;
use crate::data::{PartyReference, Signal, ValidationError};
use crate::engine::StepFailure;
use crate::enums::{SignalKind, ValidationCode, WaitStatus};
use crate::failure::FailureCode;
use crate::models::{StepRun, WorkflowWait};
use crate::steps::{
    Outcome, StepCatalogue, StepContext, StepError, StepOutcome, StepResult, StepType, ValidationScope, WaitSpec,
};
use crate::time::{Duration, Timestamp, iso};

const PREFIX: &str = "@approvals.request.";

/// A replacement round: who it names and the round it replaces.
struct Replace {
    parties: Vec<PartyReference>,
    from: ApprovalRequest,
}

fn missing(code: FailureCode) -> StepError {
    StepError::because(code, &[])
}

fn subject(context: &StepContext) -> Result<ModelRef, StepError> {
    context
        .subject()
        .map(|subject| subject.reference())
        .ok_or_else(|| missing(FailureCode::SubjectMissing))
}

fn party_key(party: &Value) -> Option<String> {
    PartyReference::from_value(party).map(|reference| reference.identity())
}

fn closed(error: ApprovalsError) -> StepError {
    match error {
        ApprovalsError::ClosedRequest { .. } => {
            StepError::failed(FailureCode::ApprovalClosed.as_str(), error.to_string())
        }
        other => StepError::from(laravel::Error::from(other)),
    }
}

fn rule_of(config: &Map<String, Value>) -> ApprovalRule {
    config
        .get("rule")
        .and_then(Value::as_str)
        .and_then(ApprovalRule::from_value)
        .unwrap_or(ApprovalRule::Any)
}

fn capped(config: &Map<String, Value>, key: &str, count: usize) -> Option<i64> {
    config
        .get(key)
        .and_then(Value::as_i64)
        .map(|value| value.min(i64::try_from(count).unwrap_or(i64::MAX)))
}

/// The `approval` step (the PHP `ApprovalStep`).
#[derive(Debug, Clone, Copy, Default)]
pub struct ApprovalStep;

impl ApprovalStep {
    async fn approvers(
        parties: Option<&Value>,
        exclude: Option<&Value>,
        scope: &ValidationScope,
        path: &str,
    ) -> Vec<ValidationError> {
        let errors = crate::conditions::validate_parties(parties, scope, path).await;
        let (Some(Value::Array(parties)), Some(Value::Array(exclude))) = (parties, exclude) else {
            return errors;
        };
        if !errors.is_empty() || parties.is_empty() {
            return errors;
        }
        let excluded: Vec<String> = exclude.iter().filter_map(party_key).collect();
        if parties
            .iter()
            .any(|party| party_key(party).is_none_or(|key| !excluded.contains(&key)))
        {
            return Vec::new();
        }
        vec![ValidationError::make(
            ValidationCode::ApproversExcluded,
            scope.node_id(),
            None,
            Some(path),
            Map::new(),
        )]
    }

    async fn excluded(context: &StepContext, config: &Map<String, Value>) -> Result<Vec<ModelRef>, StepError> {
        let parties = PartyReference::list(config.get("exclude"));
        if parties.is_empty() {
            return Ok(Vec::new());
        }
        crate::steps::resolve_parties(&parties, context.scope(), false).await
    }

    async fn resolve(
        context: &StepContext,
        parties: &[PartyReference],
        excluded: &[ModelRef],
    ) -> Result<Vec<ModelRef>, StepError> {
        let out: Vec<String> = excluded
            .iter()
            .map(|party| format!("{}:{}", party.kind, party.id))
            .collect();
        let approvers: Vec<ModelRef> = context
            .parties(parties)
            .await?
            .into_iter()
            .filter(|approver| !out.contains(&format!("{}:{}", approver.kind, approver.id)))
            .collect();
        if approvers.is_empty() {
            return Err(missing(FailureCode::NoApprovers));
        }
        Ok(approvers)
    }

    async fn stages(
        context: &StepContext,
        config: &Map<String, Value>,
        replace: Option<&Replace>,
        excluded: &[ModelRef],
    ) -> Result<Vec<StageDefinition>, StepError> {
        let configured = crate::php::list(config.get("stages"));
        let mut start = 0;
        if let Some(replace) = replace {
            let stages = replace.from.stages().await.map_err(closed)?;
            start = stages
                .iter()
                .filter(|stage| stage.status == ApprovalStatus::Approved)
                .count();
        }
        let mut stages = Vec::new();
        for (index, stage) in configured.iter().skip(start).enumerate() {
            let Some(stage) = stage.as_object() else {
                continue;
            };
            let parties = match replace {
                Some(replace) if index == 0 => replace.parties.clone(),
                _ => PartyReference::list(stage.get("approvers")),
            };
            let approvers = Self::resolve(context, &parties, excluded).await?;
            let mut definition = StageDefinition::new(approvers.clone());
            definition.rule = rule_of(stage);
            definition.quorum = capped(stage, "quorum", approvers.len());
            definition.required_approvers = capped(stage, "required", approvers.len());
            definition.name = stage.get("name").and_then(Value::as_str).map(str::to_owned);
            stages.push(definition);
        }
        if stages.is_empty() {
            return Err(missing(FailureCode::NoApprovers));
        }
        Ok(stages)
    }

    async fn open(
        context: &StepContext,
        subject: &ModelRef,
        config: &Map<String, Value>,
        expires_at: Option<Timestamp>,
        replace: Option<Replace>,
    ) -> Result<ApprovalRequest, StepError> {
        let api = approvals().await?;
        let excluded = Self::excluded(context, config).await?;
        if config.get("stages").is_some_and(Value::is_array)
            || replace.as_ref().is_some_and(|replace| replace.from.staged)
        {
            let mut input = OpenStagedRequest::new(
                subject.clone(),
                Self::stages(context, config, replace.as_ref(), &excluded).await?,
            );
            if config.get("continue_on_rejection") == Some(&Value::Bool(true)) {
                input.reject_on_stage_rejection = false;
            }
            input.expires_at = expires_at;
            input.excluded = excluded;
            return api.open_staged_request(input).await.map_err(closed);
        }
        if let Some(preset) = config.get("preset").and_then(Value::as_str)
            && replace.is_none()
        {
            let mut input = OpenWorkflowRequest::new(subject.clone(), preset);
            for parties in crate::php::list(config.get("approvers")) {
                input
                    .approvers
                    .push(Self::resolve(context, &PartyReference::list(Some(&parties)), &excluded).await?);
            }
            input.expires_at = expires_at;
            input.excluded = excluded;
            return api.open_workflow_request(input).await.map_err(closed);
        }
        let parties = match &replace {
            Some(replace) => replace.parties.clone(),
            None => PartyReference::list(config.get("approvers")),
        };
        let approvers = Self::resolve(context, &parties, &excluded).await?;
        let mut input = OpenRequest::new(subject.clone());
        input.rule = rule_of(config);
        input.quorum = capped(config, "quorum", approvers.len());
        input.approvers = approvers;
        input.expires_at = expires_at;
        input.excluded = excluded;
        api.open_request(input).await.map_err(closed)
    }

    fn spec(id: i64, expires_at: Option<Timestamp>) -> WaitSpec {
        let spec = WaitSpec::event(format!("{PREFIX}{id}"), Map::new());
        match expires_at {
            Some(at) => spec.also_at(WorkflowsConfig::current().approval_expiry_grace.after(at)),
            None => spec,
        }
    }

    async fn expiry(context: &StepContext, config: &Map<String, Value>) -> Result<Option<Timestamp>, StepError> {
        let Some(duration) = config.get("expires_in").and_then(Duration::parse) else {
            return Ok(None);
        };
        Ok(Some(
            crate::calendars::add_duration(
                &duration,
                context.now(),
                context.timezone(),
                context.default_calendar(),
                context.owner(),
            )
            .await?,
        ))
    }

    fn expires_at(context: &StepContext) -> Option<Timestamp> {
        context
            .step_run()
            .output_map()
            .get("expires_at")
            .and_then(Value::as_str)
            .and_then(crate::time::parse)
    }

    fn request_id(context: &StepContext, signal: Option<&Signal>) -> Option<i64> {
        if let Some(signal) = signal
            && signal.kind == SignalKind::Event
            && let Some(id) = signal.key.as_deref().and_then(|key| key.strip_prefix(PREFIX))
        {
            return crate::subjects::int_key(id);
        }
        id_of(context.step_run().output_map().get("request_id"))
    }

    async fn request(id: Option<i64>) -> Result<Option<ApprovalRequest>, StepError> {
        let Some(id) = id else {
            return Ok(None);
        };
        // A trashed round is gone, as PHP's `SoftDeletes` scope reads it.
        Ok(ApprovalRequest::query()
            .filter(ApprovalRequest::id.eq(id))
            .filter(ApprovalRequest::kept())
            .first()
            .await?)
    }

    async fn close(subject: &ModelRef, request: &ApprovalRequest, outcome: ApprovalStatus) -> Result<(), StepError> {
        let mut input = Close::new(subject.clone()).outcome(outcome);
        input.request = Some(request.id);
        approvals().await?.close(input).await.map_err(closed)?;
        Ok(())
    }
}

fn id_of(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(number) => number.as_i64(),
        Value::String(text) => crate::subjects::int_key(text),
        _ => None,
    }
}

#[async_trait]
impl StepType for ApprovalStep {
    fn key(&self) -> String {
        "approval".to_owned()
    }

    fn label(&self) -> String {
        crate::messages::get("steps.types.approval.label", &[])
    }

    fn description(&self) -> Option<String> {
        let line = crate::messages::get("steps.types.approval.description", &[]);
        (!line.starts_with("workflows::")).then_some(line)
    }

    fn category(&self) -> String {
        "approvals".to_owned()
    }

    fn has_side_effects(&self) -> bool {
        true
    }

    fn supports_escalations(&self) -> bool {
        true
    }

    fn supports_reassign(&self) -> bool {
        true
    }

    fn config_schema(&self) -> Value {
        let rule = json!({"enum": ["unanimous", "quorum", "any", "weighted"]});
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "stages": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 20,
                    "items": {
                        "type": "object",
                        "required": ["approvers"],
                        "additionalProperties": false,
                        "properties": {
                            "name": {"type": "string", "maxLength": 100},
                            "approvers": {"$ref": "#/$defs/parties"},
                            "rule": rule,
                            "quorum": {"type": "integer", "minimum": 1},
                            "required": {"type": "integer", "minimum": 1}
                        }
                    }
                },
                "approvers": {
                    "type": "array",
                    "minItems": 1,
                    "items": {"anyOf": [{"$ref": "#/$defs/party"}, {"$ref": "#/$defs/parties"}]}
                },
                "rule": rule,
                "quorum": {"type": "integer", "minimum": 1},
                "preset": {"type": "string", "minLength": 1, "maxLength": 100},
                "expires_in": {"$ref": "#/$defs/duration"},
                "continue_on_rejection": {"type": "boolean"},
                "exclude": {"$ref": "#/$defs/parties"}
            }
        })
    }

    fn outcomes(&self, _config: &Map<String, Value>) -> Vec<Outcome> {
        vec![
            Outcome::of("approved", true),
            Outcome::of("rejected", true),
            Outcome::of("expired", true),
            Outcome::of("cancelled", false),
        ]
    }

    async fn validate_config(&self, config: &Map<String, Value>, scope: &ValidationScope) -> Vec<ValidationError> {
        let node = scope.node_id();
        let has = |key: &str| config.get(key).is_some_and(|value| !value.is_null());
        let modes = [has("stages"), has("preset"), has("approvers") && !has("preset")]
            .iter()
            .filter(|mode| **mode)
            .count();
        if modes != 1 {
            let mut params = Map::new();
            params.insert("keyword".to_owned(), json!("oneOf"));
            params.insert("expected".to_owned(), json!("stages | approvers | preset"));
            return vec![ValidationError::make(
                ValidationCode::InvalidConfig,
                node,
                None,
                None,
                params,
            )];
        }
        let exclude = config.get("exclude").filter(|value| !value.is_null());
        let mut errors = match exclude {
            Some(exclude) => crate::conditions::validate_parties(Some(exclude), scope, "/exclude").await,
            None => Vec::new(),
        };
        if let Some(Value::Array(stages)) = config.get("stages") {
            for (index, stage) in stages.iter().enumerate() {
                errors.extend(
                    Self::approvers(
                        stage.get("approvers"),
                        exclude,
                        scope,
                        &format!("/stages/{index}/approvers"),
                    )
                    .await,
                );
            }
            return errors;
        }
        if has("preset") {
            for (index, parties) in crate::php::list(config.get("approvers")).iter().enumerate() {
                errors.extend(Self::approvers(Some(parties), exclude, scope, &format!("/approvers/{index}")).await);
            }
            return errors;
        }
        errors.extend(Self::approvers(config.get("approvers"), exclude, scope, "/approvers").await);
        errors
    }

    async fn handle(&self, context: &StepContext) -> StepOutcome {
        let subject = subject(context)?;
        let config = context.config().clone();
        let expires_at = Self::expiry(context, &config).await?;
        let id = context
            .once("round", || async {
                Ok(json!(
                    Self::open(context, &subject, &config, expires_at, None).await?.id
                ))
            })
            .await?;
        let id = id_of(Some(&id)).ok_or_else(|| missing(FailureCode::ApprovalMissing))?;
        let mut output = Map::new();
        output.insert("request_id".to_owned(), json!(id));
        output.insert(
            "expires_at".to_owned(),
            expires_at.map_or(Value::Null, |at| json!(iso(at))),
        );
        output.insert("rounds".to_owned(), json!([id]));
        Ok(StepResult::wait(Self::spec(id, expires_at).probe(), output))
    }

    async fn resume(&self, context: &StepContext, signal: &Signal) -> StepOutcome {
        let Some(mut request) = Self::request(Self::request_id(context, Some(signal))).await? else {
            return Err(missing(FailureCode::ApprovalMissing));
        };
        if request.status == ApprovalStatus::Pending {
            if !request.is_overdue() {
                return Ok(StepResult::wait(
                    Self::spec(request.id, Self::expires_at(context)),
                    Map::new(),
                ));
            }
            Self::close(&subject(context)?, &request, ApprovalStatus::Expired).await?;
            request = Self::request(Some(request.id))
                .await?
                .ok_or_else(|| missing(FailureCode::ApprovalMissing))?;
        }
        let mut output = Map::new();
        output.insert("request_id".to_owned(), json!(request.id));
        let outcome = match request.status {
            ApprovalStatus::Approved => "approved",
            ApprovalStatus::Rejected => "rejected",
            ApprovalStatus::Expired => "expired",
            _ if context.graph().edge_for(&context.node().id, "cancelled").is_some() => "cancelled",
            _ => return Err(missing(FailureCode::ApprovalCancelled)),
        };
        Ok(StepResult::complete(outcome, output))
    }

    async fn simulate(&self, _context: &StepContext) -> Option<StepOutcome> {
        None
    }

    async fn cancel(&self, context: &StepContext) -> laravel::Result<()> {
        let id = match id_of(context.step_run().output_map().get("request_id")) {
            Some(id) => Some(id),
            None => id_of(Some(&context.recall("round").await?)),
        };
        if let Some(request) = Self::request(id).await.map_err(step_error)?
            && request.status == ApprovalStatus::Pending
        {
            Self::close(
                &subject(context).map_err(step_error)?,
                &request,
                ApprovalStatus::Cancelled,
            )
            .await
            .map_err(step_error)?;
        }
        Ok(())
    }

    async fn reassign(&self, context: &StepContext, to: &[PartyReference]) -> Option<StepOutcome> {
        Some(reassign(context, to).await.map(|()| StepResult::next())).filter(std::result::Result::is_err)
    }
}

#[allow(clippy::needless_pass_by_value)] // a `map_err` callback
fn step_error(error: StepError) -> laravel::Error {
    laravel::Error::msg(error.to_string())
}

/// PHP `ApprovalStep::reassign`: a named stage gets new approvers in place; otherwise the round
/// is cancelled and a new one opened, and the step waits on it too.
async fn reassign(context: &StepContext, to: &[PartyReference]) -> Result<(), StepError> {
    let run = context.step_run();
    let output = run.output_map();
    let Some(old) = ApprovalStep::request(id_of(output.get("request_id"))).await? else {
        return Ok(());
    };
    if old.status != ApprovalStatus::Pending {
        return Ok(());
    }
    let subject = subject(context)?;
    let stage = if old.staged {
        old.current_stage().await.map_err(closed)?
    } else {
        None
    };
    if let Some(stage) = stage
        && let Some(name) = stage.name.clone().filter(|name| !name.is_empty())
    {
        let config = context.config().clone();
        let excluded = ApprovalStep::excluded(context, &config).await?;
        let key = format!("replace:{}:{}", old.id, stage.id);
        context
            .once(&key, || async {
                let approvers = ApprovalStep::resolve(context, to, &excluded).await?;
                let mut input = ReplaceStageApprovers::new(subject.clone(), name, approvers);
                input.request = Some(old.id);
                approvals()
                    .await?
                    .replace_stage_approvers(input)
                    .await
                    .map_err(closed)?;
                Ok(Value::Bool(true))
            })
            .await?;
        return Ok(());
    }
    let expires_at = ApprovalStep::expires_at(context);
    let config = context.config().clone();
    let new = context
        .once(&format!("reassign:{}", old.id), || async {
            update!(WorkflowWait::query()
                .filter(WorkflowWait::step_run_id.eq(run.id))
                .filter(WorkflowWait::status.is_in([WaitStatus::Pending, WaitStatus::Claimed])) {
                status: WaitStatus::Cancelled,
            })
            .await?;
            ApprovalStep::close(&subject, &old, ApprovalStatus::Cancelled).await?;
            let replace = Replace {
                parties: to.to_vec(),
                from: old.clone(),
            };
            Ok(json!(
                ApprovalStep::open(context, &subject, &config, expires_at, Some(replace))
                    .await?
                    .id
            ))
        })
        .await?;
    let Some(new) = id_of(Some(&new)) else {
        return Ok(());
    };
    let key = format!("{PREFIX}{new}");
    let waiting = WorkflowWait::query()
        .filter(WorkflowWait::step_run_id.eq(run.id))
        .filter(WorkflowWait::event_key.eq(key))
        .exists()
        .await?;
    if !waiting {
        crate::engine::waits::create(
            context.instance(),
            run,
            &ApprovalStep::spec(new, expires_at),
            context.timezone(),
            context.default_calendar(),
            context.owner(),
        )
        .await?;
    }
    let mut rounds = crate::php::list(output.get("rounds"));
    rounds.push(json!(new));
    let mut updated = output;
    updated.insert("request_id".to_owned(), json!(new));
    updated.insert("rounds".to_owned(), Value::Array(rounds));
    update!(StepRun::query().filter(StepRun::id.eq(run.id)) { output: Some(Value::Object(updated)) }).await?;
    Ok(())
}

/// Signals the step waiting on a resolved round (the PHP `SignalResolvedApproval`). After the
/// decider's commit only (`ApprovalRequestResolved` dispatches inside it), so it never locks an
/// instance from inside that transaction and a failure never rolls the decision back.
async fn signal(event: Event<ApprovalRequestResolved>) -> laravel::Result<()> {
    let key = format!("{PREFIX}{}", event.request.id);
    laravel::db::after_commit(move || async move {
        if let Err(error) = crate::engine::signals::send(&key, None, Map::new(), None, true).await {
            laravel::report(error);
        }
        Ok(())
    })
    .await
}

fn failures(error: &laravel::Error) -> Option<StepFailure> {
    let error = error.downcast_ref::<ApprovalsError>()?;
    let message = error.to_string();
    match error {
        ApprovalsError::UnknownWorkflow(_) => Some(StepFailure::permanent(
            FailureCode::UnknownApprovalPreset.as_str(),
            message,
            None,
        )),
        ApprovalsError::ForeignSubject { .. }
        | ApprovalsError::MoreRequiredThanNamed { .. }
        | ApprovalsError::NeedsNoApprovals(_)
        | ApprovalsError::ThresholdBelowOne(_)
        | ApprovalsError::UnreachableThreshold { .. }
        | ApprovalsError::NoReplacementApprovers
        | ApprovalsError::NoRound(_)
        | ApprovalsError::NotStaged(_)
        | ApprovalsError::Staged(_)
        | ApprovalsError::AlreadyDecidedRound { .. }
        | ApprovalsError::ReplacementSettlesRound(_)
        | ApprovalsError::ExcludedApprover(_)
        | ApprovalsError::FingerprintTooLong { .. }
        | ApprovalsError::UnknownStage { .. }
        | ApprovalsError::StageNotOpen { .. }
        | ApprovalsError::AlreadyDecidedStage { .. }
        | ApprovalsError::ReplacementSettlesStage { .. }
        | ApprovalsError::UnsupportedKey(_) => Some(StepFailure::permanent(
            FailureCode::InvalidApprovalRequest.as_str(),
            message,
            None,
        )),
        _ => None,
    }
}

/// Registers the step, the signal listener and the error mapping.
pub(crate) fn register(
    app: &mut laravel::container::Registrar,
    catalogue: &StepCatalogue,
    mappers: &crate::engine::ExceptionMappers,
) {
    if let Err(error) = catalogue.register_builtin(Arc::new(ApprovalStep)) {
        catalogue.record(error);
    }
    app.events().listen(signal);
    mappers.register(Arc::new(failures));
}

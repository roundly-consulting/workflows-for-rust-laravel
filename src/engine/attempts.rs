//! Running one attempt of a step (the PHP `Attempts`).

// A step's result and failure are big by nature (output, details); they live briefly on the
// stack of one attempt, so boxing them buys nothing.
#![allow(clippy::result_large_err, clippy::large_enum_variant)]

use std::sync::Arc;

use laravel::db;
use laravel::model::update;
use serde_json::{Map, Value};

use super::{StepFailure, runtime};
use crate::data::Signal;
use crate::error::Result;
use crate::failure::FailureCode;
use crate::models::{StepRun, WorkflowInstance};
use crate::steps::{StepContext, StepError, StepResult, StepType, catalogue};
use crate::subjects::{same, subjects};

/// What an attempt produced: a result now, or a transactional step to run inside the
/// recording transaction.
pub(crate) enum Outcome {
    Done(std::result::Result<StepResult, StepFailure>),
    Deferred {
        step: Arc<dyn StepType>,
        context: Box<StepContext>,
        signal: Option<Signal>,
    },
}

impl Outcome {
    fn failed(failure: StepFailure) -> Self {
        Self::Done(Err(failure))
    }

    /// Runs a deferred step (inside the caller's transaction, in a savepoint).
    pub(crate) async fn resolve(self) -> std::result::Result<StepResult, StepFailure> {
        match self {
            Self::Done(result) => result,
            Self::Deferred { step, context, signal } => transactional(step, &context, signal.as_ref()).await,
        }
    }
}

async fn record_input(run: &mut StepRun, signal: Option<&Signal>, input: Map<String, Value>) -> Result<()> {
    if signal.is_some() {
        return Ok(());
    }
    update!(run {
        input: Some(crate::failure::php_value(Value::Object(input)))
    })
    .await?;
    Ok(())
}

/// Runs the attempt `run` of `instance` (resuming with `signal`).
pub(crate) async fn run(instance: &WorkflowInstance, run: &mut StepRun, signal: Option<&Signal>) -> Result<Outcome> {
    let Some(version) = runtime::version(instance).await? else {
        record_input(run, signal, crate::steps::unresolved(None)).await?;
        return Ok(Outcome::failed(StepFailure::because(FailureCode::VersionMissing, &[])));
    };
    let graph = Arc::new(version.parsed_graph());
    let node = graph.node(&run.node_id).cloned();
    let catalogue = catalogue().await;
    let step = node.as_ref().and_then(|node| catalogue.find(&node.kind));
    let (Some(node), Some(step)) = (node.clone(), step) else {
        record_input(run, signal, crate::steps::unresolved(node.as_ref())).await?;
        let package = match &node {
            Some(node) => catalogue.missing_adapter(&node.kind).await,
            None => None,
        };
        let failure = if let Some(package) = package {
            StepFailure::because(FailureCode::AdapterMissing, &[("package", package)])
        } else {
            let kind = node
                .as_ref()
                .map_or_else(|| run.node_type.clone(), |node| node.kind.clone());
            StepFailure::because(FailureCode::UnknownStepType, &[("type", kind)])
        };
        return Ok(Outcome::failed(failure));
    };
    let owner = runtime::owner(instance).await?;
    let mut subject = None;
    if instance.subject_type.is_some() {
        subject = runtime::subject(instance).await?;
        let Some(found) = &subject else {
            record_input(run, signal, crate::steps::unresolved(Some(&node))).await?;
            return Ok(Outcome::failed(StepFailure::because(FailureCode::SubjectMissing, &[])));
        };
        if instance.owner_type.is_some() && !same(owner.as_ref(), subjects().await.owner_of(found).await?.as_ref()) {
            record_input(run, signal, crate::steps::unresolved(Some(&node))).await?;
            return Ok(Outcome::failed(StepFailure::because(FailureCode::OwnerMismatch, &[])));
        }
    }
    let context = runtime::context(
        instance,
        run,
        &version,
        Arc::clone(&graph),
        &node,
        subject.clone(),
        owner,
        signal.cloned(),
    )
    .await?;
    record_input(run, signal, context.resolved_config().await?).await?;
    if step.has_side_effects() {
        let ability = step.ability_for(&context).await;
        let checked = crate::steps::authorize(
            context.actor(),
            ability.as_deref(),
            subject.as_ref(),
            &node,
            instance,
            Vec::new(),
        )
        .await;
        if let Err(error) = checked {
            return Ok(Outcome::failed(super::map(StepError::from(error)).await));
        }
    }
    if step.transactional() {
        return Ok(Outcome::Deferred {
            step,
            context: Box::new(context),
            signal: signal.cloned(),
        });
    }
    Ok(Outcome::Done(invoke(step.as_ref(), &context, signal).await))
}

/// Calls `handle`, or `resume` with a signal, mapping errors to failures.
pub(crate) async fn invoke(
    step: &dyn StepType,
    context: &StepContext,
    signal: Option<&Signal>,
) -> std::result::Result<StepResult, StepFailure> {
    let outcome = match signal {
        None => step.handle(context).await,
        Some(signal) => step.resume(context, signal).await,
    };
    match outcome {
        Ok(result) => Ok(result),
        Err(error) => Err(super::map(error).await),
    }
}

async fn transactional(
    step: Arc<dyn StepType>,
    context: &StepContext,
    signal: Option<&Signal>,
) -> std::result::Result<StepResult, StepFailure> {
    let mut failed: Option<StepError> = None;
    let result = db::transaction(async |_| {
        let outcome = match signal {
            None => step.handle(context).await,
            Some(signal) => step.resume(context, signal).await,
        };
        match outcome {
            Ok(result) => Ok(result),
            Err(error) => {
                failed = Some(error);
                // Rolls the savepoint back; the step's own error is kept above.
                Err(laravel::Error::msg("workflows: transactional step failed"))
            }
        }
    })
    .await;
    match (result, failed) {
        (Ok(result), _) => Ok(result),
        (Err(_), Some(error)) => Err(super::map(error).await),
        (Err(error), None) => Err(super::map(StepError::Other(error)).await),
    }
}

use laravel::db;
use laravel::model::{create, update};
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value, json};

use crate::data::{StartData, StartResult};
use crate::engine::advancer::{self, After};
use crate::engine::{definitions, runtime};
use crate::enums::{ActorMode, InstanceStatus, StepRunStatus, TriggerType};
use crate::error::{Result, WorkflowsError};
use crate::events::{InstanceFailed, InstanceStarted, instance_ref};
use crate::failure::FailureCode;
use crate::models::{StepRun, WorkflowDefinition, WorkflowIdempotencyKey, WorkflowInstance, WorkflowVersion};
use crate::subjects::{HostModel, subjects};
use crate::values::ValueScope;

const MAX_ATTEMPTS: u32 = 3;

/// Starts an instance of a definition.
#[derive(Debug, Clone, Copy, Default)]
pub struct StartInstance;

impl StartInstance {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Starts `data.key` (the owner's own definition, else the app-wide one).
    ///
    /// # Errors
    ///
    /// The definition is unknown or inactive, the trigger, subject or owner doesn't match, the
    /// input doesn't validate, the owner is paused, or a query fails.
    pub async fn execute(&self, data: StartData) -> Result<StartResult> {
        let definition = definitions::find(&data.key, data.owner.as_ref(), false).await?;
        let definition_owner = definition.owner();
        let instance_owner = match (&definition_owner, &data.subject) {
            (Some(owner), _) => Some(owner.clone()),
            (None, Some(subject)) => subjects().await.owner_of(subject).await?,
            (None, None) => None,
        };
        if crate::contracts::is_paused(instance_owner.as_ref()).await {
            return Err(WorkflowsError::OwnerPaused {
                key: definition.key.clone(),
            });
        }
        let mut out = None;
        let work = async {
            out = Some(
                Box::pin(start(
                    definition,
                    &data,
                    definition_owner.as_ref(),
                    instance_owner.as_ref(),
                ))
                .await,
            );
            Ok(())
        };
        crate::contracts::owner_context()
            .await
            .run(instance_owner.as_ref(), Box::pin(work))
            .await?;
        out.unwrap_or_else(|| Err(WorkflowsError::usage("the owner context did not run the start")))
    }
}

pub(crate) fn assert_key(role: &str, reference: Option<&ModelRef>) -> Result<()> {
    let Some(reference) = reference else {
        return Ok(());
    };
    if crate::subjects::bigint(reference).is_some() {
        return Ok(());
    }
    let key = if role == "user" {
        "workflows.key_type".to_owned()
    } else {
        format!("workflows.{role}_key_type")
    };
    Err(WorkflowsError::InvalidConfiguration(format!(
        "The {model} key does not match configuration value [{key}] (bigint). Set [{key}] to the key type of {model}.",
        model = reference.kind
    )))
}

#[allow(clippy::too_many_lines)]
async fn start(
    mut definition: WorkflowDefinition,
    data: &StartData,
    definition_owner: Option<&ModelRef>,
    instance_owner: Option<&ModelRef>,
) -> Result<StartResult> {
    let mut attempt = 1;
    loop {
        let version = definitions::current_version(&definition).await?;
        let (true, Some(version)) = (definition.is_active(), version) else {
            return Err(WorkflowsError::DefinitionNotActive {
                key: definition.key.clone(),
            });
        };
        let trigger = if data.parent.is_some() {
            TriggerType::Manual
        } else {
            data.trigger
        };
        if version.trigger_type != trigger {
            return Err(WorkflowsError::TriggerMismatch {
                key: definition.key.clone(),
                trigger: version.trigger_type.as_str().to_owned(),
                path: trigger.as_str().to_owned(),
            });
        }
        check_subject(&definition, data.subject.as_ref(), definition_owner).await?;
        assert_key("owner", instance_owner)?;
        assert_key("user", data.by.as_ref())?;
        if version.actor_mode == ActorMode::OnBehalfOf && data.by.is_none() {
            return Err(WorkflowsError::MissingTriggeringUser {
                key: definition.key.clone(),
            });
        }
        let input = input(&version, data).await?;
        if !condition_holds(&version, data, instance_owner, &input).await? {
            return Ok(StartResult {
                instance: None,
                created: false,
                skipped: Some("condition_false".to_owned()),
                definition: Some(definition.key.clone()),
                refused: None,
            });
        }
        let mut after = Vec::new();
        // `committed`: a failing host listener of `InstanceStarted` is reported, the instance it
        // started comes back and the first step still runs.
        let result = crate::support::committed(async || {
            let locked = WorkflowDefinition::query()
                .filter(WorkflowDefinition::id.eq(definition.id))
                .lock_for_update()
                .first()
                .await?;
            let Some(locked) = locked.filter(WorkflowDefinition::is_active) else {
                return Err(WorkflowsError::DefinitionNotActive {
                    key: definition.key.clone(),
                }
                .into());
            };
            if locked.current_version_id != Some(version.id) && attempt < MAX_ATTEMPTS {
                return Ok(None);
            }
            let digest = data.idempotency_key.as_ref().map(|key| {
                crypto_for_rust_laravel::crypto()
                    .digest(crypto_for_rust_laravel::hash::HashAlgorithm::Sha256)
                    .hex(format!("{}|{key}", definition.id).as_bytes())
            });
            if let Some(digest) = &digest
                && let Some(winner) = claim_key(&definition, digest, data.internal_key).await?
            {
                return Ok(Some(StartResult {
                    instance: winner,
                    created: false,
                    skipped: None,
                    definition: Some(definition.key.clone()),
                    refused: None,
                }));
            }
            let mut instance = create(
                &definition,
                &version,
                data,
                instance_owner,
                &input,
                trigger,
                digest.clone(),
            )
            .await?;
            if let Some(digest) = &digest {
                let rows = WorkflowIdempotencyKey::query()
                    .filter(WorkflowIdempotencyKey::scope.eq("start"))
                    .filter(WorkflowIdempotencyKey::key.eq(digest.clone()));
                update!(rows {
                    instance_id: Some(instance.id)
                })
                .await?;
            }
            if rate_exceeded(&definition).await? {
                if let Some(digest) = &digest {
                    WorkflowIdempotencyKey::query()
                        .filter(WorkflowIdempotencyKey::scope.eq("start"))
                        .filter(WorkflowIdempotencyKey::key.eq(digest.clone()))
                        .delete()
                        .await?;
                }
                refuse(&mut instance).await?;
                return Ok(Some(StartResult {
                    instance: Some(instance),
                    created: false,
                    skipped: None,
                    definition: Some(definition.key.clone()),
                    refused: Some(FailureCode::StartRateExceeded.as_str().to_owned()),
                }));
            }
            run(&mut instance, &version, &mut after).await?;
            Ok(Some(StartResult {
                instance: Some(instance),
                created: true,
                skipped: None,
                definition: Some(definition.key.clone()),
                refused: None,
            }))
        })
        .await
        .map_err(WorkflowsError::lift)?;
        let Some(mut result) = result else {
            definition = definitions::find(&definition.key, definition_owner, false).await?;
            attempt += 1;
            continue;
        };
        advancer::flush(after).await?;
        if let Some(instance) = &result.instance {
            result.instance = WorkflowInstance::query()
                .filter(WorkflowInstance::id.eq(instance.id))
                .first()
                .await?;
        }
        return Ok(result);
    }
}

async fn check_subject(
    definition: &WorkflowDefinition,
    subject: Option<&HostModel>,
    owner: Option<&ModelRef>,
) -> Result<()> {
    let registry = subjects().await;
    let given = |subject: &HostModel| {
        let morph = subject.reference().kind;
        registry.for_morph(&morph).map_or(morph, |kind| kind.key.clone())
    };
    let Some(expected) = &definition.subject_key else {
        if let Some(subject) = subject {
            return Err(WorkflowsError::SubjectTypeMismatch {
                expected: "none".to_owned(),
                given: given(subject),
            });
        }
        return Ok(());
    };
    let kind = subject.and_then(|subject| registry.for_morph(&subject.reference().kind));
    let Some(subject) = subject.filter(|_| kind.as_ref().is_some_and(|kind| &kind.key == expected)) else {
        return Err(WorkflowsError::SubjectTypeMismatch {
            expected: expected.clone(),
            given: subject.map_or_else(|| "none".to_owned(), given),
        });
    };
    assert_key("subject", Some(&subject.reference()))?;
    if let Some(owner) = owner
        && !registry.matches(Some(owner), Some(subject)).await?
    {
        return Err(WorkflowsError::SubjectOwnerMismatch);
    }
    Ok(())
}

async fn input(version: &WorkflowVersion, data: &StartData) -> Result<Map<String, Value>> {
    if version.trigger_type != TriggerType::Manual {
        return Ok(data.input.clone());
    }
    if let Some(form) = version
        .trigger
        .get("form")
        .and_then(Value::as_str)
        .filter(|form| !form.is_empty())
    {
        return crate::bridges::validate_form(form, &data.input, data.submit_form, data.by.as_ref()).await;
    }
    crate::inputs::validate(&version.trigger, &data.input).await
}

async fn condition_holds(
    version: &WorkflowVersion,
    data: &StartData,
    owner: Option<&ModelRef>,
    input: &Map<String, Value>,
) -> Result<bool> {
    let Some(condition) = version.trigger.get("condition").and_then(crate::graph::php_object) else {
        return Ok(true);
    };
    let registry = subjects().await;
    let subject_type = match &data.subject {
        Some(subject) => match registry.for_morph(&subject.reference().kind) {
            Some(kind) => Some(std::sync::Arc::new(kind.for_owner(owner).await?)),
            None => None,
        },
        None => None,
    };
    let (owner_model, owner_type) = match owner {
        Some(reference) => match registry.for_morph(&reference.kind) {
            Some(kind) => (
                registry.load(reference).await?,
                Some(std::sync::Arc::new(kind.for_owner(owner).await?)),
            ),
            None => (None, None),
        },
        None => (None, None),
    };
    let mut scope = ValueScope::empty(crate::time::now(), &runtime::timezone(version));
    scope.subject = data.subject.clone();
    scope.subject_type = subject_type;
    scope.owner = owner.cloned();
    scope.owner_model = owner_model;
    scope.owner_type = owner_type;
    scope.input = input.clone();
    scope.trigger = data.payload.clone();
    scope.starter = data.by.clone();
    scope.input_types = crate::steps::declared_inputs(&version.trigger);
    scope.calendar = version
        .parsed_graph()
        .setting("calendar")
        .and_then(Value::as_str)
        .map(str::to_owned);
    crate::conditions::evaluate(&condition, &scope).await
}

async fn claim_key(
    definition: &WorkflowDefinition,
    digest: &str,
    internal: bool,
) -> Result<Option<Option<WorkflowInstance>>> {
    let now = crate::time::now();
    let existing = WorkflowIdempotencyKey::query()
        .filter(WorkflowIdempotencyKey::scope.eq("start"))
        .filter(WorkflowIdempotencyKey::key.eq(digest.to_owned()))
        .lock_for_update()
        .first()
        .await?;
    if let Some(existing) = existing {
        if existing.expires_at.is_some_and(|expires| expires <= now) {
            WorkflowIdempotencyKey::query()
                .filter(WorkflowIdempotencyKey::id.eq(existing.id))
                .delete()
                .await?;
        } else {
            return Ok(Some(winner(&existing).await?));
        }
    }
    let expires = if internal {
        None
    } else {
        Some(crate::config::WorkflowsConfig::current().idempotency_ttl.after(now))
    };
    let definition_id = definition.id;
    let digest_owned = digest.to_owned();
    let inserted = db::transaction(async move |_| {
        create!(WorkflowIdempotencyKey {
            scope: "start",
            key: digest_owned,
            definition_id: Some(definition_id),
            expires_at: expires,
            created_at: Some(now),
        })
        .await
    })
    .await;
    match inserted {
        Ok(_) => Ok(None),
        Err(error) if db::is_unique_violation(&error) => {
            let winner_row = WorkflowIdempotencyKey::query()
                .filter(WorkflowIdempotencyKey::scope.eq("start"))
                .filter(WorkflowIdempotencyKey::key.eq(digest.to_owned()))
                .lock_for_update()
                .first()
                .await?;
            match winner_row {
                Some(row) => Ok(Some(winner(&row).await?)),
                None => Ok(None),
            }
        }
        Err(error) => Err(error.into()),
    }
}

async fn winner(row: &WorkflowIdempotencyKey) -> Result<Option<WorkflowInstance>> {
    match row.instance_id {
        Some(id) => Ok(WorkflowInstance::query()
            .filter(WorkflowInstance::id.eq(id))
            .first()
            .await?),
        None => Ok(None),
    }
}

async fn rate_exceeded(definition: &WorkflowDefinition) -> Result<bool> {
    let Some(max) = crate::config::WorkflowsConfig::current().starts_per_minute() else {
        return Ok(false);
    };
    let since = crate::time::now()
        .checked_sub(laravel::time::SignedDuration::from_mins(1))
        .unwrap_or_else(|_| crate::time::now());
    let count = WorkflowInstance::query()
        .filter(WorkflowInstance::definition_id.eq(definition.id))
        .filter(WorkflowInstance::created_at.gt(since))
        .filter(
            WorkflowInstance::failure_code.is_null()
                | WorkflowInstance::failure_code.ne(FailureCode::StartRateExceeded.as_str().to_owned()),
        )
        .count()
        .await?;
    Ok(i64::try_from(count).unwrap_or(i64::MAX) > max)
}

async fn create(
    definition: &WorkflowDefinition,
    version: &WorkflowVersion,
    data: &StartData,
    owner: Option<&ModelRef>,
    input: &Map<String, Value>,
    trigger: TriggerType,
    digest: Option<String>,
) -> Result<WorkflowInstance> {
    let parent = match &data.parent {
        Some(run) => {
            WorkflowInstance::query()
                .filter(WorkflowInstance::id.eq(run.instance_id))
                .first()
                .await?
        }
        None => None,
    };
    let subject = data.subject.as_ref().map(|subject| subject.reference());
    let payload = crate::failure::php_value(json!({"input": input, "trigger": data.payload}));
    let depth = parent.as_ref().map_or(0, |parent| parent.depth + 1);
    let root = parent
        .as_ref()
        .map(|parent| parent.root_instance_id.unwrap_or(parent.id));
    Ok(create!(WorkflowInstance {
        ulid: laravel::str::ulid().to_string(),
        definition_id: definition.id,
        version_id: version.id,
        owner_type: owner.map(|owner| owner.kind.clone()),
        owner_id: owner.and_then(crate::subjects::bigint),
        subject_key: definition.subject_key.clone(),
        subject_type: subject.as_ref().map(|subject| subject.kind.clone()),
        subject_id: subject.as_ref().and_then(crate::subjects::bigint),
        trigger_type: trigger,
        trigger_key: version.trigger_key.clone(),
        trigger_payload: Some(payload),
        idempotency_digest: digest,
        status: InstanceStatus::Running,
        steps_count: 0_i64,
        depth: depth,
        parent_instance_id: parent.as_ref().map(|parent| parent.id),
        parent_step_run_id: data.parent.as_ref().map(|run| run.id),
        root_instance_id: root,
        actor_mode: version.actor_mode,
        starter_type: data.by.as_ref().map(|user| user.kind.clone()),
        starter_id: data.by.as_ref().and_then(crate::subjects::bigint),
        started_at: Some(crate::time::now()),
        lock_version: 0_i64,
    })
    .await?)
}

async fn refuse(instance: &mut WorkflowInstance) -> Result<()> {
    let limit = crate::config::WorkflowsConfig::current()
        .starts_per_minute()
        .unwrap_or_default();
    let message = FailureCode::StartRateExceeded.message(&[("limit", limit.to_string())]);
    update!(instance {
        status: InstanceStatus::Failed,
        failure_code: Some(FailureCode::StartRateExceeded.as_str().to_owned()),
        failure_message: Some(message.clone()),
        ended_at: Some(crate::time::now()),
    })
    .await?;
    let run_as = runtime::actor(instance).await;
    InstanceFailed {
        instance: instance.clone(),
        code: FailureCode::StartRateExceeded.as_str().to_owned(),
        message,
        node: None,
        actor: instance_ref(instance),
        run_as,
        details: None,
    }
    .dispatch()
    .await?;
    Ok(())
}

async fn run(instance: &mut WorkflowInstance, version: &WorkflowVersion, after: &mut Vec<After>) -> Result<()> {
    let graph = version.parsed_graph();
    let run_as = runtime::actor(instance).await;
    InstanceStarted {
        instance: instance.clone(),
        actor: instance_ref(instance),
        run_as,
    }
    .dispatch()
    .await?;
    let Some(trigger) = graph.trigger().cloned() else {
        let message = FailureCode::MissingTrigger.message(&[]);
        return advancer::fail(
            instance,
            FailureCode::MissingTrigger.as_str(),
            &message,
            None,
            after,
            None,
        )
        .await;
    };
    let mut run: StepRun = advancer::create_run(instance, &trigger, 1, None, None).await?;
    let now = crate::time::now();
    let payload = instance.trigger_payload.clone().unwrap_or(Value::Null);
    let mut output = Map::new();
    output.insert(
        "input".to_owned(),
        payload
            .get("input")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new())),
    );
    output.insert(
        "trigger".to_owned(),
        payload
            .get("trigger")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new())),
    );
    let input = Value::Object(crate::steps::capped(output.clone()));
    update!(run {
        status: StepRunStatus::Completed,
        outcome: Some("next".to_owned()),
        output: Some(Value::Object(output)),
        input: Some(input),
        started_at: Some(now),
        finished_at: Some(now),
    })
    .await?;
    update!(instance {
        steps_count: 1_i64,
        current_node_id: Some(trigger.id.clone())
    })
    .await?;
    let Some(edge) = graph.edge_for(&trigger.id, "next") else {
        let message =
            FailureCode::MissingOutcomeEdge.message(&[("node", trigger.id.clone()), ("outcome", "next".to_owned())]);
        return advancer::fail(
            instance,
            FailureCode::MissingOutcomeEdge.as_str(),
            &message,
            Some(&trigger.id),
            after,
            None,
        )
        .await;
    };
    let target = edge.to.clone();
    Box::pin(advancer::advance(instance, &graph, &target, after)).await
}

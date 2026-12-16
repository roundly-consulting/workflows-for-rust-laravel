//! Dry runs: walk a graph without side effects.

use std::any::Any;
use std::collections::BTreeMap;
use std::sync::Arc;

use laravel::db;
use laravel::model::create;
use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value};

use crate::actions::versions::ValidateGraph;
use crate::calendars::add_duration;
use crate::config::WorkflowsConfig;
use crate::data::{Actor, DryRunData, DryRunResult, DryRunStep, ValidationReport, WouldBeAction};
use crate::engine::advancer;
use crate::enums::{ActorMode, InstanceStatus, StepRunStatus, TriggerType, VersionStatus};
use crate::error::{Result, WorkflowsError};
use crate::graph::{self, Graph, Node};
use crate::models::{StepRun, WorkflowDryRun, WorkflowInstance, WorkflowVersion};
use crate::steps::{StepContext, StepType, catalogue};
use crate::subjects::{FieldDefinition, Host, HostModel, SubjectType, subjects};
use crate::time::Duration;
use crate::values::{Outputs, Resolved, ValueScope};

/// An unsaved subject built from sample field values.
struct Sample {
    morph: String,
    attributes: Map<String, Value>,
}

#[async_trait]
impl Host for Sample {
    fn reference(&self) -> ModelRef {
        ModelRef::new(self.morph.clone(), 0)
    }

    fn attributes(&self) -> Map<String, Value> {
        self.attributes.clone()
    }

    fn trashed(&self) -> bool {
        false
    }

    async fn owner(&self) -> laravel::Result<Option<ModelRef>> {
        Ok(None)
    }

    async fn field(&self, field: &FieldDefinition) -> laravel::Result<Resolved> {
        let attributes = Value::Object(self.attributes.clone());
        Ok(Resolved::Json(
            crate::php::get(&attributes, field.attribute())
                .cloned()
                .unwrap_or(Value::Null),
        ))
    }

    async fn write(&self, _field: &FieldDefinition, _value: &Resolved) -> laravel::Result<()> {
        Ok(())
    }

    async fn can(&self, _user: Option<&ModelRef>, _ability: &str) -> bool {
        false
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

struct Simulated {
    outcome: String,
    assumed: bool,
    output: Map<String, Value>,
    actions: Vec<WouldBeAction>,
}

#[allow(clippy::too_many_arguments)] // the PHP DryRunResult fields
fn result(
    valid: bool,
    started: bool,
    path: Vec<DryRunStep>,
    actions: Vec<WouldBeAction>,
    ended_at: Option<String>,
    ended_by: &str,
    report: &ValidationReport,
    reason: Option<&str>,
) -> DryRunResult {
    DryRunResult {
        valid,
        started,
        path,
        actions,
        ended_at,
        ended_by: ended_by.to_owned(),
        report: report.clone(),
        reason: reason.map(str::to_owned),
    }
}

/// Walks a graph as an instance would, simulating each step, inside a rolled-back
/// transaction.
#[derive(Debug, Clone, Copy, Default)]
pub struct DryRun;

impl DryRun {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Dry-runs `data`.
    ///
    /// # Errors
    ///
    /// A query failure, or a step's config failing to resolve.
    pub async fn execute(&self, data: DryRunData) -> Result<DryRunResult> {
        let owner = data.definition.owner();
        let mut outcome: Option<Result<DryRunResult>> = None;
        // Everything the walk writes (the stand-in instance, version and runs) rolls back.
        let _ = db::transaction(async |_| {
            let mut walked: Option<Result<DryRunResult>> = None;
            let run = crate::contracts::owner_context()
                .await
                .run(
                    owner.as_ref(),
                    Box::pin(async {
                        walked = Some(walk(&data, owner.as_ref()).await);
                        Ok(())
                    }),
                )
                .await;
            outcome = Some(match (run, walked) {
                (Err(error), _) => Err(WorkflowsError::lift(error)),
                (Ok(()), Some(walked)) => walked,
                (Ok(()), None) => Err(WorkflowsError::InvalidUsage(
                    "the owner context skipped the dry run".to_owned(),
                )),
            });
            Err::<(), _>(laravel::Error::msg("dry run rollback"))
        })
        .await;
        let result =
            outcome.unwrap_or_else(|| Err(WorkflowsError::InvalidUsage("the dry run did not run".to_owned())))?;
        if data.log.unwrap_or(WorkflowsConfig::current().dry_run_log) {
            log(&data, owner.as_ref(), &result).await?;
        }
        Ok(result)
    }
}

#[allow(clippy::too_many_lines)] // one walk mirrors PHP DryRunner::walk
async fn walk(data: &DryRunData, owner: Option<&ModelRef>) -> Result<DryRunResult> {
    let definition = &data.definition;
    let report = ValidateGraph::new()
        .execute(
            &data.graph,
            definition.subject_key.as_deref(),
            owner,
            &[],
            Some(&definition.key),
        )
        .await?;
    if !report.valid() {
        return Ok(result(
            false,
            false,
            Vec::new(),
            Vec::new(),
            None,
            "invalid",
            &report,
            Some("invalid_graph"),
        ));
    }
    let parsed = Arc::new(graph::parse(&data.graph));
    let registry = subjects().await;
    let subject_type = match &definition.subject_key {
        Some(key) => match registry.find(key) {
            Some(kind) => Some(Arc::new(kind.for_owner(owner).await?)),
            None => None,
        },
        None => None,
    };
    let subject = subject(data, subject_type.as_deref());
    let mut now = data.at.map_or_else(crate::time::now, crate::time::second);
    let Some(trigger) = parsed.trigger().cloned() else {
        return Ok(result(
            true,
            false,
            Vec::new(),
            Vec::new(),
            None,
            "not_started",
            &report,
            Some("missing_trigger"),
        ));
    };
    if owner.is_some() && subject.is_some() && !registry.matches(owner, subject.as_ref()).await? {
        return Ok(result(
            true,
            false,
            Vec::new(),
            Vec::new(),
            None,
            "not_started",
            &report,
            Some("owner_mismatch"),
        ));
    }
    let trigger_config = Value::Object(trigger.config.clone());
    let manual = trigger
        .config
        .get("trigger")
        .and_then(Value::as_str)
        .unwrap_or("manual")
        == "manual";
    let input = if manual {
        match crate::inputs::validate(&trigger_config, &data.input).await {
            Ok(input) => input,
            Err(WorkflowsError::InvalidTriggerInput { .. }) => {
                return Ok(result(
                    true,
                    false,
                    Vec::new(),
                    Vec::new(),
                    None,
                    "not_started",
                    &report,
                    Some("invalid_input"),
                ));
            }
            Err(error) => return Err(error),
        }
    } else {
        data.input.clone()
    };
    let version = version(data).await?;
    let outputs = Outputs::default();
    let trigger_payload = match &data.event {
        None => data.payload.clone(),
        Some(event) => {
            let mut wrapped = Map::new();
            wrapped.insert("event".to_owned(), Value::from(event.clone()));
            wrapped.insert("payload".to_owned(), crate::models::stored(data.payload.clone()));
            wrapped
        }
    };
    let (owner_model, owner_type) = match owner {
        // The caller's owner: PHP takes the model itself, trashed or not.
        Some(reference) => match registry.for_morph(&reference.kind) {
            Some(kind) => (
                registry.load_with_trashed(reference).await?,
                Some(Arc::new(kind.for_owner(owner).await?)),
            ),
            None => (None, None),
        },
        None => (None, None),
    };
    let scope = ValueScope {
        subject: subject.clone(),
        subject_type: subject_type.clone(),
        owner: owner.cloned(),
        owner_model,
        owner_type,
        input: input.clone(),
        trigger: trigger_payload.clone(),
        outputs: outputs.clone(),
        now,
        timezone: timezone(&parsed),
        starter: data.requester.clone(),
        input_types: crate::steps::declared_inputs(&trigger_config),
        calendar: parsed.setting("calendar").and_then(Value::as_str).map(str::to_owned),
    };
    if let Some(condition) = trigger.config.get("condition").and_then(crate::graph::php_object)
        && !crate::conditions::evaluate(&condition, &scope).await?
    {
        return Ok(result(
            true,
            false,
            Vec::new(),
            Vec::new(),
            None,
            "not_started",
            &report,
            Some("condition_false"),
        ));
    }
    let instance = instance(data, &version, owner, subject.as_ref()).await?;
    let mut first = Map::new();
    first.insert("input".to_owned(), crate::models::stored(input.clone()));
    first.insert("trigger".to_owned(), crate::models::stored(trigger_payload.clone()));
    let mut path = vec![DryRunStep {
        node: trigger.id.clone(),
        kind: "trigger".to_owned(),
        outcome: Some("next".to_owned()),
        assumed: false,
        at: crate::time::iso(now),
        input: crate::steps::capped(first.clone()),
    }];
    let mut actions = Vec::new();
    let mut visits: BTreeMap<String, i64> = BTreeMap::new();
    visits.insert(trigger.id.clone(), 1);
    outputs.set(&trigger.id, first);
    let limit = advancer::max_steps(&parsed);
    let catalogue = catalogue().await;
    let mut edge = parsed.edge_for(&trigger.id, "next").cloned();
    while let Some(current) = edge {
        if i64::try_from(path.len()).unwrap_or(i64::MAX) + 1 > limit {
            return Ok(result(true, true, path, actions, None, "limit", &report, None));
        }
        let node = parsed.node(&current.to).cloned();
        let step = node.as_ref().and_then(|node| catalogue.find(&node.kind));
        let (Some(node), Some(step)) = (node, step) else {
            return Ok(result(true, true, path, actions, None, "invalid", &report, None));
        };
        let visit = {
            let entry = visits.entry(node.id.clone()).or_insert(0);
            *entry += 1;
            *entry
        };
        let context = context(&instance, &version, &parsed, &node, visit, scope.at(now)).await?;
        let step_input = context.resolved_config().await?;
        let simulated = simulate(step.as_ref(), &node, &context, &data.assume).await;
        actions.extend(simulated.actions);
        outputs.set(&node.id, simulated.output.clone());
        for (level, escalation) in node.escalations.iter().enumerate() {
            let at = match escalation.get("after").and_then(Duration::parse) {
                Some(after) => Some(
                    add_duration(
                        &after,
                        now,
                        &scope.timezone,
                        parsed.setting("calendar").and_then(Value::as_str),
                        owner,
                    )
                    .await?,
                ),
                None => None,
            };
            let mut details = Map::new();
            details.insert(
                "due_at".to_owned(),
                at.map_or(Value::Null, |at| Value::from(crate::time::iso(at))),
            );
            actions.push(WouldBeAction {
                node: node.id.clone(),
                kind: "escalation".to_owned(),
                status: "would_run".to_owned(),
                description: Some(format!("escalation level {}", level + 1)),
                details,
            });
        }
        if let Some(due) = simulated
            .output
            .get("due_at")
            .and_then(Value::as_str)
            .and_then(crate::time::parse)
        {
            now = due;
        }
        let end = node.kind == "end";
        path.push(DryRunStep {
            node: node.id.clone(),
            kind: node.kind.clone(),
            outcome: (!end).then(|| simulated.outcome.clone()),
            assumed: simulated.assumed,
            at: crate::time::iso(now),
            input: step_input,
        });
        if end {
            return Ok(result(
                true,
                true,
                path,
                actions,
                Some(node.id.clone()),
                "end",
                &report,
                None,
            ));
        }
        edge = parsed.edge_for(&node.id, &simulated.outcome).cloned();
    }
    Ok(result(
        true,
        true,
        path,
        actions,
        None,
        "invalid",
        &report,
        Some("missing_edge"),
    ))
}

async fn simulate(
    step: &dyn StepType,
    node: &Node,
    context: &StepContext,
    assume: &BTreeMap<String, String>,
) -> Simulated {
    let required = step
        .outcomes(&node.config)
        .into_iter()
        .find(|outcome| outcome.required)
        .map(|outcome| outcome.key);
    let simulated = match step.simulate(context).await {
        Some(Ok(result)) if !assume.contains_key(&node.id) && result.is_complete() => Some(result),
        _ => None,
    };
    if let Some(simulated) = simulated {
        let actions = simulated
            .would_do
            .iter()
            .map(|would| WouldBeAction {
                node: node.id.clone(),
                kind: node.kind.clone(),
                status: "simulated".to_owned(),
                description: Some(would.description.clone()),
                details: would.details.clone(),
            })
            .collect();
        let assumed = node.kind == "wait" && !node.config.get("condition").is_some_and(crate::php::is_array);
        return Simulated {
            outcome: simulated.outcome,
            assumed,
            output: simulated.output,
            actions,
        };
    }
    let actions = if step.has_side_effects() {
        vec![WouldBeAction {
            node: node.id.clone(),
            kind: node.kind.clone(),
            status: "would_run".to_owned(),
            description: Some(step.label()),
            details: Map::new(),
        }]
    } else {
        Vec::new()
    };
    let outcome = assume
        .get(&node.id)
        .cloned()
        .or(required)
        .unwrap_or_else(|| "next".to_owned());
    Simulated {
        outcome,
        assumed: true,
        output: Map::new(),
        actions,
    }
}

async fn context(
    instance: &WorkflowInstance,
    version: &WorkflowVersion,
    graph: &Arc<Graph>,
    node: &Node,
    visit: i64,
    scope: ValueScope,
) -> Result<StepContext> {
    let run = create!(StepRun {
        instance_id: instance.id,
        node_id: node.id.clone(),
        node_type: node.kind.clone(),
        visit: visit,
        attempt: 1_i64,
        status: StepRunStatus::Running,
        idempotency_key: format!("dry:{}:{visit}", node.id),
    })
    .await?;
    let actor = match (&version.actor_mode, &scope.starter) {
        (ActorMode::OnBehalfOf, Some(starter)) => Actor::on_behalf_of(starter.clone()),
        _ => Actor::system(None),
    };
    Ok(StepContext {
        instance: instance.clone(),
        run,
        node: node.clone(),
        graph: Arc::clone(graph),
        version: version.clone(),
        actor,
        scope,
        signal: None,
        simulating: true,
        definition_key: crate::engine::runtime::definition_key(instance).await?,
    })
}

fn subject(data: &DryRunData, kind: Option<&SubjectType>) -> Option<HostModel> {
    if let Some(subject) = &data.subject {
        return Some(subject.clone());
    }
    let (Some(sample), Some(kind)) = (&data.sample, kind) else {
        return None;
    };
    let mut attributes = Map::new();
    for (name, value) in sample {
        if let Some(field) = kind.get(name)
            && !field.is_relation_path()
        {
            attributes.insert(field.attribute().to_owned(), value.clone());
        }
    }
    Some(Arc::new(Sample {
        morph: kind.morph.clone(),
        attributes,
    }))
}

async fn version(data: &DryRunData) -> Result<WorkflowVersion> {
    if let Some(id) = data.version_id
        && let Some(version) = WorkflowVersion::query()
            .filter(WorkflowVersion::id.eq(id))
            .first()
            .await?
    {
        return Ok(version);
    }
    let filled = crate::actions::definitions::drafts::fill(&data.graph);
    let actor = if filled.settings.get("actor").and_then(Value::as_str) == Some("on_behalf_of") {
        ActorMode::OnBehalfOf
    } else {
        ActorMode::System
    };
    let numbers: Vec<i64> = WorkflowVersion::query()
        .filter(WorkflowVersion::definition_id.eq(data.definition.id))
        .pluck(WorkflowVersion::number)
        .await?;
    // A stand-in row (rolled back); the PHP twin's is unsaved with number 0.
    let number = numbers.into_iter().min().unwrap_or(1).min(1) - 1;
    Ok(create!(WorkflowVersion {
        definition_id: data.definition.id,
        number: number,
        status: VersionStatus::Draft,
        schema_version: filled.schema_version,
        graph: filled.graph,
        trigger: filled.trigger,
        trigger_type: filled.trigger_type,
        trigger_key: filled.trigger_key,
        actor_mode: actor,
        settings: filled.settings,
        checksum: filled.checksum,
    })
    .await?)
}

async fn instance(
    data: &DryRunData,
    version: &WorkflowVersion,
    owner: Option<&ModelRef>,
    subject: Option<&HostModel>,
) -> Result<WorkflowInstance> {
    let trigger = version
        .trigger
        .get("trigger")
        .and_then(Value::as_str)
        .and_then(TriggerType::from_value)
        .unwrap_or(TriggerType::Manual);
    let reference = subject
        .map(|subject| subject.reference())
        .filter(|_| data.subject.is_some());
    Ok(create!(WorkflowInstance {
        ulid: laravel::str::ulid().to_string(),
        definition_id: data.definition.id,
        version_id: version.id,
        owner_type: owner.map(|owner| owner.kind.clone()),
        owner_id: owner.and_then(crate::keys::owner),
        subject_key: data.definition.subject_key.clone(),
        subject_type: subject.map(|subject| subject.reference().kind),
        subject_id: reference.as_ref().and_then(crate::keys::subject),
        trigger_type: trigger,
        status: InstanceStatus::Running,
        steps_count: 0_i64,
        depth: 0_i64,
        actor_mode: version.actor_mode,
        lock_version: 0_i64,
    })
    .await?)
}

fn timezone(graph: &Graph) -> String {
    match graph.setting("timezone").and_then(Value::as_str) {
        Some(zone) if crate::time::is_zone(zone) => zone.to_owned(),
        _ => WorkflowsConfig::current().default_timezone(),
    }
}

async fn log(data: &DryRunData, owner: Option<&ModelRef>, result: &DryRunResult) -> Result<()> {
    let subject = data.subject.as_ref().map(|subject| subject.reference());
    create!(WorkflowDryRun {
        definition_id: data.definition.id,
        version_id: data.version_id,
        owner_type: owner.map(|owner| owner.kind.clone()),
        owner_id: owner.and_then(crate::keys::owner),
        subject_type: subject.as_ref().map(|subject| subject.kind.clone()),
        subject_id: subject.as_ref().and_then(crate::keys::subject),
        input: Some(crate::models::stored(data.input.clone())),
        result: result.to_value(),
        requester_type: data.requester.as_ref().map(|user| user.kind.clone()),
        requester_id: data.requester.as_ref().and_then(crate::keys::user),
    })
    .await?;
    Ok(())
}

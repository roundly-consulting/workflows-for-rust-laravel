use crate::keys::WorkflowId;
use std::collections::BTreeMap;
use std::sync::Arc;

use laravel::db;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value, json};

use super::StepError;
use crate::calendars::BusinessCalendar;
use crate::contracts::StepAuthorization;
use crate::data::{Actor, PartyReference, Signal};
use crate::enums::FieldType;
use crate::error::{Result, WorkflowsError};
use crate::failure::FailureCode;
use crate::graph::{Graph, Node};
use crate::models::{StepRun, WorkflowIdempotencyKey, WorkflowInstance, WorkflowVersion};
use crate::subjects::HostModel;
use crate::time::Timestamp;
use crate::values::{self, Resolved, ValueScope};

/// What a step sees while it runs (the PHP `StepContext`).
#[derive(Clone)]
pub struct StepContext {
    pub(crate) instance: WorkflowInstance,
    pub(crate) run: StepRun,
    pub(crate) node: Node,
    pub(crate) graph: Arc<Graph>,
    pub(crate) version: WorkflowVersion,
    pub(crate) actor: Actor,
    pub(crate) scope: ValueScope,
    pub(crate) signal: Option<Signal>,
    pub(crate) simulating: bool,
    pub(crate) definition_key: Option<String>,
}

impl std::fmt::Debug for StepContext {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StepContext")
            .field("instance", &self.instance.ulid)
            .field("node", &self.node.id)
            .field("simulating", &self.simulating)
            .finish_non_exhaustive()
    }
}

impl StepContext {
    /// The instance.
    #[must_use]
    pub const fn instance(&self) -> &WorkflowInstance {
        &self.instance
    }

    /// The attempt.
    #[must_use]
    pub const fn step_run(&self) -> &StepRun {
        &self.run
    }

    /// The node.
    #[must_use]
    pub const fn node(&self) -> &Node {
        &self.node
    }

    /// The graph.
    #[must_use]
    pub fn graph(&self) -> &Graph {
        &self.graph
    }

    /// The version.
    #[must_use]
    pub const fn version(&self) -> &WorkflowVersion {
        &self.version
    }

    /// The definition key.
    #[must_use]
    pub fn definition_key(&self) -> &str {
        self.definition_key.as_deref().unwrap_or_default()
    }

    /// The node's raw config.
    #[must_use]
    pub const fn config(&self) -> &Map<String, Value> {
        &self.node.config
    }

    /// The subject.
    #[must_use]
    pub const fn subject(&self) -> Option<&HostModel> {
        self.scope.subject.as_ref()
    }

    /// The owner.
    #[must_use]
    pub const fn owner(&self) -> Option<&ModelRef> {
        self.scope.owner.as_ref()
    }

    /// Whose authority it runs with.
    #[must_use]
    pub const fn actor(&self) -> &Actor {
        &self.actor
    }

    /// The instance input.
    #[must_use]
    pub const fn input(&self) -> &Map<String, Value> {
        &self.scope.input
    }

    /// The trigger payload.
    #[must_use]
    pub const fn trigger(&self) -> &Map<String, Value> {
        &self.scope.trigger
    }

    /// The output of an earlier node.
    #[must_use]
    pub fn output(&self, node: &str) -> Option<Map<String, Value>> {
        self.scope.outputs.get(node)
    }

    /// Resolves a literal, `ref` or `relative` value.
    ///
    /// # Errors
    ///
    /// A host field read failing.
    pub async fn resolve(&self, value: &Value) -> Result<Resolved> {
        values::resolve(value, &self.scope).await
    }

    /// The value at `path`.
    ///
    /// # Errors
    ///
    /// A host field read failing.
    pub async fn field(&self, path: &str) -> Result<Resolved> {
        values::path(path, &self.scope).await
    }

    /// The people `parties` name (members of the owner, deduplicated).
    ///
    /// # Errors
    ///
    /// `roles_unavailable` when a role party has no resolver.
    pub async fn parties(&self, parties: &[PartyReference]) -> std::result::Result<Vec<ModelRef>, StepError> {
        resolve_parties(parties, &self.scope, true).await
    }

    /// The attempt's idempotency key (`wf:<ulid>:<node>:<visit>`).
    #[must_use]
    pub fn idempotency_key(&self) -> &str {
        &self.run.idempotency_key
    }

    /// The attempt number.
    #[must_use]
    pub const fn attempt(&self) -> i64 {
        self.run.attempt
    }

    /// The visit number.
    #[must_use]
    pub const fn visit(&self) -> i64 {
        self.run.visit
    }

    /// The clock.
    #[must_use]
    pub const fn now(&self) -> Timestamp {
        self.scope.now
    }

    /// The version's timezone.
    #[must_use]
    pub fn timezone(&self) -> &str {
        &self.scope.timezone
    }

    /// A business calendar (`name`, else the graph's default, else `weekdays`).
    ///
    /// # Errors
    ///
    /// [`WorkflowsError::UnknownCalendar`].
    pub async fn calendar(&self, name: Option<&str>) -> Result<Arc<dyn BusinessCalendar>> {
        let name = name.or(self.default_calendar()).unwrap_or("weekdays");
        crate::registry::calendars()
            .await
            .find(name, self.owner(), &self.scope.timezone)
            .await
    }

    /// The graph's default calendar.
    #[must_use]
    pub fn default_calendar(&self) -> Option<&str> {
        self.graph.setting("calendar").and_then(Value::as_str)
    }

    /// Checks `ability` for the actor on the subject (skipped while simulating).
    ///
    /// # Errors
    ///
    /// [`WorkflowsError::StepAuthorizationDenied`].
    pub async fn authorize(&self, ability: Option<&str>, arguments: Vec<Value>) -> Result<()> {
        if self.simulating {
            return Ok(());
        }
        authorize(
            &self.actor,
            ability,
            self.subject(),
            &self.node,
            &self.instance,
            arguments,
        )
        .await
    }

    /// Runs `effect` once per attempt key and `name`; a re-run returns the recorded value.
    ///
    /// # Errors
    ///
    /// The effect failing (nothing is recorded then).
    pub async fn once<F, Fut>(&self, name: &str, effect: F) -> std::result::Result<Value, StepError>
    where
        F: FnOnce() -> Fut + Send,
        Fut: Future<Output = std::result::Result<Value, StepError>> + Send,
    {
        if self.simulating {
            return Ok(Value::Null);
        }
        once(self.idempotency_key(), name, self.instance.id, effect).await
    }

    /// The value an earlier [`once`](Self::once) recorded.
    ///
    /// # Errors
    ///
    /// A query failure.
    pub async fn recall(&self, name: &str) -> Result<Value> {
        if self.simulating {
            return Ok(Value::Null);
        }
        recall(self.idempotency_key(), name).await
    }

    /// Whether this is a dry run.
    #[must_use]
    pub const fn simulating(&self) -> bool {
        self.simulating
    }

    /// The signal it resumes with.
    #[must_use]
    pub const fn signal(&self) -> Option<&Signal> {
        self.signal.as_ref()
    }

    /// The config with refs resolved (as recorded in `input`).
    ///
    /// # Errors
    ///
    /// A host field read failing.
    pub async fn resolved_config(&self) -> Result<Map<String, Value>> {
        inputs(&self.node, &self.scope).await
    }

    /// The value scope.
    #[must_use]
    pub const fn scope(&self) -> &ValueScope {
        &self.scope
    }
}

/// Checks an ability (PHP `Authorization::check`: a configured ability overrides the type's).
pub(crate) async fn authorize(
    actor: &Actor,
    ability: Option<&str>,
    subject: Option<&HostModel>,
    node: &Node,
    instance: &WorkflowInstance,
    arguments: Vec<Value>,
) -> Result<()> {
    let configured = crate::config::WorkflowsConfig::current()
        .authorization_abilities
        .0
        .get(&node.kind)
        .cloned();
    let ability = configured
        .as_deref()
        .or(ability)
        .filter(|ability| !ability.is_empty())
        .map(str::to_owned);
    let authorization = StepAuthorization {
        actor: actor.clone(),
        ability: ability.clone(),
        subject: subject.cloned(),
        node: node.clone(),
        instance: instance.clone(),
        arguments,
    };
    match crate::contracts::authorizer().await.authorize(&authorization).await {
        Ok(()) => Ok(()),
        Err(message) => Err(WorkflowsError::StepAuthorizationDenied {
            reason: message,
            ability,
            node: node.id.clone(),
        }),
    }
}

fn digest(step_key: &str, name: &str) -> String {
    crypto_for_rust_laravel::crypto()
        .digest(crypto_for_rust_laravel::hash::HashAlgorithm::Sha256)
        .hex(format!("{step_key}|{name}").as_bytes())
}

async fn effect_row(digest: &str) -> Result<Option<WorkflowIdempotencyKey>> {
    Ok(WorkflowIdempotencyKey::query()
        .filter(WorkflowIdempotencyKey::scope.eq("effect"))
        .filter(WorkflowIdempotencyKey::key.eq(digest.to_owned()))
        .first()
        .await?)
}

fn recorded(row: Option<WorkflowIdempotencyKey>) -> Value {
    row.and_then(|row| row.result)
        .and_then(|result| result.get("value").cloned())
        .unwrap_or(Value::Null)
}

/// PHP `Effects::recall`.
pub(crate) async fn recall(step_key: &str, name: &str) -> Result<Value> {
    Ok(recorded(effect_row(&digest(step_key, name)).await?))
}

/// PHP `Effects::once`.
pub(crate) async fn once<F, Fut>(
    step_key: &str,
    name: &str,
    instance_id: WorkflowId,
    effect: F,
) -> std::result::Result<Value, StepError>
where
    F: FnOnce() -> Fut + Send,
    Fut: Future<Output = std::result::Result<Value, StepError>> + Send,
{
    let digest = digest(step_key, name);
    if let Some(row) = effect_row(&digest).await? {
        return Ok(recorded(Some(row)));
    }
    // The effect and its ledger row commit together (a savepoint inside a transactional step), so
    // an effect whose row fails to land rolls back with it and a retry never runs it twice.
    let mut failure: Option<StepError> = None;
    let key = digest.clone();
    let inserted = db::transaction(async |_| {
        let value = match effect().await {
            Ok(value) => value,
            Err(error) => {
                failure = Some(error);
                return Err(laravel::Error::msg("workflows: the effect failed"));
            }
        };
        let stored = crate::failure::php_value(json!({"value": value.clone()}));
        WorkflowIdempotencyKey::create()
            .scope("effect")
            .key(key)
            .instance_id(Some(instance_id))
            .result(Some(stored))
            .created_at(Some(crate::time::now()))
            .await?;
        Ok(value)
    })
    .await;
    if let Some(error) = failure {
        return Err(error);
    }
    match inserted {
        Ok(value) => Ok(value),
        Err(error) if db::is_unique_violation(&error) => Ok(recorded(effect_row(&digest).await?)),
        Err(error) => Err(StepError::from(error)),
    }
}

/// PHP `StepInputs::of`: the config with refs and parties rendered, capped.
pub(crate) async fn inputs(node: &Node, scope: &ValueScope) -> Result<Map<String, Value>> {
    let mut input = Map::new();
    for (key, value) in &node.config {
        input.insert(key.clone(), render(value, scope).await?);
    }
    Ok(capped(input))
}

/// PHP `StepInputs::unresolved`.
pub(crate) fn unresolved(node: Option<&Node>) -> Map<String, Value> {
    capped(node.map_or_default(|node| node.config.clone()))
}

/// PHP `StepInputs::capped`.
pub(crate) fn capped(input: Map<String, Value>) -> Map<String, Value> {
    let bytes = crate::support::php_json(&Value::Object(input.clone()), crate::support::PhpJson::UNESCAPED).len();
    if bytes
        > usize::try_from(crate::config::WorkflowsConfig::current().steps_input_max_bytes.get()).unwrap_or(usize::MAX)
    {
        let mut truncated = Map::new();
        truncated.insert("truncated".to_owned(), Value::Bool(true));
        truncated.insert("bytes".to_owned(), Value::from(bytes));
        return truncated;
    }
    input
}

fn render<'a>(value: &'a Value, scope: &'a ValueScope) -> crate::calendars::BoxFuture<'a, Result<Value>> {
    Box::pin(async move {
        if values::is_ref(value) || values::is_relative(value) {
            return Ok(values::resolve(value, scope).await?.plain().await);
        }
        let rendered = match value {
            Value::Object(map) => {
                let mut rendered = Map::new();
                for (key, item) in map {
                    rendered.insert(key.clone(), render(item, scope).await?);
                }
                rendered
            }
            Value::Array(items) => {
                let mut rendered = Vec::new();
                for item in items {
                    rendered.push(render(item, scope).await?);
                }
                return Ok(Value::Array(rendered));
            }
            other => return Ok(other.clone()),
        };
        let person = match value.get("kind").and_then(Value::as_str) {
            Some("field") => match value.get("field").and_then(Value::as_str) {
                Some(path) => values::path(path, scope).await?,
                None => Resolved::Null,
            },
            Some("triggered_by") => scope.starter.clone().map_or(Resolved::Null, Resolved::Model),
            _ => Resolved::Null,
        };
        let mut rendered = rendered;
        if let Value::Object(reference) = person.plain().await
            && reference.contains_key("type")
        {
            rendered.extend(reference);
        }
        Ok(Value::Object(rendered))
    })
}

/// PHP `PartyResolver::resolve`: the people `parties` name, deduplicated by `type:id`, members
/// only when `members`.
pub(crate) async fn resolve_parties(
    parties: &[PartyReference],
    scope: &ValueScope,
    members: bool,
) -> std::result::Result<Vec<ModelRef>, StepError> {
    let subjects = crate::subjects::subjects().await;
    let membership = crate::contracts::membership().await;
    let mut resolved: BTreeMap<String, ModelRef> = BTreeMap::new();
    let mut order = Vec::new();
    for party in parties {
        let single = match party {
            PartyReference::User(id) => subjects.user(id).await?,
            PartyReference::Field(path) => match values::type_of(path, scope) {
                Some(FieldType::Party) => match values::path(path, scope).await? {
                    Resolved::Model(reference) => Some(reference),
                    _ => None,
                },
                _ => None,
            },
            PartyReference::TriggeredBy => scope.starter.clone(),
            PartyReference::Role(role) => {
                let Some(directory) = crate::contracts::roles().await else {
                    return Err(StepError::because(
                        FailureCode::RolesUnavailable,
                        &[("role", role.clone())],
                    ));
                };
                for member in directory.members(scope.owner.as_ref(), role).await? {
                    let identity = format!("{}:{}", member.kind, member.id);
                    if resolved.insert(identity.clone(), member).is_none() {
                        order.push(identity);
                    }
                }
                continue;
            }
        };
        let Some(user) = single else {
            continue;
        };
        if members && !membership.is_member(scope.owner.as_ref(), &user).await? {
            continue;
        }
        let identity = format!("{}:{}", user.kind, user.id);
        if resolved.insert(identity.clone(), user).is_none() {
            order.push(identity);
        }
    }
    let mut people = Vec::new();
    for identity in order {
        if let Some(person) = resolved.remove(&identity) {
            // `exists` knows the user model too, so a trashed or deleted user named by a role or
            // a field is dropped, as PHP drops every trashed model.
            if subjects.exists(&person).await? == Some(false) {
                continue;
            }
            people.push(person);
        }
    }
    Ok(people)
}

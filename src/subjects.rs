//! Host models: subject types (the fields a workflow reads and writes), the type-erased model
//! the engine works with, the registry by key and morph name, owner resolution and the user
//! model parties resolve to.

use std::any::Any;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::future::Future;
use std::sync::{Arc, PoisonError, RwLock};

use laravel::db::{self, Values, col};
use laravel::model::Model;
use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::database::{SoftDeletable, is_trashed, query, query_without_trashed};
use package_toolkit_for_rust_laravel::reference::{ModelRef, RefKey};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::calendars::BoxFuture;
use crate::enums::FieldType;
use crate::error::{Result, WorkflowsError};
use crate::keys::{UserKey, WorkflowKey};
use crate::values::Resolved;

/// A field a subject type exposes to conditions, builders and `set_field`.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldDefinition {
    /// The field name (`amount`).
    pub name: String,
    /// Its type.
    pub kind: FieldType,
    /// The label a builder shows.
    pub label: String,
    /// Whether `set_field` may write it.
    pub writable: bool,
    /// The allowed values of an enum field.
    pub options: Vec<Value>,
    /// The attribute path when it differs from the name (`customer.tier`).
    pub path: Option<String>,
    /// Whether it came from the type's dynamic fields.
    pub dynamic: bool,
}

impl FieldDefinition {
    /// A field of `kind`, labelled with its name.
    #[must_use]
    pub fn new(name: impl Into<String>, kind: FieldType) -> Self {
        let name = name.into();
        Self {
            label: name.clone(),
            name,
            kind,
            writable: false,
            options: Vec::new(),
            path: None,
            dynamic: false,
        }
    }

    /// Sets the label.
    #[must_use]
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }

    /// Lets `set_field` write it.
    #[must_use]
    pub const fn writable(mut self) -> Self {
        self.writable = true;
        self
    }

    /// The allowed values (enum fields).
    #[must_use]
    pub fn options<V: Into<Value>>(mut self, options: impl IntoIterator<Item = V>) -> Self {
        self.options = options.into_iter().map(Into::into).collect();
        self
    }

    /// Reads it from `path` (dots walk relations).
    #[must_use]
    pub fn path(mut self, path: impl Into<String>) -> Self {
        self.path = Some(path.into());
        self
    }

    /// The attribute path.
    #[must_use]
    pub fn attribute(&self) -> &str {
        self.path.as_deref().unwrap_or(&self.name)
    }

    /// Whether it reads through a relation.
    #[must_use]
    pub fn is_relation_path(&self) -> bool {
        self.attribute().contains('.')
    }

    /// `{name, type, label, writable, options}`.
    #[must_use]
    pub fn to_value(&self) -> Value {
        serde_json::json!({
            "name": self.name,
            "type": self.kind.as_str(),
            "label": self.label,
            "writable": self.writable,
            "options": self.options,
        })
    }
}

/// Resolves the extra (read-only) fields of a subject type for an owner.
pub type DynamicFields = Arc<dyn Fn(Option<ModelRef>) -> BoxFuture<'static, Vec<FieldDefinition>> + Send + Sync>;

/// A subject type: the key workflows name it by, its label, fields and owner rules (the PHP
/// `SubjectTypeBuilder` / `SubjectTypeDefinition`).
#[derive(Clone)]
pub struct SubjectType {
    /// The key (`purchase_request`).
    pub key: String,
    /// The label.
    pub label: String,
    /// The fields, in declaration order.
    pub fields: Vec<FieldDefinition>,
    /// The owner column (`team_id`) and the owner's morph name.
    pub owned_by: Option<(String, String)>,
    /// Whether the type describes an owner model (`owner.<field>` reads).
    pub owner_type: bool,
    /// The ability `on_behalf_of` steps check (`update`).
    pub ability: String,
    /// The dynamic fields resolver.
    pub dynamic_fields: Option<DynamicFields>,
    /// The model's morph name (set at registration).
    pub morph: String,
}

impl fmt::Debug for SubjectType {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SubjectType")
            .field("key", &self.key)
            .field("morph", &self.morph)
            .field("fields", &self.fields)
            .finish_non_exhaustive()
    }
}

impl SubjectType {
    /// A type keyed `key` (`^[a-z][a-z0-9_]{0,99}$`, checked at registration).
    #[must_use]
    pub fn new(key: impl Into<String>) -> Self {
        let key = key.into();
        Self {
            label: key.clone(),
            key,
            fields: Vec::new(),
            owned_by: None,
            owner_type: false,
            ability: "update".to_owned(),
            dynamic_fields: None,
            morph: String::new(),
        }
    }

    /// Sets the label.
    #[must_use]
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }

    /// Adds (or replaces) a field.
    #[must_use]
    pub fn field(mut self, field: FieldDefinition) -> Self {
        self.fields.retain(|existing| existing.name != field.name);
        self.fields.push(field);
        self
    }

    /// The owner is the `owner_morph` whose key the column `column` holds.
    #[must_use]
    pub fn owned_by(mut self, column: impl Into<String>, owner_morph: impl Into<String>) -> Self {
        self.owned_by = Some((column.into(), owner_morph.into()));
        self
    }

    /// Marks the type as an owner type.
    #[must_use]
    pub const fn owner_type(mut self) -> Self {
        self.owner_type = true;
        self
    }

    /// The ability `on_behalf_of` steps check.
    #[must_use]
    pub fn ability(mut self, ability: impl Into<String>) -> Self {
        self.ability = ability.into();
        self
    }

    /// Adds read-only fields per owner.
    #[must_use]
    pub fn dynamic_fields<F, Fut>(mut self, resolver: F) -> Self
    where
        F: Fn(Option<ModelRef>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Vec<FieldDefinition>> + Send + 'static,
    {
        self.dynamic_fields = Some(Arc::new(move |owner| Box::pin(resolver(owner))));
        self
    }

    /// The field `name`.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&FieldDefinition> {
        self.fields.iter().find(|field| field.name == name)
    }

    /// Whether it has dynamic fields.
    #[must_use]
    pub fn has_dynamic_fields(&self) -> bool {
        self.dynamic_fields.is_some()
    }

    /// The type with the owner's dynamic fields added (never overriding a declared one).
    ///
    /// # Errors
    ///
    /// [`WorkflowsError::InvalidConfiguration`] when a dynamic field name is malformed.
    pub async fn for_owner(&self, owner: Option<&ModelRef>) -> Result<Self> {
        let Some(resolver) = &self.dynamic_fields else {
            return Ok(self.clone());
        };
        let mut fields = self.fields.clone();
        for field in resolver(owner.cloned()).await {
            if !valid_field_name(&field.name) {
                return Err(WorkflowsError::InvalidConfiguration(format!(
                    "The dynamic_fields() resolver of subject type [{}] must return fields named like field() names (a-z, 0-9, _).",
                    self.key
                )));
            }
            if fields.iter().any(|existing| existing.name == field.name) {
                continue;
            }
            fields.push(FieldDefinition {
                writable: false,
                dynamic: true,
                ..field
            });
        }
        Ok(Self {
            fields,
            dynamic_fields: None,
            ..self.clone()
        })
    }

    /// `{key, label, owner_type, fields}`.
    #[must_use]
    pub fn to_value(&self) -> Value {
        serde_json::json!({
            "key": self.key,
            "label": self.label,
            "owner_type": self.owner_type,
            "fields": self.fields.iter().map(FieldDefinition::to_value).collect::<Vec<_>>(),
        })
    }
}

pub(crate) fn valid_field_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'_')
}

pub(crate) fn valid_type_key(key: &str) -> bool {
    let bytes = key.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 100
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'_')
}

/// A host model workflows run on, or an owner type whose fields they read (the PHP
/// `DescribesWorkflowSubject` + `HasWorkflows` + `HasWorkflowOwner` +
/// `ResolvesWorkflowFields`). Register it with `WorkflowsServiceProvider::subject::<M>()`.
///
/// It is also the toolkit's [`SoftDeletable`] (re-exported as `workflows_for_rust_laravel::SoftDeletable`),
/// which names the soft-delete column once for every crate: a trashed row is gone to the engine, as
/// PHP's `SoftDeletes` scope hides it.
///
/// ```ignore
/// impl SoftDeletable for PurchaseRequest {
///     const DELETED_AT: Option<&'static str> = Some("deleted_at");
/// }
///
/// impl WorkflowSubject for PurchaseRequest {
///     fn workflow_type() -> SubjectType {
///         SubjectType::new("purchase_request")
///             .label("Purchase request")
///             .field(FieldDefinition::new("amount", FieldType::Decimal))
///             .field(FieldDefinition::new("status", FieldType::Enum).options(["open", "approved"]).writable())
///             .owned_by("team_id", "team")
///     }
/// }
/// ```
pub trait WorkflowSubject: Model<Key: WorkflowKey> + SoftDeletable + Serialize + Send + Sync + 'static {
    /// The subject type.
    fn workflow_type() -> SubjectType;

    /// The owner (default: the type's `owned_by` column).
    fn workflow_owner(&self) -> impl Future<Output = laravel::Result<Option<ModelRef>>> + Send {
        let owner = Self::workflow_type().owned_by.and_then(|(column, morph)| {
            attributes_of(self)
                .get(&column)
                .and_then(ref_key)
                .map(|id| ModelRef::new(morph, id))
        });
        async move { Ok(owner) }
    }

    /// The raw value of `field` (default: the serialized attribute at the field's path). The
    /// engine normalises it to the field's type; return [`Resolved::Model`] for party fields
    /// that aren't users.
    fn workflow_field(&self, field: &FieldDefinition) -> impl Future<Output = laravel::Result<Resolved>> + Send {
        let attributes = Value::Object(attributes_of(self));
        let value = crate::php::get(&attributes, field.attribute())
            .cloned()
            .unwrap_or(Value::Null);
        async move { Ok(Resolved::Json(value)) }
    }

    /// Writes `field` for `set_field` (default: a typed update of the column; no model events).
    fn write_workflow_field(
        &self,
        field: &FieldDefinition,
        value: &Resolved,
    ) -> impl Future<Output = laravel::Result<()>> + Send {
        let id = *Self::META.key.get(self);
        let column = field.attribute().to_owned();
        let bound = bind(Values::new(), &column, field.kind, value);
        async move {
            let mut values = bound.map_err(|expected| {
                laravel::Error::from(WorkflowsError::InvalidUsage(format!(
                    "set_field expects a {expected} value."
                )))
            })?;
            if let Some(stamp) = &Self::META.updated_at {
                values = values.set(stamp.name, crate::time::now());
            }
            db::table(Self::META.table)
                .filter(col(Self::META.key.name()).eq(id))
                .update(values)
                .await?;
            Ok(())
        }
    }

    /// Whether `user` (`None`: the system actor without a system user) may `ability` this
    /// model, the PHP gate check (default: denied, as a policy without a rule denies).
    fn workflow_can(&self, _user: Option<&ModelRef>, _ability: &str) -> impl Future<Output = bool> + Send {
        async { false }
    }
}

fn bind(values: Values, column: &str, kind: FieldType, value: &Resolved) -> std::result::Result<Values, String> {
    Ok(match (kind, value) {
        // NULL bound with the column's type: PostgreSQL refuses a `text` NULL for a numeric,
        // boolean, date or timestamp column.
        (_, Resolved::Null | Resolved::Json(Value::Null)) => match kind {
            FieldType::Integer => values.set(column, Option::<i64>::None),
            // A party column holds a user key: typed, as PostgreSQL refuses a `bigint` NULL for a
            // `uuid` column.
            FieldType::Party => values.set(column, Option::<UserKey>::None),
            FieldType::Decimal => values.set(column, Option::<laravel::numeric::Decimal>::None),
            FieldType::Boolean => values.set(column, Option::<bool>::None),
            FieldType::Date => values.set(column, Option::<laravel::time::civil::Date>::None),
            FieldType::Datetime => values.set(column, Option::<laravel::time::Timestamp>::None),
            FieldType::List => values.set(column, Option::<Value>::None),
            FieldType::String | FieldType::Text | FieldType::Enum => values.set(column, Option::<String>::None),
        },
        (_, Resolved::Model(reference)) => match (crate::keys::user(reference), &reference.id) {
            // A user key bound with its type (a PostgreSQL `uuid` column refuses `text`).
            (Some(user), _) => values.set(column, user),
            (None, RefKey::Int(id)) => values.set(column, *id),
            (None, RefKey::String(id)) => values.set(column, id.clone()),
        },
        (_, Resolved::Date(zoned)) if kind == FieldType::Date => values.set(column, zoned.date()),
        (_, Resolved::Date(zoned)) => values.set(column, zoned.timestamp()),
        (FieldType::Integer, Resolved::Json(value)) => values.set(column, value.as_i64().ok_or("integer")?),
        (FieldType::Boolean, Resolved::Json(value)) => values.set(column, value.as_bool().ok_or("boolean")?),
        (FieldType::Decimal, Resolved::Json(value)) => {
            let text = crate::support::decimal(value).ok_or("decimal")?;
            values.set(
                column,
                text.parse::<laravel::numeric::Decimal>().map_err(|_| "decimal")?,
            )
        }
        (FieldType::List, Resolved::Json(value)) => values.set(column, value.clone()),
        (_, Resolved::Json(value)) => values.set(column, crate::php::string(value).ok_or("string")?),
    })
}

/// A model's serialized attributes.
pub(crate) fn attributes_of<M: Serialize>(model: &M) -> Map<String, Value> {
    match serde_json::to_value(model) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

/// A key from a JSON value: integers, and canonical integer strings as integers (`"05"` stays a
/// string, as PHP keys it).
pub(crate) fn ref_key(value: &Value) -> Option<RefKey> {
    match value {
        Value::Number(number) => number.as_i64().map(RefKey::Int),
        Value::String(text) if !text.is_empty() => {
            Some(int_key(text).map_or_else(|| RefKey::String(text.clone()), RefKey::Int))
        }
        _ => None,
    }
}

/// A canonical integer key string (`"5"`, never `"05"`, `"+5"`, `"-5"` or `" 5"`).
pub(crate) fn int_key(text: &str) -> Option<i64> {
    package_toolkit_for_rust_laravel::reference::parse_int_key(text)
}

/// The PHP `keyTypeMismatch` message: the model `morph`'s key isn't the `role` key type this
/// build stores, naming the setting that decides it (a blank owner or subject setting falls back
/// to `workflows.key_type`).
pub(crate) fn key_type_mismatch(role: &str, morph: &str) -> String {
    let key = match role {
        "owner" | "subject" => {
            let config = crate::config::WorkflowsConfig::current();
            let setting = if role == "owner" {
                &config.owner_key_type
            } else {
                &config.subject_key_type
            };
            if setting.as_deref().is_some_and(|value| !value.trim().is_empty()) {
                format!("workflows.{role}_key_type")
            } else {
                "workflows.key_type".to_owned()
            }
        }
        _ => "workflows.key_type".to_owned(),
    };
    format!(
        "The {morph} key does not match configuration value [{key}] ({}). Set [{key}] to the key type of {morph}.",
        crate::keys::key_type_for(role)
    )
}

/// `type:id` (PHP `Owners::scope`), `*` for none.
#[must_use]
pub fn scope(owner: Option<&ModelRef>) -> String {
    owner.map_or_else(|| "*".to_owned(), |owner| format!("{}:{}", owner.kind, owner.id))
}

/// Whether two references name the same model (keys compared as strings).
#[must_use]
pub fn same(a: Option<&ModelRef>, b: Option<&ModelRef>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.kind == b.kind && a.id.to_string() == b.id.to_string(),
        (None, None) => true,
        _ => false,
    }
}

/// The host's user model, the one `user`, `field` and `triggered_by` parties resolve to (the
/// PHP `workflows.models.user`). Name its soft-delete column on [`SoftDeletable`] so a deleted user
/// is never a party, as PHP's `SoftDeletes` scope skips them.
pub trait WorkflowUser: Model<Key = UserKey> + SoftDeletable + Serialize + Send + Sync + 'static {}

/// A loaded host model, type-erased.
#[async_trait]
pub trait Host: Send + Sync {
    /// `{type, id}`.
    fn reference(&self) -> ModelRef;
    /// The serialized attributes.
    fn attributes(&self) -> Map<String, Value>;
    /// Whether it is soft-deleted.
    fn trashed(&self) -> bool;
    /// The owner.
    async fn owner(&self) -> laravel::Result<Option<ModelRef>>;
    /// The raw value of a field.
    async fn field(&self, field: &FieldDefinition) -> laravel::Result<Resolved>;
    /// Writes a field.
    async fn write(&self, field: &FieldDefinition, value: &Resolved) -> laravel::Result<()>;
    /// Whether `user` may `ability` it.
    async fn can(&self, user: Option<&ModelRef>, ability: &str) -> bool;
    /// The model itself.
    fn as_any(&self) -> &dyn Any;
}

/// A loaded host model.
pub type HostModel = Arc<dyn Host>;

struct Loaded<M>(M);

#[async_trait]
impl<M: WorkflowSubject> Host for Loaded<M> {
    fn reference(&self) -> ModelRef {
        ModelRef::new(M::META.morph, *M::META.key.get(&self.0))
    }

    fn attributes(&self) -> Map<String, Value> {
        attributes_of(&self.0)
    }

    fn trashed(&self) -> bool {
        is_trashed(&self.0)
    }

    async fn owner(&self) -> laravel::Result<Option<ModelRef>> {
        self.0.workflow_owner().await
    }

    async fn field(&self, field: &FieldDefinition) -> laravel::Result<Resolved> {
        self.0.workflow_field(field).await
    }

    async fn write(&self, field: &FieldDefinition, value: &Resolved) -> laravel::Result<()> {
        self.0.write_workflow_field(field, value).await
    }

    async fn can(&self, user: Option<&ModelRef>, ability: &str) -> bool {
        self.0.workflow_can(user, ability).await
    }

    fn as_any(&self) -> &dyn Any {
        &self.0
    }
}

/// Wraps a model.
pub fn host<M: WorkflowSubject>(model: M) -> HostModel {
    Arc::new(Loaded(model))
}

/// The model inside `host`, when it is an `M`.
#[must_use]
pub fn downcast<M: WorkflowSubject>(host: &HostModel) -> Option<&M> {
    host.as_any().downcast_ref::<M>()
}

/// Loads a model by key; `true` also finds a trashed one.
type Loader = Arc<dyn Fn(RefKey, bool) -> BoxFuture<'static, laravel::Result<Option<HostModel>>> + Send + Sync>;
type Exists = Arc<dyn Fn(UserKey) -> BoxFuture<'static, laravel::Result<bool>> + Send + Sync>;
/// Resolves a subject's owner when its type declares none: `None` = not mine, `Some(Ok(owner))` =
/// resolved, `Some(Err(..))` = the lookup failed (it propagates, so the work retries).
pub type OwnerResolver =
    Arc<dyn Fn(HostModel) -> BoxFuture<'static, Option<laravel::Result<Option<ModelRef>>>> + Send + Sync>;

type Finder = Arc<dyn Fn(String, Value) -> BoxFuture<'static, laravel::Result<Vec<HostModel>>> + Send + Sync>;
type Pager = Arc<dyn Fn(Option<RefKey>, u64) -> BoxFuture<'static, Result<Vec<HostModel>>> + Send + Sync>;

#[derive(Clone)]
struct Entry {
    kind: Arc<SubjectType>,
    loader: Loader,
    finder: Finder,
    pager: Pager,
}

/// An owner resolver with the morph it covers (`None`: any).
type CoveredResolver = (Option<String>, OwnerResolver);

/// The registered subject and owner types, the user model and extra owner resolvers.
#[derive(Clone, Default)]
pub struct Subjects {
    by_key: Arc<RwLock<BTreeMap<String, Entry>>>,
    by_morph: Arc<RwLock<BTreeMap<String, String>>>,
    errors: Arc<RwLock<Vec<String>>>,
    users: Arc<RwLock<Option<(String, Exists)>>>,
    /// Each resolver with the morph it covers (`None`: any).
    resolvers: Arc<RwLock<Vec<CoveredResolver>>>,
    /// The type keys whose model events the provider listens to (the PHP `HasWorkflows` trait).
    observed: Arc<RwLock<BTreeSet<String>>>,
}

impl fmt::Debug for Subjects {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Subjects")
            .field("types", &self.keys())
            .finish_non_exhaustive()
    }
}

impl Subjects {
    /// Registers `M`.
    pub fn register<M: WorkflowSubject>(&self) {
        let mut kind = M::workflow_type();
        M::META.morph.clone_into(&mut kind.morph);
        if !valid_type_key(&kind.key) {
            self.error(crate::messages::get(
                "exceptions.unknown_subject_type",
                &[("key", kind.key.clone()), ("hint", String::new())],
            ));
            return;
        }
        if let Some(field) = kind.fields.iter().find(|field| !valid_field_name(&field.name)) {
            self.error(format!(
                "The subject field [{}.{}] is not a valid field name.",
                kind.key, field.name
            ));
            return;
        }
        let role = if kind.owner_type { "owner" } else { "subject" };
        if <M::Key as WorkflowKey>::KEY_TYPE != crate::keys::key_type_for(role) {
            self.error(key_type_mismatch(role, M::META.morph));
            return;
        }
        let loader: Loader = Arc::new(|id, with_trashed| {
            Box::pin(async move {
                let Some(id) = <M::Key as WorkflowKey>::from_ref(&id) else {
                    return Ok(None);
                };
                let builder = if with_trashed {
                    query::<M>()
                } else {
                    query_without_trashed::<M>()
                };
                Ok(builder.find(id).await?.map(host))
            })
        });
        let finder: Finder = Arc::new(|column, value| {
            Box::pin(async move {
                let column = laravel::db::col(column);
                // Trashed rows are skipped, as PHP's `SoftDeletes` scope does.
                let builder = query_without_trashed::<M>();
                // Typed binds: PostgreSQL won't compare an integer column with a text value.
                let builder = match &value {
                    Value::Number(number) if number.is_i64() => builder.filter(column.eq(number.as_i64())),
                    Value::Number(number) => builder.filter(column.eq(number.as_f64())),
                    Value::Bool(flag) => builder.filter(column.eq(*flag)),
                    other => builder.filter(column.eq(crate::php::string(other).unwrap_or_default())),
                };
                let models = builder
                    .order_by(laravel::db::col(M::META.key.name()).asc())
                    .get()
                    .await?;
                Ok(models.into_iter().map(host).collect())
            })
        });
        let pager: Pager = Arc::new(|after, limit| {
            Box::pin(async move {
                let key = laravel::db::col(M::META.key.name());
                let after = match after {
                    Some(after) => match <M::Key as WorkflowKey>::from_ref(&after) {
                        Some(after) => Some(after),
                        None => return Ok(Vec::new()),
                    },
                    None => None,
                };
                // Trashed subjects are skipped, as PHP's `SoftDeletes` scope does.
                let mut page = query_without_trashed::<M>();
                if let Some(after) = after {
                    page = page.filter(key.clone().gt(after));
                }
                let models = page.order_by(key.asc()).limit(limit).get().await?;
                crate::keys::advanced(
                    M::META.table,
                    after.as_ref(),
                    models.iter().map(|model| M::META.key.get(model)),
                )?;
                Ok(models.into_iter().map(host).collect())
            })
        });
        self.by_morph
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(kind.morph.clone(), kind.key.clone());
        self.by_key.write().unwrap_or_else(PoisonError::into_inner).insert(
            kind.key.clone(),
            Entry {
                kind: Arc::new(kind),
                loader,
                finder,
                pager,
            },
        );
    }

    /// Sets the user model parties resolve to: a missing or soft-deleted user resolves to nobody.
    pub fn users<U: WorkflowUser>(&self) {
        let exists: Exists =
            Arc::new(|id| Box::pin(async move { Ok(query_without_trashed::<U>().find(id).await?.is_some()) }));
        *self.users.write().unwrap_or_else(PoisonError::into_inner) = Some((U::META.morph.to_owned(), exists));
    }

    /// Adds an owner resolver that may cover any subject type (`None` = not mine,
    /// `Some(owner)` = resolved). Publish then counts every subject type's owner as resolvable;
    /// [`resolve_owners_of`](Self::resolve_owners_of) names the type it covers.
    pub fn resolve_owners_using(&self, resolver: OwnerResolver) {
        self.resolvers
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .push((None, resolver));
    }

    /// Adds an owner resolver for the subjects of one morph (PHP probes each resolver per class).
    pub fn resolve_owners_of(&self, morph: &str, resolver: OwnerResolver) {
        self.resolvers
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .push((Some(morph.to_owned()), resolver));
    }

    fn error(&self, message: String) {
        self.errors
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .push(message);
    }

    /// Marks `M`'s type as listened to: its updates re-check condition waits.
    pub(crate) fn observe<M: WorkflowSubject>(&self) {
        self.observed
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(M::workflow_type().key);
    }

    /// Whether the type keyed `key` re-checks condition waits on update (registered through the
    /// provider's `subject::<M>()`, not only `subjects().register::<M>()`).
    pub(crate) fn observed(&self, key: &str) -> bool {
        self.observed
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(key)
    }

    pub(crate) fn errors(&self) -> Vec<String> {
        self.errors.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// The type keyed `key`.
    #[must_use]
    pub fn find(&self, key: &str) -> Option<Arc<SubjectType>> {
        self.by_key
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(key)
            .map(|entry| entry.kind.clone())
    }

    /// The type keyed `key`.
    ///
    /// # Errors
    ///
    /// [`WorkflowsError::UnknownSubjectType`] when none is registered.
    pub fn get(&self, key: &str) -> Result<Arc<SubjectType>> {
        self.find(key).ok_or_else(|| WorkflowsError::UnknownSubjectType {
            key: key.to_owned(),
            suggestion: crate::support::closest(key, self.keys().iter().map(String::as_str)),
        })
    }

    /// The type of the model registered under `morph`.
    #[must_use]
    pub fn for_morph(&self, morph: &str) -> Option<Arc<SubjectType>> {
        let key = self
            .by_morph
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(morph)
            .cloned()?;
        self.find(&key)
    }

    /// Every type key, sorted.
    #[must_use]
    pub fn keys(&self) -> Vec<String> {
        self.by_key
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .keys()
            .cloned()
            .collect()
    }

    /// Every type, by key.
    #[must_use]
    pub fn all(&self) -> Vec<Arc<SubjectType>> {
        self.by_key
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .map(|entry| entry.kind.clone())
            .collect()
    }

    /// Loads the model `reference` names (`None` when unregistered, not a key of the model's type,
    /// gone or trashed, as PHP's `query()->find()`).
    ///
    /// # Errors
    ///
    /// A query failure.
    pub async fn load(&self, reference: &ModelRef) -> Result<Option<HostModel>> {
        self.load_as(reference, false).await
    }

    /// [`load`](Self::load), a trashed model included (a model PHP holds already, such as an
    /// event's subject).
    pub(crate) async fn load_with_trashed(&self, reference: &ModelRef) -> Result<Option<HostModel>> {
        self.load_as(reference, true).await
    }

    async fn load_as(&self, reference: &ModelRef, with_trashed: bool) -> Result<Option<HostModel>> {
        let loader = {
            let morphs = self.by_morph.read().unwrap_or_else(PoisonError::into_inner);
            let keys = self.by_key.read().unwrap_or_else(PoisonError::into_inner);
            morphs
                .get(&reference.kind)
                .and_then(|key| keys.get(key))
                .map(|entry| entry.loader.clone())
        };
        match loader {
            Some(loader) => Ok(loader(reference.id.clone(), with_trashed).await?),
            None => Ok(None),
        }
    }

    /// Whether the model `reference` names exists: `None` when its type can't be checked
    /// (neither a registered subject type nor the user model).
    ///
    /// # Errors
    ///
    /// A query failure.
    pub async fn exists(&self, reference: &ModelRef) -> Result<Option<bool>> {
        if self.for_morph(&reference.kind).is_some() {
            return Ok(Some(self.load(reference).await?.is_some()));
        }
        let users = self.users.read().unwrap_or_else(PoisonError::into_inner).clone();
        match users {
            Some((morph, exists)) if morph == reference.kind => match crate::keys::user(reference) {
                Some(id) => Ok(Some(exists(id).await?)),
                None => Ok(Some(false)),
            },
            _ => Ok(None),
        }
    }

    /// The models of type `key` whose `column` equals `value`, by key (trashed ones skipped).
    ///
    /// # Errors
    ///
    /// A query failure.
    pub async fn find_by(&self, key: &str, column: &str, value: Value) -> Result<Vec<HostModel>> {
        let finder = self
            .by_key
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(key)
            .map(|entry| entry.finder.clone());
        match finder {
            Some(finder) => Ok(finder(column.to_owned(), value).await?),
            None => Ok(Vec::new()),
        }
    }

    /// Up to `limit` models of type `key` keyed above `after`, by key (a lazy walk).
    ///
    /// # Errors
    ///
    /// A query failure.
    pub(crate) async fn page(&self, key: &str, after: Option<RefKey>, limit: u64) -> Result<Vec<HostModel>> {
        let pager = self
            .by_key
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(key)
            .map(|entry| entry.pager.clone());
        match pager {
            Some(pager) => pager(after, limit).await,
            None => Ok(Vec::new()),
        }
    }

    /// The user morph name, when a user model is set.
    #[must_use]
    pub fn user_morph(&self) -> Option<String> {
        self.users
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|(morph, _)| morph.clone())
    }

    /// The user keyed `id` (PHP `PartyResolver::userById`), when it exists.
    ///
    /// # Errors
    ///
    /// A query failure.
    pub async fn user(&self, id: &Value) -> Result<Option<ModelRef>> {
        let Some(key) = ref_key(id) else {
            return Ok(None);
        };
        let users = self.users.read().unwrap_or_else(PoisonError::into_inner).clone();
        let Some((morph, exists)) = users else {
            return Ok(None);
        };
        let reference = ModelRef::new(morph, key);
        match crate::keys::user(&reference) {
            Some(id) if exists(id).await? => Ok(Some(reference)),
            _ => Ok(None),
        }
    }

    /// Whether the owner of `morph` models can be resolved.
    #[must_use]
    pub fn resolvable(&self, morph: &str) -> bool {
        self.for_morph(morph).is_some_and(|kind| kind.owned_by.is_some())
            || self
                .resolvers
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .any(|(covers, _)| covers.as_deref().is_none_or(|covers| covers == morph))
    }

    /// The owner of `subject` (PHP `Owners::ownerOf`).
    ///
    /// # Errors
    ///
    /// The host's owner lookup failing.
    pub async fn owner_of(&self, subject: &HostModel) -> Result<Option<ModelRef>> {
        if let Some(owner) = subject.owner().await? {
            return Ok(Some(owner));
        }
        let declared = self
            .for_morph(&subject.reference().kind)
            .is_some_and(|kind| kind.owned_by.is_some());
        if declared {
            return Ok(None);
        }
        let morph = subject.reference().kind;
        let resolvers = self.resolvers.read().unwrap_or_else(PoisonError::into_inner).clone();
        for (covers, resolver) in resolvers {
            if covers.as_deref().is_some_and(|covers| covers != morph) {
                continue;
            }
            if let Some(owner) = resolver(subject.clone()).await {
                return Ok(owner?);
            }
        }
        Ok(None)
    }

    /// Whether `subject` belongs to `owner` (either missing: yes).
    ///
    /// # Errors
    ///
    /// The host's owner lookup failing.
    pub async fn matches(&self, owner: Option<&ModelRef>, subject: Option<&HostModel>) -> Result<bool> {
        match (owner, subject) {
            (Some(owner), Some(subject)) => Ok(same(Some(owner), self.owner_of(subject).await?.as_ref())),
            _ => Ok(true),
        }
    }
}

/// The current registry (an empty one outside an app).
pub async fn subjects() -> Subjects {
    crate::registry::instance::<Subjects>().await
}

#[cfg(test)]
mod key_tests {
    use super::*;

    #[test]
    fn a_host_key_is_read_canonically() {
        assert_eq!(int_key("5"), Some(5));
        for spelling in ["05", "+5", " 5", "-5", "5a"] {
            assert_eq!(int_key(spelling), None, "{spelling}");
        }
        assert_eq!(crate::keys::user(&ModelRef::new("user", "-5")), None);
    }
}

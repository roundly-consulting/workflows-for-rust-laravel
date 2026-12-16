//! The package settings (`WORKFLOWS_*`), the PHP twin's `config/workflows.php`.
//!
//! Keys the PHP twin reads from env keep its env names; keys it keeps in the config file read
//! `WORKFLOWS_<SECTION>_<KEY>` here. Hosts may also change any of them in code with
//! `config.section_mut::<WorkflowsConfig>()`. A blank value takes the default; a value the
//! package can't use fails the boot naming the key.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use laravel::config::Section;
use laravel::context::Context;
use package_toolkit_for_rust_laravel::config::{ConfigError, Ranged};
use regex::Regex;

use crate::time::IsoDuration;

/// The package's settings, read from the environment.
#[allow(clippy::struct_excessive_bools)]
#[derive(Clone, Debug, Section)]
pub struct WorkflowsConfig {
    /// Run the package migrations (`WORKFLOWS_RUN_MIGRATIONS`); off when the host copies them.
    #[env("WORKFLOWS_RUN_MIGRATIONS", default = true)]
    pub run_migrations: bool,

    /// User morph keys (`WORKFLOWS_KEY_TYPE`): the type this build stores
    /// ([`key_type`](crate::key_type)); `uuid` and `ulid` need the `uuid-keys` / `ulid-keys`
    /// feature.
    #[env("WORKFLOWS_KEY_TYPE", default = "bigint")]
    pub key_type: String,
    /// Owner morph keys (`WORKFLOWS_OWNER_KEY_TYPE`, blank = `key_type`): the type this build stores
    /// ([`owner_key_type`](crate::owner_key_type)); the `uuid-owner-keys` / `ulid-owner-keys`
    /// feature, else the user key type.
    #[env("WORKFLOWS_OWNER_KEY_TYPE")]
    pub owner_key_type: Option<String>,
    /// Subject morph keys (`WORKFLOWS_SUBJECT_KEY_TYPE`, blank = `key_type`): the type this build
    /// stores ([`subject_key_type`](crate::subject_key_type)); the `uuid-subject-keys` /
    /// `ulid-subject-keys` feature, else the user key type.
    #[env("WORKFLOWS_SUBJECT_KEY_TYPE")]
    pub subject_key_type: Option<String>,
    /// The package's own ids (`WORKFLOWS_PRIMARY_KEY_TYPE`): the type this build stores
    /// ([`primary_key_type`](crate::primary_key_type)); `uuid` and `ulid` need the `uuid-ids` /
    /// `ulid-ids` feature.
    #[env("WORKFLOWS_PRIMARY_KEY_TYPE", default = "bigint")]
    pub primary_key_type: String,

    /// Steps run as queued jobs (`WORKFLOWS_QUEUE_ENABLED`); off = inline.
    #[env("WORKFLOWS_QUEUE_ENABLED", default = true)]
    pub queue_enabled: bool,
    /// The jobs' connection (`WORKFLOWS_QUEUE_CONNECTION`, blank = the default).
    #[env("WORKFLOWS_QUEUE_CONNECTION")]
    pub queue_connection: Option<String>,
    /// The jobs' queue (`WORKFLOWS_QUEUE_NAME`, blank = the connection's default).
    #[env("WORKFLOWS_QUEUE_NAME")]
    pub queue_name: Option<String>,

    /// The default version timezone (`WORKFLOWS_TIMEZONE`, blank = the app's zone).
    #[env("WORKFLOWS_TIMEZONE")]
    pub timezone: Option<String>,
    /// The application's zone (`APP_TIMEZONE`, the PHP `app.timezone`): Laravel Rust keeps none.
    #[env("APP_TIMEZONE", default = "UTC")]
    pub app_timezone: String,

    /// How long a claimed step may run (`WORKFLOWS_ENGINE_LEASE`, 60 s – 1 day).
    #[env("WORKFLOWS_ENGINE_LEASE", default = "PT10M")]
    pub engine_lease: IsoDuration,
    /// Re-push a queued step whose job is older (`WORKFLOWS_ENGINE_REQUEUE_AFTER`, 60 s – 1 day).
    #[env("WORKFLOWS_ENGINE_REQUEUE_AFTER", default = "PT5M")]
    pub engine_requeue_after: IsoDuration,

    /// Rows claimed per wake pass (`WORKFLOWS_WAKE_BATCH`).
    #[env("WORKFLOWS_WAKE_BATCH", default = "500")]
    pub wake_batch: Ranged<1, 10_000>,
    /// A claim older than this reverts (`WORKFLOWS_WAKE_CLAIM_TTL`, 60 s – 1 day).
    #[env("WORKFLOWS_WAKE_CLAIM_TTL", default = "PT10M")]
    pub wake_claim_ttl: IsoDuration,

    /// Default attempts (`WORKFLOWS_RETRY_MAX_ATTEMPTS`, 1 – cap).
    #[env("WORKFLOWS_RETRY_MAX_ATTEMPTS", default = "3")]
    pub retry_max_attempts: Ranged<1, 100>,
    /// Seconds before attempt 2, 3, … (`WORKFLOWS_RETRY_BACKOFF`, comma list, 0 – 86400 each).
    #[env("WORKFLOWS_RETRY_BACKOFF", default = "30,120,600")]
    pub retry_backoff: Backoff,
    /// Random spread of each backoff (`WORKFLOWS_RETRY_JITTER`, 0.0 – 1.0).
    #[env("WORKFLOWS_RETRY_JITTER", default = 0.1)]
    pub retry_jitter: f64,
    /// The upper bound of any retry policy (`WORKFLOWS_RETRY_MAX_ATTEMPTS_CAP`).
    #[env("WORKFLOWS_RETRY_MAX_ATTEMPTS_CAP", default = "10")]
    pub retry_max_attempts_cap: Ranged<1, 100>,

    /// Steps per instance (`WORKFLOWS_LIMITS_MAX_STEPS`).
    #[env("WORKFLOWS_LIMITS_MAX_STEPS", default = "200")]
    pub max_steps: Ranged<2, 100_000>,
    /// `start_workflow` nesting (`WORKFLOWS_LIMITS_MAX_DEPTH`).
    #[env("WORKFLOWS_LIMITS_MAX_DEPTH", default = "3")]
    pub max_depth: Ranged<0, 50>,
    /// Starts per definition per minute (`WORKFLOWS_MAX_STARTS_PER_MINUTE`; `off` = none).
    #[env("WORKFLOWS_MAX_STARTS_PER_MINUTE", default = "60")]
    pub max_starts_per_minute: StartLimit,
    /// The `loop.max` ceiling (`WORKFLOWS_LIMITS_MAX_LOOP_ITERATIONS`).
    #[env("WORKFLOWS_LIMITS_MAX_LOOP_ITERATIONS", default = "1000")]
    pub max_loop_iterations: Ranged<1, 100_000>,

    /// Nodes per graph (`WORKFLOWS_GRAPH_MAX_NODES`).
    #[env("WORKFLOWS_GRAPH_MAX_NODES", default = "500")]
    pub graph_max_nodes: Ranged<2, 10_000>,
    /// Edges per graph (`WORKFLOWS_GRAPH_MAX_EDGES`).
    #[env("WORKFLOWS_GRAPH_MAX_EDGES", default = "2000")]
    pub graph_max_edges: Ranged<1, 100_000>,
    /// Encoded graph size (`WORKFLOWS_GRAPH_MAX_BYTES`).
    #[env("WORKFLOWS_GRAPH_MAX_BYTES", default = "524288")]
    pub graph_max_bytes: Ranged<1024, 16_777_216>,

    /// Condition nesting (`WORKFLOWS_CONDITIONS_MAX_DEPTH`).
    #[env("WORKFLOWS_CONDITIONS_MAX_DEPTH", default = "6")]
    pub conditions_max_depth: Ranged<1, 32>,
    /// Clauses per condition (`WORKFLOWS_CONDITIONS_MAX_CLAUSES`).
    #[env("WORKFLOWS_CONDITIONS_MAX_CLAUSES", default = "100")]
    pub conditions_max_clauses: Ranged<1, 10_000>,

    /// The step output cap (`WORKFLOWS_STEPS_OUTPUT_MAX_BYTES`).
    #[env("WORKFLOWS_STEPS_OUTPUT_MAX_BYTES", default = "65536")]
    pub steps_output_max_bytes: Ranged<256, 16_777_216>,
    /// A step run's recorded `input` cap (`WORKFLOWS_STEPS_INPUT_MAX_BYTES`).
    #[env("WORKFLOWS_STEPS_INPUT_MAX_BYTES", default = "65536")]
    pub steps_input_max_bytes: Ranged<1024, 1_048_576>,
    /// A failure's structured details cap (`WORKFLOWS_FAILURE_DETAILS_MAX_BYTES`).
    #[env("WORKFLOWS_FAILURE_DETAILS_MAX_BYTES", default = "4096")]
    pub failure_details_max_bytes: Ranged<256, 65_536>,

    /// Annotation prefixes a step config schema may use beside `x-workflows-`
    /// (`WORKFLOWS_SCHEMA_EXTENSION_PREFIXES`, comma list such as `x-acme-`).
    #[env("WORKFLOWS_SCHEMA_EXTENSION_PREFIXES", separator = ",", default = Vec::new())]
    pub schema_extension_prefixes: Vec<String>,

    /// Escalation levels per node (`WORKFLOWS_ESCALATIONS_MAX_LEVELS`).
    #[env("WORKFLOWS_ESCALATIONS_MAX_LEVELS", default = "5")]
    pub escalations_max_levels: Ranged<1, 20>,

    /// Trigger key lifetime (`WORKFLOWS_IDEMPOTENCY_TTL`, 60 s – 366 days).
    #[env("WORKFLOWS_IDEMPOTENCY_TTL", default = "P30D")]
    pub idempotency_ttl: IsoDuration,

    /// Missed schedule slots within this window coalesce (`WORKFLOWS_SCHEDULE_CATCH_UP`).
    #[env("WORKFLOWS_SCHEDULE_CATCH_UP", default = "PT1H")]
    pub schedule_catch_up: IsoDuration,

    /// Step type key → policy ability (`WORKFLOWS_AUTHORIZATION_ABILITIES`, `type=ability,…`).
    #[env("WORKFLOWS_AUTHORIZATION_ABILITIES", default = "")]
    pub authorization_abilities: Abilities,

    /// ISO weekdays of the `weekdays` calendar (`WORKFLOWS_BUSINESS_TIME_WEEKDAYS`).
    #[env("WORKFLOWS_BUSINESS_TIME_WEEKDAYS", default = "1,2,3,4,5")]
    pub business_weekdays: Weekdays,
    /// The bound of every business-time search (`WORKFLOWS_BUSINESS_TIME_MAX_SEARCH_DAYS`).
    #[env("WORKFLOWS_BUSINESS_TIME_MAX_SEARCH_DAYS", default = "366")]
    pub business_max_search_days: Ranged<7, 3660>,

    /// The approval expiry safety net (`WORKFLOWS_APPROVAL_EXPIRY_GRACE`, 0 – 1 day).
    #[env("WORKFLOWS_APPROVAL_EXPIRY_GRACE", default = "PT5M")]
    pub approval_expiry_grace: IsoDuration,

    /// Running instances of a deleted subject (`WORKFLOWS_SUBJECTS_ON_DELETED`: `cancel`, `keep`).
    #[env("WORKFLOWS_SUBJECTS_ON_DELETED", default = "cancel")]
    pub subjects_on_deleted: OnDeleted,

    /// Emit `lifecycle.<lifecycle>.<transition>` events (`WORKFLOWS_LIFECYCLE_EMIT_TRANSITIONS`).
    #[env("WORKFLOWS_LIFECYCLE_EMIT_TRANSITIONS", default = false)]
    pub lifecycle_emit_transitions: bool,
    /// The `notify` inbox context (`WORKFLOWS_NOTIFICATIONS_CONTEXT`: `owner`, `off`/`none`, or
    /// `custom` for the resolver bound in the container).
    #[env("WORKFLOWS_NOTIFICATIONS_CONTEXT", default = "owner")]
    pub notifications_context: NotificationContext,
    /// The inbound handler alias registered with webhooks (`WORKFLOWS_WEBHOOKS_HANDLER`; `off`
    /// registers none).
    #[env("WORKFLOWS_WEBHOOKS_HANDLER", default = "workflows")]
    pub webhooks_handler: HandlerAlias,

    /// Where `workflows:sync` / `workflows:export` read and write (`WORKFLOWS_SYNC_PATH`).
    #[env("WORKFLOWS_SYNC_PATH", default = "resources/workflows")]
    pub sync_path: String,

    /// Log every dry run (`WORKFLOWS_DRY_RUN_LOG`).
    #[env("WORKFLOWS_DRY_RUN_LOG", default = false)]
    pub dry_run_log: bool,

    /// The inbound start route (`WORKFLOWS_WEBHOOKS_ENABLED`).
    #[env("WORKFLOWS_WEBHOOKS_ENABLED", default = false)]
    pub webhooks_enabled: bool,
    /// Its prefix (`WORKFLOWS_WEBHOOKS_PREFIX`).
    #[env("WORKFLOWS_WEBHOOKS_PREFIX", default = "workflows")]
    pub webhooks_prefix: String,
    /// Its body cap (`WORKFLOWS_WEBHOOKS_MAX_BYTES`).
    #[env("WORKFLOWS_WEBHOOKS_MAX_BYTES", default = "262144")]
    pub webhooks_max_bytes: Ranged<256, 16_777_216>,

    /// Retention of ended instances (`WORKFLOWS_PRUNE_INSTANCES_AFTER`, 1 hour – 10 years).
    #[env("WORKFLOWS_PRUNE_INSTANCES_AFTER", default = "P90D")]
    pub prune_instances_after: IsoDuration,
    /// Retention of dry-run logs (`WORKFLOWS_PRUNE_DRY_RUNS_AFTER`, 1 hour – 10 years).
    #[env("WORKFLOWS_PRUNE_DRY_RUNS_AFTER", default = "P30D")]
    pub prune_dry_runs_after: IsoDuration,
}

impl WorkflowsConfig {
    /// The current settings; the defaults outside an application.
    #[must_use]
    pub fn current() -> Self {
        Context::current()
            .and_then(|_| laravel::config().get::<Self>().cloned())
            .unwrap_or_default()
    }

    /// The default version timezone: `WORKFLOWS_TIMEZONE`, else the app's zone (`APP_TIMEZONE`,
    /// PHP's `app.timezone`, any name of PHP's `ALL_WITH_BC` list), else UTC when that names no zone.
    #[must_use]
    pub fn default_timezone(&self) -> String {
        if let Some(zone) = self.timezone.as_deref().map(str::trim).filter(|zone| !zone.is_empty()) {
            return zone.to_owned();
        }
        let app = self.app_timezone.trim();
        if package_toolkit_for_rust_laravel::timezone::get_with_bc(app).is_some() {
            app.to_owned()
        } else {
            "UTC".to_owned()
        }
    }

    /// The start limit per definition per minute, `None` when off.
    #[must_use]
    pub const fn starts_per_minute(&self) -> Option<i64> {
        self.max_starts_per_minute.0
    }

    /// The sync directory: `WORKFLOWS_SYNC_PATH`, a relative path read from the app's base
    /// path (PHP's default is `resource_path('workflows')`).
    #[must_use]
    pub fn sync_dir(&self) -> std::path::PathBuf {
        let path = std::path::PathBuf::from(&self.sync_path);
        if path.is_absolute() {
            return path;
        }
        match Context::current() {
            Some(_) => laravel::config().app.base_path.join(&path),
            None => path,
        }
    }

    /// The webhooks `verify` prefix, slashes trimmed.
    #[must_use]
    pub fn prefix(&self) -> String {
        self.webhooks_prefix.trim_matches('/').to_owned()
    }

    /// The annotation prefixes, blanks dropped.
    #[must_use]
    pub fn extension_prefixes(&self) -> Vec<String> {
        let mut prefixes = vec!["x-workflows-".to_owned()];
        for prefix in &self.schema_extension_prefixes {
            let prefix = prefix.trim();
            if !prefix.is_empty() && !prefixes.iter().any(|existing| existing == prefix) {
                prefixes.push(prefix.to_owned());
            }
        }
        prefixes
    }

    /// Each key setting must name the type this build stores (a blank owner or subject setting
    /// falls back to `WORKFLOWS_KEY_TYPE`, as PHP's does), and each bridge compiled in must store the
    /// host keys it shares with workflows in the same type.
    fn validate_key_types(&self) -> Result<(), ConfigError> {
        let user = blank(Some(&self.key_type)).unwrap_or("bigint");
        compiled_key_type(
            "WORKFLOWS_KEY_TYPE",
            user,
            crate::keys::key_type(),
            "uuid-keys` or `ulid-keys",
        )?;
        compiled_key_type(
            "WORKFLOWS_OWNER_KEY_TYPE",
            blank(self.owner_key_type.as_deref()).unwrap_or(user),
            crate::keys::owner_key_type(),
            "uuid-owner-keys` or `ulid-owner-keys",
        )?;
        compiled_key_type(
            "WORKFLOWS_SUBJECT_KEY_TYPE",
            blank(self.subject_key_type.as_deref()).unwrap_or(user),
            crate::keys::subject_key_type(),
            "uuid-subject-keys` or `ulid-subject-keys",
        )?;
        compiled_key_type(
            "WORKFLOWS_PRIMARY_KEY_TYPE",
            blank(Some(&self.primary_key_type)).unwrap_or("bigint"),
            crate::keys::primary_key_type(),
            "uuid-ids` or `ulid-ids",
        )?;
        for (key, bridge, setting, stored) in crate::bridges::key_types() {
            if stored != bridge {
                return Err(ConfigError::invalid(
                    key,
                    stored,
                    format!("{bridge}, the type {setting} stores: a bridge holds the same keys"),
                ));
            }
        }
        Ok(())
    }

    /// Checks every cross-field rule and range the types can't express.
    pub fn validate(&self) -> Result<(), ConfigError> {
        self.validate_key_types()?;
        // PHP's strict check: `UTC` or a canonical name `DateTimeZone::listIdentifiers()` lists.
        if let Some(zone) = self.timezone.as_deref().map(str::trim).filter(|zone| !zone.is_empty())
            && !crate::time::is_zone(zone)
        {
            return Err(ConfigError::invalid("WORKFLOWS_TIMEZONE", zone, "an IANA timezone"));
        }
        for (key, duration, min, max) in [
            ("WORKFLOWS_ENGINE_LEASE", &self.engine_lease, 60, 86_400),
            ("WORKFLOWS_ENGINE_REQUEUE_AFTER", &self.engine_requeue_after, 60, 86_400),
            ("WORKFLOWS_WAKE_CLAIM_TTL", &self.wake_claim_ttl, 60, 86_400),
            ("WORKFLOWS_IDEMPOTENCY_TTL", &self.idempotency_ttl, 60, 366 * 86_400),
            ("WORKFLOWS_SCHEDULE_CATCH_UP", &self.schedule_catch_up, 60, 86_400),
            (
                "WORKFLOWS_APPROVAL_EXPIRY_GRACE",
                &self.approval_expiry_grace,
                0,
                86_400,
            ),
            (
                "WORKFLOWS_PRUNE_INSTANCES_AFTER",
                &self.prune_instances_after,
                3600,
                10 * 365 * 86_400,
            ),
            (
                "WORKFLOWS_PRUNE_DRY_RUNS_AFTER",
                &self.prune_dry_runs_after,
                3600,
                10 * 365 * 86_400,
            ),
        ] {
            let seconds = duration.total_seconds();
            if seconds < min || seconds > max {
                return Err(ConfigError::invalid(
                    key,
                    duration,
                    format!("a duration between {min}s and {max}s"),
                ));
            }
        }
        if self.retry_max_attempts.get() > self.retry_max_attempts_cap.get() {
            return Err(ConfigError::invalid(
                "WORKFLOWS_RETRY_MAX_ATTEMPTS",
                self.retry_max_attempts,
                format!(
                    "at most WORKFLOWS_RETRY_MAX_ATTEMPTS_CAP ({})",
                    self.retry_max_attempts_cap
                ),
            ));
        }
        if !(0.0..=1.0).contains(&self.retry_jitter) || self.retry_jitter.is_nan() {
            return Err(ConfigError::invalid(
                "WORKFLOWS_RETRY_JITTER",
                self.retry_jitter,
                "a number between 0.0 and 1.0",
            ));
        }
        let prefix = Regex::new(r"^x-[a-z0-9]+(?:-[a-z0-9]+)*-$").ok();
        for value in self.extension_prefixes() {
            if !prefix.as_ref().is_some_and(|pattern| pattern.is_match(&value)) {
                return Err(ConfigError::invalid(
                    "WORKFLOWS_SCHEMA_EXTENSION_PREFIXES",
                    &value,
                    "prefixes of x-, lowercase letters, digits and dashes, ending in a dash",
                ));
            }
        }
        if self.webhooks_prefix.trim_matches('/').is_empty() {
            return Err(ConfigError::invalid("WORKFLOWS_WEBHOOKS_PREFIX", "", "a route prefix"));
        }
        Ok(())
    }
}

/// A comma list of backoff seconds (0 – 86 400 each).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Backoff(pub Vec<i64>);

impl FromStr for Backoff {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let mut seconds = Vec::new();
        for item in value.split(',').map(str::trim).filter(|item| !item.is_empty()) {
            match item.parse::<i64>() {
                Ok(number) if (0..=86_400).contains(&number) => seconds.push(number),
                _ => return Err(format!("expected seconds between 0 and 86400, got [{item}]")),
            }
        }
        Ok(Self(seconds))
    }
}

impl From<&str> for Backoff {
    /// A default written in code.
    ///
    /// # Panics
    ///
    /// On an invalid default: a bug in the package.
    fn from(value: &str) -> Self {
        value.parse().unwrap_or_else(|error| panic!("{error}"))
    }
}

impl fmt::Display for Backoff {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let items: Vec<String> = self.0.iter().map(ToString::to_string).collect();
        formatter.write_str(&items.join(","))
    }
}

/// The start limit per definition per minute: a number (1 – 1 000 000), or none (`off`, `none`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StartLimit(pub Option<i64>);

impl FromStr for StartLimit {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let value = value.trim();
        if ["off", "none", "false"]
            .iter()
            .any(|word| value.eq_ignore_ascii_case(word))
        {
            return Ok(Self(None));
        }
        match value.parse::<i64>() {
            Ok(limit) if (1..=1_000_000).contains(&limit) => Ok(Self(Some(limit))),
            _ => Err(format!("expected 1 – 1000000 or off, got [{value}]")),
        }
    }
}

impl From<&str> for StartLimit {
    /// A default written in code.
    ///
    /// # Panics
    ///
    /// On an invalid default: a bug in the package.
    fn from(value: &str) -> Self {
        value.parse().unwrap_or_else(|error| panic!("{error}"))
    }
}

impl fmt::Display for StartLimit {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(limit) => write!(formatter, "{limit}"),
            None => formatter.write_str("off"),
        }
    }
}

/// Step type key → ability (`set_field=update,acme.task=createTask`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Abilities(pub BTreeMap<String, String>);

impl FromStr for Abilities {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let mut map = BTreeMap::new();
        for item in value.split(',').map(str::trim).filter(|item| !item.is_empty()) {
            let Some((key, ability)) = item.split_once('=') else {
                return Err(format!("expected type=ability, got [{item}]"));
            };
            let (key, ability) = (key.trim(), ability.trim());
            if key.is_empty() || ability.is_empty() {
                return Err(format!("expected type=ability, got [{item}]"));
            }
            map.insert(key.to_owned(), ability.to_owned());
        }
        Ok(Self(map))
    }
}

impl From<&str> for Abilities {
    /// A default written in code.
    ///
    /// # Panics
    ///
    /// On an invalid default: a bug in the package.
    fn from(value: &str) -> Self {
        value.parse().unwrap_or_else(|error| panic!("{error}"))
    }
}

impl fmt::Display for Abilities {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let items: Vec<String> = self.0.iter().map(|(key, ability)| format!("{key}={ability}")).collect();
        formatter.write_str(&items.join(","))
    }
}

/// ISO weekday numbers (1 = Monday … 7 = Sunday), duplicates dropped, in order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Weekdays(pub Vec<i8>);

impl FromStr for Weekdays {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let mut days: Vec<i8> = Vec::new();
        for item in value.split(',').map(str::trim).filter(|item| !item.is_empty()) {
            match item.parse::<i8>() {
                Ok(day) if (1..=7).contains(&day) => {
                    if !days.contains(&day) {
                        days.push(day);
                    }
                }
                _ => return Err(format!("expected ISO weekdays 1 – 7, got [{item}]")),
            }
        }
        Ok(Self(days))
    }
}

impl From<&str> for Weekdays {
    /// A default written in code.
    ///
    /// # Panics
    ///
    /// On an invalid default: a bug in the package.
    fn from(value: &str) -> Self {
        value.parse().unwrap_or_else(|error| panic!("{error}"))
    }
}

impl fmt::Display for Weekdays {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let items: Vec<String> = self.0.iter().map(ToString::to_string).collect();
        formatter.write_str(&items.join(","))
    }
}

/// What happens to running instances of a deleted subject.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OnDeleted {
    /// Cancel them (`cancel`, the default).
    #[default]
    Cancel,
    /// Leave them (`keep`): they fail `subject_missing` when they next need it.
    Keep,
}

impl FromStr for OnDeleted {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "cancel" => Ok(Self::Cancel),
            "keep" => Ok(Self::Keep),
            other => Err(format!("expected cancel or keep, got [{other}]")),
        }
    }
}

impl From<&str> for OnDeleted {
    /// A default written in code.
    ///
    /// # Panics
    ///
    /// On an invalid default: a bug in the package.
    fn from(value: &str) -> Self {
        value.parse().unwrap_or_else(|error| panic!("{error}"))
    }
}

impl fmt::Display for OnDeleted {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Cancel => "cancel",
            Self::Keep => "keep",
        })
    }
}

/// The inbox context of `notify` steps and escalations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NotificationContext {
    /// The instance owner (`owner`, the default).
    #[default]
    Owner,
    /// None (`off`, `none`, `false`): the 1.2 behaviour.
    Off,
    /// The `ResolvesNotificationContext` bound in the container (`custom`).
    Custom,
}

impl FromStr for NotificationContext {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "owner" => Ok(Self::Owner),
            "off" | "none" | "false" => Ok(Self::Off),
            "custom" => Ok(Self::Custom),
            other => Err(format!("expected owner, off or custom, got [{other}]")),
        }
    }
}

impl From<&str> for NotificationContext {
    /// A default written in code.
    ///
    /// # Panics
    ///
    /// On an invalid default: a bug in the package.
    fn from(value: &str) -> Self {
        value.parse().unwrap_or_else(|error| panic!("{error}"))
    }
}

impl fmt::Display for NotificationContext {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Owner => "owner",
            Self::Off => "off",
            Self::Custom => "custom",
        })
    }
}

/// The webhooks inbound handler alias, or none (`off`, `false`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HandlerAlias(pub Option<String>);

impl FromStr for HandlerAlias {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let value = value.trim();
        if value.eq_ignore_ascii_case("off") || value.eq_ignore_ascii_case("false") {
            return Ok(Self(None));
        }
        let valid = Regex::new(r"^[a-z0-9][a-z0-9_.-]{0,99}$").is_ok_and(|pattern| pattern.is_match(value));
        if !valid {
            return Err("expected a handler alias (a-z, 0-9, _ . -), or off to register none".to_owned());
        }
        Ok(Self(Some(value.to_owned())))
    }
}

impl From<&str> for HandlerAlias {
    /// A default written in code.
    ///
    /// # Panics
    ///
    /// On an invalid default: a bug in the package.
    fn from(value: &str) -> Self {
        value.parse().unwrap_or_else(|error| panic!("{error}"))
    }
}

impl fmt::Display for HandlerAlias {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.0.as_deref().unwrap_or("off"))
    }
}

/// A trimmed, non-blank setting.
fn blank(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

/// `value` (`bigint`, `uuid` or `ulid`) must be `compiled`, the type this build stores.
fn compiled_key_type(key: &str, value: &str, compiled: &str, features: &str) -> Result<(), ConfigError> {
    let given = value.to_ascii_lowercase();
    if !matches!(given.as_str(), "bigint" | "uuid" | "ulid") {
        return Err(ConfigError::invalid(key, value, "bigint, uuid or ulid"));
    }
    if given != compiled {
        return Err(ConfigError::invalid(
            key,
            value,
            format!("{compiled}, the type this build stores (enable the `{features}` feature for another)"),
        ));
    }
    Ok(())
}

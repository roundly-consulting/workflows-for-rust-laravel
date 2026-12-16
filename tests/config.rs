//! The configuration, as the PHP twin's `Unit/ConfigSchemaTest` and the invalid-key half of
//! `EngineTest`: each setting parses, prints and refuses invalid values, naming its key.

use workflows_for_rust_laravel::WorkflowsConfig;
use workflows_for_rust_laravel::config::{
    Abilities, Backoff, HandlerAlias, NotificationContext, OnDeleted, StartLimit, Weekdays,
};

#[test]
fn the_setting_types_are_nameable_and_parse() {
    assert_eq!("30, 120,600".parse::<Backoff>(), Ok(Backoff(vec![30, 120, 600])));
    assert!("x".parse::<Backoff>().is_err());
    assert!("90000".parse::<Backoff>().is_err());
    assert_eq!(Backoff::from("1,2").to_string(), "1,2");

    assert_eq!("off".parse::<StartLimit>(), Ok(StartLimit(None)));
    assert_eq!("NONE".parse::<StartLimit>(), Ok(StartLimit(None)));
    assert_eq!(" 5 ".parse::<StartLimit>(), Ok(StartLimit(Some(5))));
    assert!("lots".parse::<StartLimit>().is_err());
    assert!("0".parse::<StartLimit>().is_err());
    assert_eq!(StartLimit::from("off").to_string(), "off");
    assert_eq!(StartLimit::from("7").to_string(), "7");

    let abilities = "set_field=update, acme.task=createTask"
        .parse::<Abilities>()
        .expect("abilities");
    assert_eq!(abilities.0.get("acme.task").map(String::as_str), Some("createTask"));
    assert!("x".parse::<Abilities>().is_err());
    assert!("=x".parse::<Abilities>().is_err());
    assert_eq!(Abilities::from("a=b").to_string(), "a=b");

    assert_eq!("1,2,2,5".parse::<Weekdays>(), Ok(Weekdays(vec![1, 2, 5])));
    assert!("9".parse::<Weekdays>().is_err());
    assert_eq!(Weekdays::from("1,7").to_string(), "1,7");

    assert_eq!(" Keep ".parse::<OnDeleted>(), Ok(OnDeleted::Keep));
    assert!("explode".parse::<OnDeleted>().is_err());
    assert_eq!(OnDeleted::from("cancel").to_string(), "cancel");
    assert_eq!(OnDeleted::Keep.to_string(), "keep");

    assert_eq!("none".parse::<NotificationContext>(), Ok(NotificationContext::Off));
    assert_eq!("custom".parse::<NotificationContext>(), Ok(NotificationContext::Custom));
    assert!("x".parse::<NotificationContext>().is_err());
    for context in ["owner", "off", "custom"] {
        assert_eq!(NotificationContext::from(context).to_string(), context);
    }

    assert_eq!("off".parse::<HandlerAlias>(), Ok(HandlerAlias(None)));
    assert_eq!(
        "flows".parse::<HandlerAlias>(),
        Ok(HandlerAlias(Some("flows".to_owned())))
    );
    assert!("Bad Alias".parse::<HandlerAlias>().is_err());
    assert_eq!(HandlerAlias::from("off").to_string(), "off");
    assert_eq!(HandlerAlias::from("flows").to_string(), "flows");
}

/// The defaults, with the key settings this build stores (a string-key build refuses `bigint`).
fn defaults() -> WorkflowsConfig {
    WorkflowsConfig {
        key_type: workflows_for_rust_laravel::key_type().to_owned(),
        owner_key_type: Some(workflows_for_rust_laravel::owner_key_type().to_owned()),
        subject_key_type: Some(workflows_for_rust_laravel::subject_key_type().to_owned()),
        primary_key_type: workflows_for_rust_laravel::primary_key_type().to_owned(),
        ..WorkflowsConfig::default()
    }
}

/// A key type this build doesn't store for a setting holding `compiled`.
fn other(compiled: &str) -> String {
    if compiled == "bigint" { "uuid" } else { "bigint" }.to_owned()
}

fn refused(change: impl FnOnce(&mut WorkflowsConfig), key: &str) {
    let mut config = defaults();
    assert!(config.validate().is_ok(), "the defaults are valid");
    change(&mut config);
    let error = config.validate().expect_err(key);
    assert!(error.to_string().contains(key), "{error} names {key}");
}

#[test]
fn validation_names_the_invalid_key() {
    refused(
        |config| config.key_type = other(workflows_for_rust_laravel::key_type()),
        "WORKFLOWS_KEY_TYPE",
    );
    refused(
        |config| config.owner_key_type = Some(other(workflows_for_rust_laravel::owner_key_type())),
        "WORKFLOWS_OWNER_KEY_TYPE",
    );
    refused(
        |config| config.subject_key_type = Some("guid".to_owned()),
        "WORKFLOWS_SUBJECT_KEY_TYPE",
    );
    refused(
        |config| config.primary_key_type = other(workflows_for_rust_laravel::primary_key_type()),
        "WORKFLOWS_PRIMARY_KEY_TYPE",
    );
    refused(
        |config| config.timezone = Some("Mars/Base".to_owned()),
        "WORKFLOWS_TIMEZONE",
    );
    // PHP takes only the canonical names `DateTimeZone::listIdentifiers()` lists, plus UTC.
    for zone in ["US/Eastern", "europe/bratislava", "Etc/UTC"] {
        refused(|config| config.timezone = Some(zone.to_owned()), "WORKFLOWS_TIMEZONE");
    }
    refused(
        |config| config.engine_lease = "PT1S".parse().expect("duration"),
        "WORKFLOWS_ENGINE_LEASE",
    );
    refused(
        |config| config.engine_requeue_after = "P2D".parse().expect("duration"),
        "WORKFLOWS_ENGINE_REQUEUE_AFTER",
    );
    refused(
        |config| config.wake_claim_ttl = "PT1S".parse().expect("duration"),
        "WORKFLOWS_WAKE_CLAIM_TTL",
    );
    refused(
        |config| config.idempotency_ttl = "PT1S".parse().expect("duration"),
        "WORKFLOWS_IDEMPOTENCY_TTL",
    );
    refused(
        |config| config.schedule_catch_up = "P2D".parse().expect("duration"),
        "WORKFLOWS_SCHEDULE_CATCH_UP",
    );
    refused(
        |config| config.approval_expiry_grace = "P2D".parse().expect("duration"),
        "WORKFLOWS_APPROVAL_EXPIRY_GRACE",
    );
    refused(
        |config| config.prune_instances_after = "PT1M".parse().expect("duration"),
        "WORKFLOWS_PRUNE_INSTANCES_AFTER",
    );
    refused(
        |config| config.prune_dry_runs_after = "PT1M".parse().expect("duration"),
        "WORKFLOWS_PRUNE_DRY_RUNS_AFTER",
    );
    refused(
        |config| config.retry_max_attempts_cap = "2".parse().expect("cap"),
        "WORKFLOWS_RETRY_MAX_ATTEMPTS",
    );
    refused(|config| config.retry_jitter = 2.0, "WORKFLOWS_RETRY_JITTER");
    refused(|config| config.retry_jitter = f64::NAN, "WORKFLOWS_RETRY_JITTER");
    refused(
        |config| config.schema_extension_prefixes = vec!["opernity".to_owned()],
        "WORKFLOWS_SCHEMA_EXTENSION_PREFIXES",
    );
    refused(
        |config| config.webhooks_prefix = "/".to_owned(),
        "WORKFLOWS_WEBHOOKS_PREFIX",
    );
}

#[test]
fn reads_the_derived_settings() {
    let mut config = defaults();
    assert_eq!(config.default_timezone(), "UTC");
    // Blank falls back to the app's zone (PHP `app.timezone`), and to UTC when that names none.
    config.app_timezone = " Europe/Prague ".to_owned();
    assert_eq!(config.default_timezone(), "Europe/Prague");
    config.app_timezone = "Mars/Base".to_owned();
    assert_eq!(config.default_timezone(), "UTC");
    config.app_timezone = String::new();
    assert_eq!(config.default_timezone(), "UTC");
    // A backward-compatible link PHP accepts (`ALL_WITH_BC`), on every host: Ubuntu's tz database
    // ships without the links.
    config.app_timezone = "US/Eastern".to_owned();
    assert_eq!(config.default_timezone(), "US/Eastern");
    // Another spelling PHP's `new DateTimeZone` takes passes through as given, as in PHP.
    config.app_timezone = "europe/prague".to_owned();
    assert_eq!(config.default_timezone(), "europe/prague");
    config.app_timezone = "Europe/Prague".to_owned();
    config.timezone = Some(" Europe/Bratislava ".to_owned());
    assert_eq!(config.default_timezone(), "Europe/Bratislava");
    config.webhooks_prefix = "/hooks/".to_owned();
    assert_eq!(config.prefix(), "hooks");
    config.schema_extension_prefixes = vec![" x-opernity- ".to_owned(), String::new(), "x-workflows-".to_owned()];
    assert_eq!(config.extension_prefixes(), ["x-workflows-", "x-opernity-"]);
    assert!(config.validate().is_ok());
    config.sync_path = "/srv/flows".to_owned();
    assert_eq!(config.sync_dir(), std::path::PathBuf::from("/srv/flows"));
    config.sync_path = "flows".to_owned();
    assert_eq!(config.sync_dir(), std::path::PathBuf::from("flows"));
    assert_eq!(config.starts_per_minute(), Some(60));
    // Outside an app: the defaults, never a panic.
    assert_eq!(WorkflowsConfig::current().starts_per_minute(), Some(60));
}

/// Q38: a zone name resolves through PHP's lists and the bundled IANA database, never only the
/// host's: `US/Eastern` computes in New York, not UTC, on a host without the links.
#[test]
fn a_linked_zone_resolves_on_every_host() {
    let instant: laravel::time::Timestamp = "2026-01-15T12:00:00Z".parse().expect("instant");
    let offset = |name: &str| {
        instant
            .to_zoned_datetime(workflows_for_rust_laravel::time::zone(name))
            .offset()
            .seconds()
    };
    assert_eq!(offset("US/Eastern"), -5 * 3600);
    assert_eq!(offset("Europe/Bratislava"), 3600);
    assert_eq!(offset("Mars/Base"), 0);
}

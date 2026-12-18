//! The opening-hours bridge, as the PHP twin's `Bridges/OpeningHoursAndFormsTest` (calendar
//! half): `opening_hours:<name>` calendars at publish and run time, and their business time.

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
#![cfg(feature = "opening-hours")]

mod common;

use std::sync::Arc;

use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use opening_hours_for_rust_laravel::{OpeningHoursServiceProvider, opening_hours};
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Value, json};
use workflows_for_rust_laravel::calendars::BusinessCalendar;
use workflows_for_rust_laravel::contracts::ResolvesCalendarOwner;
use workflows_for_rust_laravel::enums::ValidationCode;
use workflows_for_rust_laravel::models::WorkflowInstance;
use workflows_for_rust_laravel::testing::assert_failed_with;
use workflows_for_rust_laravel::{WorkflowsError, async_trait, workflows};

use common::{Company, company, graph, node, published, r};

fn create() -> Application {
    with_calendars(common::configure())
}

fn calendars_gone() -> Application {
    with_calendars(common::configure_for_ddl("calendars_gone", common::provider()))
}

fn with_calendars(builder: laravel::foundation::ApplicationBuilder) -> Application {
    builder
        .with_providers(|providers| {
            providers.add(OpeningHoursServiceProvider::new());
        })
        .create()
}

fn short_search() -> Application {
    common::configure()
        .with_envs([("OPENING_HOURS_SEARCH_DAYS", "7")])
        .with_providers(|providers| {
            providers.add(OpeningHoursServiceProvider::new());
        })
        .create()
}

fn instant(text: &str) -> Timestamp {
    text.parse().expect("instant")
}

fn delay_on(calendar: &str) -> Value {
    graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node(
                "wait",
                "delay",
                json!({"for": {"amount": 1, "unit": "business_days", "calendar": calendar}}),
            ),
            node("done", "end", json!([])),
        ],
        &[("start", "wait", None), ("wait", "done", None)],
        json!({"timezone": "UTC"}),
    )
}

async fn sync(owner: &Company, payload: Value) -> laravel::Result<()> {
    opening_hours()
        .await?
        .sync_json(&r(owner), &payload, Some("office"), None)
        .await?;
    Ok(())
}

async fn start(owner: &Company) -> laravel::Result<WorkflowInstance> {
    workflows()
        .await
        .definition("wait", Some(r(owner)))
        .start(None)
        .dispatch()
        .await?
        .instance
        .ok_or_else(|| laravel::Error::msg("not started"))
}

fn days(names: &[&str], hours: &str) -> Value {
    let mut week = serde_json::Map::new();
    for name in names {
        week.insert((*name).to_owned(), json!([hours]));
    }
    Value::Object(week)
}

const WEEKDAYS: [&str; 5] = ["monday", "tuesday", "wednesday", "thursday", "friday"];

async fn hours(name: &str, week: Value, timezone: &str) -> laravel::Result<Arc<dyn BusinessCalendar>> {
    let owner = company(name).await?;
    sync(&owner, json!({"timezone": timezone, "week": week})).await?;
    Ok(workflows()
        .await
        .calendars()
        .find("opening_hours:office", Some(&r(&owner)), Some(timezone))
        .await?)
}

#[laravel::test(app = create)]
async fn reports_a_missing_opening_hours_calendar_at_publish_and_at_run_time(app: Application) -> laravel::Result<()> {
    app.travel_to(instant("2026-11-09T08:00:00Z"));
    let team = company("Acme").await?;
    let workflows = workflows().await;
    let report = workflows
        .versions()
        .validate(delay_on("opening_hours:office"), None, Some(r(&team)))
        .await?;
    assert!(report.has(ValidationCode::UnknownCalendar, Some("wait")));
    sync(
        &team,
        json!({"week": {"monday": ["09:00-17:00"], "tuesday": ["09:00-17:00"]}}),
    )
    .await?;
    published("wait", delay_on("opening_hours:office"), Some(r(&team)), None).await?;
    opening_hours().await?.delete(&r(&team), Some("office"), true).await?;
    assert_failed_with(&start(&team).await?, "calendar_missing", None).await;
    assert!(
        workflows
            .calendars()
            .names()
            .await
            .contains(&"opening_hours:*".to_owned())
    );
    let other = company("Other").await?;
    assert!(matches!(
        workflows
            .calendars()
            .find("opening_hours:office", Some(&r(&other)), None)
            .await,
        Err(WorkflowsError::UnknownCalendar { .. })
    ));
    Ok(())
}

#[laravel::test(app = create)]
async fn reads_business_time_off_an_opening_hours_calendar(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let calendar = hours(
        "Acme",
        json!({"monday": ["09:00-17:00"], "tuesday": ["09:00-17:00"]}),
        "UTC",
    )
    .await?;
    let monday = instant("2026-11-09T10:00:00Z");
    assert_eq!(calendar.timezone().iana_name(), Some("UTC"));
    assert!(calendar.is_business_day(laravel::time::civil::date(2026, 11, 9)));
    assert!(calendar.is_open_at(monday));
    assert_eq!(calendar.next_open(monday), Some(monday));
    assert_eq!(
        calendar.next_open(instant("2026-11-09T18:00:00Z")),
        Some(instant("2026-11-10T09:00:00Z"))
    );
    assert_eq!(calendar.next_close(monday), Some(instant("2026-11-09T17:00:00Z")));
    Ok(())
}

struct Owner(ModelRef);

#[async_trait]
impl ResolvesCalendarOwner for Owner {
    async fn calendar_owner(&self) -> Option<ModelRef> {
        Some(self.0.clone())
    }
}

#[laravel::test(app = create)]
async fn uses_the_configured_calendar_owner_for_app_wide_definitions(app: Application) -> laravel::Result<()> {
    let team = company("Acme").await?;
    sync(&team, json!({"week": {"monday": ["09:00-17:00"]}})).await?;
    app.swap_as(Arc::new(Owner(r(&team))) as Arc<dyn ResolvesCalendarOwner>);
    assert!(
        workflows()
            .await
            .versions()
            .validate(delay_on("opening_hours:office"), None, None)
            .await?
            .valid()
    );
    Ok(())
}

#[laravel::test(app = create)]
async fn adds_business_days_through_opening_hours_at_the_same_local_time(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let calendar = hours("Hours", days(&WEEKDAYS, "00:00-24:00"), "Europe/Bratislava").await?;
    let counts = calendar.counts_business_time().expect("counts");
    // Bratislava is UTC+1 in November.
    let vectors = [
        ("2026-11-06T14:00:00Z", 2, "2026-11-10T14:00:00Z"),
        ("2026-11-07T09:00:00Z", 2, "2026-11-10T09:00:00Z"),
        ("2026-11-09T09:00:00Z", 1, "2026-11-10T09:00:00Z"),
        ("2026-11-09T09:00:00Z", 5, "2026-11-16T09:00:00Z"),
        ("2026-11-07T09:00:00Z", 0, "2026-11-07T09:00:00Z"),
    ];
    for (from, days, expected) in vectors {
        assert_eq!(
            counts.add_business_days(instant(from), days)?,
            instant(expected),
            "{from} + {days}"
        );
    }
    Ok(())
}

#[laravel::test(app = create)]
async fn lands_on_a_valid_instant_across_dst_through_opening_hours(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let ny = hours("NY", days(&WEEKDAYS, "00:00-24:00"), "America/New_York").await?;
    let sunday = hours("Sunday", days(&["sunday"], "00:00-24:00"), "Europe/Bratislava").await?;
    let ny = ny.counts_business_time().expect("counts");
    let sunday = sunday.counts_business_time().expect("counts");
    // 02:30 EST → 02:30 EDT.
    assert_eq!(
        ny.add_business_days(instant("2027-03-12T07:30:00Z"), 1)?,
        instant("2027-03-15T06:30:00Z")
    );
    // 02:30 CET → 03:30 CEST (02:30 does not exist that night).
    assert_eq!(
        sunday.add_business_days(instant("2026-03-22T01:30:00Z"), 1)?,
        instant("2026-03-29T01:30:00Z")
    );
    // 02:30 CEST → the first 02:30 (+02:00) of the repeated hour.
    assert_eq!(
        sunday.add_business_days(instant("2026-10-18T00:30:00Z"), 1)?,
        instant("2026-10-25T00:30:00Z")
    );
    Ok(())
}

#[laravel::test(app = create)]
async fn consumes_only_open_time_for_business_hours(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let office = hours("Office", days(&WEEKDAYS, "09:00-17:00"), "UTC").await?;
    let always = hours("Always", days(&WEEKDAYS, "00:00-24:00"), "UTC").await?;
    let office = office.counts_business_time().expect("counts");
    let always = always.counts_business_time().expect("counts");
    let vectors = [
        ("2026-11-06T16:00:00Z", 7200, "2026-11-09T10:00:00Z"),
        ("2026-11-09T17:00:00Z", 1800, "2026-11-10T09:30:00Z"),
        ("2026-11-09T09:00:00Z", 3600, "2026-11-09T10:00:00Z"),
        ("2026-11-09T09:00:00Z", 0, "2026-11-09T09:00:00Z"),
    ];
    for (from, seconds, expected) in vectors {
        assert_eq!(
            office.add_business_time(instant(from), seconds)?,
            instant(expected),
            "{from}"
        );
    }
    assert_eq!(
        always.add_business_time(instant("2026-11-06T23:00:00Z"), 7200)?,
        instant("2026-11-09T01:00:00Z")
    );
    Ok(())
}

#[laravel::test(app = create)]
async fn maps_running_out_of_open_time_to_calendar_never_open(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let never = hours("Never", json!({}), "UTC").await?;
    let never = never.counts_business_time().expect("counts");
    let from = instant("2026-11-09T09:00:00Z");
    let days = never.add_business_days(from, 1).expect_err("never open");
    let time = never.add_business_time(from, 3600).expect_err("never open");
    assert_eq!(days.code(), "calendar_never_open");
    assert_eq!(time.code(), "calendar_never_open");
    Ok(())
}

#[laravel::test(app = short_search)]
async fn bounds_an_always_open_calendar_by_opening_hours_search_days(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let every = [
        "monday",
        "tuesday",
        "wednesday",
        "thursday",
        "friday",
        "saturday",
        "sunday",
    ];
    let always = hours("Always", days(&every, "00:00-24:00"), "UTC").await?;
    let always = always.counts_business_time().expect("counts");
    let from = instant("2026-11-09T00:00:00Z");
    assert_eq!(
        always.add_business_time(from, 3 * 86400)?,
        instant("2026-11-12T00:00:00Z")
    );
    assert!(always.add_business_time(from, 10 * 86400).is_err());
    assert!(always.add_business_days(from, 10).is_err());
    Ok(())
}

#[laravel::test(app = create)]
async fn fails_a_business_time_delay_with_calendar_never_open_at_run_time(app: Application) -> laravel::Result<()> {
    app.travel_to(instant("2026-11-09T08:00:00Z"));
    let team = company("Acme").await?;
    sync(&team, json!({"week": {"monday": ["09:00-17:00"]}})).await?;
    published("wait", delay_on("opening_hours:office"), Some(r(&team)), None).await?;
    sync(&team, json!({"week": {}})).await?;
    assert_failed_with(&start(&team).await?, "calendar_never_open", None).await;
    Ok(())
}

/// A7 / B20: a failed calendar lookup at run time is a retryable error, never the permanent
/// `calendar_missing`.
#[laravel::test(app = calendars_gone)]
async fn a_failing_calendar_lookup_retries_instead_of_failing_for_good(app: Application) -> laravel::Result<()> {
    common::fresh_for_ddl(&app).await;
    app.travel_to(instant("2026-11-09T08:00:00Z"));
    let team = company("Acme").await?;
    sync(
        &team,
        json!({"timezone": "UTC", "week": days(&WEEKDAYS, "09:00-17:00")}),
    )
    .await?;
    published("wait", delay_on("opening_hours:office"), Some(r(&team)), None).await?;
    laravel::db::query!("ALTER TABLE opening_hours_calendars RENAME TO opening_hours_gone")
        .unprepared()
        .await?;
    let instance = start(&team).await?;
    let fresh = WorkflowInstance::query()
        .filter(WorkflowInstance::id.eq(instance.id))
        .first()
        .await?
        .expect("instance");
    assert_ne!(fresh.failure_code.as_deref(), Some("calendar_missing"));
    assert_ne!(fresh.status, workflows_for_rust_laravel::enums::InstanceStatus::Failed);
    laravel::db::query!("ALTER TABLE opening_hours_gone RENAME TO opening_hours_calendars")
        .unprepared()
        .await?;
    Ok(())
}

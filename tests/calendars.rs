//! Host business calendars, as the PHP twin's `Unit/BusinessClockTest` (business hours on a
//! host calendar) and the calendar registry.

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

mod common;

use std::sync::Arc;

use laravel::testing::prelude::*;
use laravel::time::civil::{Date, Weekday};
use laravel::time::tz::TimeZone;
use laravel::time::{Timestamp, ToSpan};
use serde_json::{Value, json};
use workflows_for_rust_laravel::calendars::{BusinessCalendar, BusinessClock, CountsBusinessTime};
use workflows_for_rust_laravel::enums::WaitStatus;
use workflows_for_rust_laravel::models::WorkflowWait;
use workflows_for_rust_laravel::{WorkflowsError, workflows};

use common::{document, graph, node, published};

/// Open 09:00–17:00 UTC on weekdays.
struct Office;

fn weekday(date: Date) -> bool {
    !matches!(date.weekday(), Weekday::Saturday | Weekday::Sunday)
}

fn at(instant: Timestamp, hour: i8) -> Timestamp {
    instant
        .to_zoned_datetime(TimeZone::UTC)
        .date()
        .at(hour, 0, 0, 0)
        .to_zoned_datetime(TimeZone::UTC)
        .map_or(instant, |zoned| zoned.timestamp())
}

impl BusinessCalendar for Office {
    fn timezone(&self) -> TimeZone {
        TimeZone::UTC
    }

    fn is_business_day(&self, date: Date) -> bool {
        weekday(date)
    }

    fn is_open_at(&self, instant: Timestamp) -> bool {
        let zoned = instant.to_zoned_datetime(TimeZone::UTC);
        weekday(zoned.date()) && (9..17).contains(&zoned.hour())
    }

    fn next_open(&self, instant: Timestamp) -> Option<Timestamp> {
        if self.is_open_at(instant) {
            return Some(instant);
        }
        let hour = instant.to_zoned_datetime(TimeZone::UTC).hour();
        let mut day = if hour < 9 {
            at(instant, 9)
        } else {
            at(instant + 24.hours(), 9)
        };
        while !weekday(day.to_zoned_datetime(TimeZone::UTC).date()) {
            day += 24.hours();
        }
        Some(day)
    }

    fn next_close(&self, instant: Timestamp) -> Option<Timestamp> {
        self.is_open_at(instant).then(|| at(instant, 17))
    }
}

fn utc(text: &str) -> Timestamp {
    text.parse().expect("instant")
}

fn day_and_time(instant: Timestamp) -> String {
    instant
        .to_zoned_datetime(TimeZone::UTC)
        .strftime("%a %H:%M")
        .to_string()
}

fn app() -> Application {
    common::configure_with(common::provider().calendar("office", |_owner, _zone| async {
        Ok(Arc::new(Office) as Arc<dyn BusinessCalendar>)
    }))
    .create()
}

#[laravel::test(app = app)]
async fn consumes_only_open_time_for_business_hours(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let office = Office;
    let clock = BusinessClock::new(&office);
    // Fri 16:00 + 2h → Mon 10:00 (1h on Friday, the night and weekend skipped).
    assert_eq!(
        day_and_time(clock.add_business_time(utc("2026-11-06T16:00:00Z"), 7200)?),
        "Mon 10:00"
    );
    // Exactly at the close counts as closed: Mon 17:00 + 30m → Tue 09:30.
    assert_eq!(
        day_and_time(clock.add_business_time(utc("2026-11-09T17:00:00Z"), 1800)?),
        "Tue 09:30"
    );
    assert_eq!(
        day_and_time(clock.add_business_time(utc("2026-11-09T09:00:00Z"), 3600)?),
        "Mon 10:00"
    );
    assert_eq!(
        day_and_time(clock.add_business_time(utc("2026-11-09T09:00:00Z"), 0)?),
        "Mon 09:00"
    );
    // Business days keep the local time.
    assert_eq!(
        day_and_time(clock.add_business_days(utc("2026-11-06T15:00:00Z"), 2)?),
        "Tue 15:00"
    );
    assert!(format!("{clock:?}").contains("BusinessClock"));
    Ok(())
}

#[laravel::test(app = app)]
async fn registers_finds_and_suggests_calendars(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let calendars = workflows().await.calendars();
    assert!(calendars.names().await.contains(&"office".to_owned()));
    let office = calendars.find("office", None, Some("UTC")).await?;
    assert!(office.is_open_at(utc("2026-11-09T10:00:00Z")));
    assert!(office.counts_business_time().is_none());
    calendars
        .register("night", |_owner, _zone| async {
            Ok(Arc::new(Office) as Arc<dyn BusinessCalendar>)
        })
        .await;
    assert!(calendars.names().await.contains(&"night".to_owned()));
    assert!(calendars.find("night", None, None).await.is_ok());
    match calendars.find("ofice", None, None).await {
        Err(WorkflowsError::UnknownCalendar { suggestion, .. }) => assert_eq!(suggestion.as_deref(), Some("office")),
        other => panic!("expected unknown_calendar, got {:?}", other.map(|_| ())),
    }
    Ok(())
}

#[laravel::test(app = app)]
async fn delays_by_business_hours_on_a_host_calendar(app: Application) -> laravel::Result<()> {
    app.travel_to(utc("2026-11-06T16:00:00Z"));
    let flow = graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node(
                "later",
                "delay",
                json!({"for": {"amount": 2, "unit": "business_hours", "calendar": "office"}}),
            ),
            node("done", "end", json!([])),
        ],
        &[("start", "later", None), ("later", "done", None)],
        Value::Null,
    );
    let report = workflows()
        .await
        .versions()
        .validate(flow.clone(), Some("document".into()), None)
        .await?;
    assert!(report.valid(), "{report:?}");
    published("flow", flow, None, Some("document")).await?;
    common::start("flow", &document(None).await?).await?;
    let wait = WorkflowWait::query()
        .filter(WorkflowWait::status.eq(WaitStatus::Pending))
        .first()
        .await?
        .expect("wait");
    assert_eq!(wait.due_at, Some(utc("2026-11-09T10:00:00Z")));
    let unknown = graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node(
                "later",
                "delay",
                json!({"for": {"amount": 2, "unit": "business_hours", "calendar": "nowhere"}}),
            ),
            node("done", "end", json!([])),
        ],
        &[("start", "later", None), ("later", "done", None)],
        Value::Null,
    );
    assert!(
        !workflows()
            .await
            .versions()
            .validate(unknown, Some("document".into()), None)
            .await?
            .valid()
    );
    Ok(())
}

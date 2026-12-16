//! Scheduled triggers, as the PHP twin's `SchedulesTest`: due slots once, catch-up coalescing,
//! DST, presets, retired definitions and per-subject schedules.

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

mod common;

use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Value, json};
use workflows_for_rust_laravel::graph::build::{Trigger, When};
use workflows_for_rust_laravel::models::WorkflowInstance;
use workflows_for_rust_laravel::workflows;

use common::{Document, company, graph, node, published, r};

fn at(app: &Application, instant: &str) {
    app.travel_to(instant.parse::<Timestamp>().expect("instant"));
}

fn scheduled(cron: &str, timezone: &str) -> Value {
    graph(
        vec![
            node(
                "start",
                "trigger",
                json!({"trigger": "schedule", "cron": cron, "timezone": timezone}),
            ),
            node("done", "end", json!([])),
        ],
        &[("start", "done", None)],
        Value::Null,
    )
}

async fn schedules() -> laravel::Result<i64> {
    Ok(workflows().await.wake(None).await?.schedules)
}

async fn instances() -> laravel::Result<Vec<WorkflowInstance>> {
    WorkflowInstance::query()
        .order_by(WorkflowInstance::id.asc())
        .get()
        .await
}

#[laravel::test(app = common::create)]
async fn starts_each_due_slot_once_and_coalesces_missed_ones(app: Application) -> laravel::Result<()> {
    at(&app, "2026-11-09T08:00:00Z");
    published("daily", scheduled("*/10 * * * *", "UTC"), None, None).await?;

    at(&app, "2026-11-09T08:05:00Z");
    assert_eq!(schedules().await?, 0);
    at(&app, "2026-11-09T08:10:00Z");
    assert_eq!(schedules().await?, 1);
    assert_eq!(schedules().await?, 0);

    at(&app, "2026-11-09T08:52:00Z");
    assert_eq!(schedules().await?, 1);
    let slots: Vec<Value> = instances()
        .await?
        .iter()
        .map(|instance| instance.trigger_payload.clone().unwrap_or_default()["trigger"]["slot"].clone())
        .collect();
    assert_eq!(slots, [json!("2026-11-09T08:10"), json!("2026-11-09T08:50")]);

    at(&app, "2026-11-09T11:31:00Z");
    assert_eq!(schedules().await?, 1);

    at(&app, "2026-11-09T11:31:30Z");
    let workflows = workflows().await;
    workflows
        .definition("daily", None)
        .edit(scheduled("*/10 * * * *", "UTC"), None)
        .await?;
    workflows.definition("daily", None).publish(None).await?;
    assert_eq!(schedules().await?, 0);
    assert_eq!(instances().await?.len(), 3);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn runs_a_repeated_dst_hour_once_and_skips_a_missing_one(app: Application) -> laravel::Result<()> {
    at(&app, "2026-10-25T00:00:00Z");
    published("night", scheduled("30 2 * * *", "Europe/Bratislava"), None, None).await?;

    at(&app, "2026-10-25T00:30:00Z");
    assert_eq!(schedules().await?, 1);
    at(&app, "2026-10-25T01:30:00Z");
    assert_eq!(schedules().await?, 0);

    at(&app, "2027-03-28T00:00:00Z");
    let workflows = workflows().await;
    workflows
        .definition("night", None)
        .edit(scheduled("30 2 * * *", "Europe/Bratislava"), None)
        .await?;
    workflows.definition("night", None).publish(None).await?;
    for time in ["00:30", "01:00", "01:30", "02:00"] {
        at(&app, &format!("2027-03-28T{time}:00Z"));
        schedules().await?;
    }
    assert_eq!(instances().await?.len(), 1);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn runs_presets_and_skips_retired_definitions(app: Application) -> laravel::Result<()> {
    at(&app, "2026-11-09T08:00:00Z");
    published(
        "weekday",
        graph(
            vec![
                node(
                    "start",
                    "trigger",
                    json!({"trigger": "schedule", "preset": {"every": "weekday", "at": "09:00"}}),
                ),
                node("done", "end", json!([])),
            ],
            &[("start", "done", None)],
            Value::Null,
        ),
        None,
        None,
    )
    .await?;
    at(&app, "2026-11-09T09:00:00Z");
    assert_eq!(schedules().await?, 1);
    workflows().await.definition("weekday", None).retire().await?;
    at(&app, "2026-11-10T09:00:00Z");
    assert_eq!(schedules().await?, 0);
    Ok(())
}

async fn document_of(company: Option<i64>, urgent: bool) -> laravel::Result<Document> {
    create!(Document {
        company_id: company,
        title: Some("Doc".to_owned()),
        urgent: Some(urgent)
    })
    .await
}

#[laravel::test(app = common::create)]
async fn starts_one_instance_per_matching_subject_per_slot(app: Application) -> laravel::Result<()> {
    at(&app, "2026-11-09T08:00:00Z");
    let acme = company("Acme").await?;
    let globex = company("Globex").await?;
    let urgent = document_of(Some(acme.id), true).await?;
    document_of(Some(acme.id), false).await?;
    document_of(Some(globex.id), true).await?;
    let later = document_of(Some(acme.id), true).await?;
    published(
        "chase",
        graph(
            vec![
                node(
                    "start",
                    "trigger",
                    json!({"trigger": "schedule", "cron": "0 9 * * *", "timezone": "UTC", "for_each": {"where": {"field": "subject.urgent", "op": "equals", "value": true}, "limit": 5}}),
                ),
                node("done", "end", json!([])),
            ],
            &[("start", "done", None)],
            Value::Null,
        ),
        Some(r(&acme)),
        Some("document"),
    )
    .await?;

    at(&app, "2026-11-09T09:00:00Z");
    assert_eq!(schedules().await?, 2);
    let subjects: Vec<Option<i64>> = instances().await?.iter().map(|instance| instance.subject_id).collect();
    assert_eq!(subjects, [Some(urgent.id), Some(later.id)]);
    assert_eq!(schedules().await?, 0);

    at(&app, "2026-11-10T09:00:00Z");
    assert_eq!(schedules().await?, 2);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn caps_a_per_subject_schedule_and_refuses_it_without_a_subject_type(app: Application) -> laravel::Result<()> {
    at(&app, "2026-11-09T08:00:00Z");
    for _ in 0..3 {
        document_of(None, false).await?;
    }
    let capped = |trigger: Value| {
        graph(
            vec![node("start", "trigger", trigger), node("done", "end", json!([]))],
            &[("start", "done", None)],
            Value::Null,
        )
    };
    published(
        "chase",
        capped(json!({"trigger": "schedule", "cron": "0 9 * * *", "for_each": {"limit": 2}})),
        None,
        Some("document"),
    )
    .await?;
    at(&app, "2026-11-09T09:00:00Z");
    assert_eq!(schedules().await?, 2);

    let versions = workflows().await.versions();
    assert!(
        !versions
            .validate(
                capped(json!({"trigger": "schedule", "cron": "0 9 * * *", "for_each": {"limit": 2}})),
                None,
                None
            )
            .await?
            .valid()
    );
    assert!(
        !versions
            .validate(
                capped(json!({"trigger": "manual", "for_each": {"limit": 2}})),
                Some("document".into()),
                None
            )
            .await?
            .valid()
    );
    assert_eq!(
        Value::from(
            Trigger::schedule(Some("0 9 * * *"), None, None)
                .for_each(Some(When::field("subject.urgent").equals(true)), Some(10))
        ),
        json!({"trigger": "schedule", "cron": "0 9 * * *", "for_each": {"where": {"field": "subject.urgent", "op": "equals", "value": true}, "limit": 10}})
    );
    Ok(())
}

/// Open every day, all day.
struct AllWeek;

impl workflows_for_rust_laravel::calendars::BusinessCalendar for AllWeek {
    fn timezone(&self) -> laravel::time::tz::TimeZone {
        laravel::time::tz::TimeZone::UTC
    }

    fn is_business_day(&self, _date: laravel::time::civil::Date) -> bool {
        true
    }

    fn is_open_at(&self, _instant: Timestamp) -> bool {
        true
    }

    fn next_open(&self, instant: Timestamp) -> Option<Timestamp> {
        Some(instant)
    }

    fn next_close(&self, _instant: Timestamp) -> Option<Timestamp> {
        None
    }
}

/// Owner Q21: a `for_each` filter's `{relative}` business duration counts on the graph's
/// calendar, as PHP's `EvaluateSchedulesAction` now does.
#[laravel::test(app = common::create)]
async fn a_per_subject_filter_counts_on_the_graph_calendar(app: Application) -> laravel::Result<()> {
    workflows()
        .await
        .calendars()
        .register("all_week", |_owner, _zone| async {
            Ok(std::sync::Arc::new(AllWeek)
                as std::sync::Arc<
                    dyn workflows_for_rust_laravel::calendars::BusinessCalendar,
                >)
        })
        .await;
    at(&app, "2026-11-06T08:00:00Z");
    // Due on Sunday: before Monday 09:00 (weekdays), not before Saturday 09:00 (the graph's).
    create!(Document {
        title: Some("Doc".to_owned()),
        due_on: Some("2026-11-08T00:00:00Z".parse::<Timestamp>().expect("instant"))
    })
    .await?;
    published(
        "chase",
        graph(
            vec![
                node(
                    "start",
                    "trigger",
                    json!({"trigger": "schedule", "cron": "0 9 * * *", "timezone": "UTC", "for_each": {"where": {"field": "subject.due_on", "op": "before", "value": {"relative": {"amount": 1, "unit": "business_days"}}}}}),
                ),
                node("done", "end", json!([])),
            ],
            &[("start", "done", None)],
            json!({"calendar": "all_week"}),
        ),
        None,
        Some("document"),
    )
    .await?;
    at(&app, "2026-11-06T09:00:00Z");
    assert_eq!(schedules().await?, 0);
    Ok(())
}

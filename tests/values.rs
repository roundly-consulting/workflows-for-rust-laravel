//! Field values: the PHP `FieldReader` normalisation per field type, PHP truthiness, date
//! parsing and path resolution against a scope.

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

use std::collections::BTreeMap;
use std::sync::Arc;

use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value, json};
use workflows_for_rust_laravel::calendars::BusinessCalendar;
use workflows_for_rust_laravel::enums::FieldType;
use workflows_for_rust_laravel::values::{
    Outputs, Resolved, ValueScope, calendar_date, date, is_ref, is_relative, normalize, path, resolve, resolve_map,
    truthy, type_of,
};
use workflows_for_rust_laravel::workflows;

fn utc() -> laravel::time::tz::TimeZone {
    laravel::time::tz::TimeZone::UTC
}

fn now() -> Timestamp {
    "2026-11-04T10:00:00Z".parse().expect("instant")
}

async fn norm(value: Value, kind: FieldType) -> Resolved {
    normalize(Resolved::Json(value), kind, &utc()).await
}

#[laravel::test(app = common::create)]
async fn normalises_each_field_type_as_php_does(app: Application) -> laravel::Result<()> {
    let _ = &app;
    assert_eq!(
        norm(json!("+12.500"), FieldType::Decimal).await,
        Resolved::Json(json!("12.5"))
    );
    assert_eq!(norm(json!("abc"), FieldType::Decimal).await, Resolved::Null);
    assert_eq!(norm(json!("7"), FieldType::Integer).await, Resolved::Json(json!(7)));
    assert_eq!(norm(json!(" 7.9 "), FieldType::Integer).await, Resolved::Json(json!(7)));
    assert_eq!(norm(json!(-3.7), FieldType::Integer).await, Resolved::Json(json!(-3)));
    assert_eq!(norm(json!("x"), FieldType::Integer).await, Resolved::Null);
    assert_eq!(norm(json!([1]), FieldType::Integer).await, Resolved::Null);
    assert_eq!(norm(json!(true), FieldType::Boolean).await, Resolved::Json(json!(true)));
    assert_eq!(norm(json!("0"), FieldType::Boolean).await, Resolved::Json(json!(false)));
    assert_eq!(norm(json!(2), FieldType::Boolean).await, Resolved::Json(json!(true)));
    assert_eq!(norm(json!([]), FieldType::Boolean).await, Resolved::Null);
    assert_eq!(
        norm(json!([1, 2]), FieldType::List).await,
        Resolved::Json(json!([1, 2]))
    );
    assert_eq!(
        norm(json!({"a": 1, "b": 2}), FieldType::List).await,
        Resolved::Json(json!([1, 2]))
    );
    assert_eq!(norm(json!("x"), FieldType::List).await, Resolved::Null);
    assert_eq!(norm(json!(5), FieldType::String).await, Resolved::Json(json!("5")));
    assert_eq!(norm(json!({"a": 1}), FieldType::Text).await, Resolved::Null);
    assert_eq!(norm(Value::Null, FieldType::String).await, Resolved::Null);
    assert_eq!(
        normalize(Resolved::Null, FieldType::String, &utc()).await,
        Resolved::Null
    );
    assert!(matches!(
        norm(json!("2026-11-04"), FieldType::Date).await,
        Resolved::Date(_)
    ));
    assert!(matches!(
        norm(json!("2026-11-04T08:30:00Z"), FieldType::Datetime).await,
        Resolved::Date(_)
    ));
    assert_eq!(norm(json!("not a date"), FieldType::Datetime).await, Resolved::Null);
    // An unknown user id reads as nobody.
    assert_eq!(norm(json!(999), FieldType::Party).await, Resolved::Null);

    let user = ModelRef::new("user", 1);
    assert_eq!(
        normalize(Resolved::Model(user.clone()), FieldType::Party, &utc()).await,
        Resolved::Model(user.clone())
    );
    assert_eq!(
        normalize(Resolved::Model(user), FieldType::String, &utc()).await,
        Resolved::Null
    );

    let instant = now().to_zoned_datetime(utc());
    let midnight = "2026-11-04T00:00:00Z"
        .parse::<Timestamp>()
        .expect("instant")
        .to_zoned_datetime(utc());
    assert!(matches!(
        normalize(Resolved::Date(midnight), FieldType::Date, &utc()).await,
        Resolved::Date(_)
    ));
    assert!(matches!(
        normalize(Resolved::Date(instant.clone()), FieldType::Date, &utc()).await,
        Resolved::Date(_)
    ));
    assert!(matches!(
        normalize(Resolved::Date(instant.clone()), FieldType::Datetime, &utc()).await,
        Resolved::Date(_)
    ));
    assert_eq!(
        normalize(Resolved::Date(instant), FieldType::String, &utc()).await,
        Resolved::Json(json!("2026-11-04T10:00:00+00:00"))
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn applies_php_truthiness_and_parses_dates(app: Application) -> laravel::Result<()> {
    let _ = &app;
    for (value, expected) in [
        (json!(true), true),
        (json!(0), false),
        (json!(0.5), true),
        (json!(""), false),
        (json!("0"), false),
        (json!("a"), true),
        (json!([]), false),
        (json!([1]), true),
        (json!({}), false),
        (json!({"a": 1}), true),
        (Value::Null, false),
    ] {
        assert_eq!(truthy(&value), expected, "{value}");
    }
    assert!(calendar_date(&json!("2026-11-04 00:00"), &utc()).is_some());
    assert!(calendar_date(&json!("2026-11-04T10:00:00Z"), &utc()).is_some());
    assert!(date(&json!(""), &utc()).is_none());
    assert!(date(&json!(5), &utc()).is_none());
    assert!(is_ref(&json!({"ref": "subject.title"})));
    assert!(!is_ref(&json!({"ref": 1})));
    assert!(is_relative(&json!({"relative": "P1D"})));
    assert!(!is_relative(&json!({"relative": "P1D", "x": 1})));
    assert_eq!(Resolved::Json(json!(1)).json(), Some(&json!(1)));
    assert_eq!(Resolved::Null.json(), None);
    assert_eq!(Resolved::from(json!("x")), Resolved::Json(json!("x")));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn resolves_paths_refs_and_relative_durations_against_a_scope(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let mut scope = ValueScope::empty(now(), "UTC");
    scope.input = json!({"note": "hi", "who": 999})
        .as_object()
        .cloned()
        .unwrap_or_default();
    scope.trigger = json!({"order": {"id": 5}}).as_object().cloned().unwrap_or_default();
    scope.input_types = BTreeMap::from([
        ("who".to_owned(), FieldType::Party),
        ("note".to_owned(), FieldType::String),
    ]);
    let mut outputs = BTreeMap::new();
    outputs.insert(
        "task".to_owned(),
        json!({"task_id": 3}).as_object().cloned().unwrap_or_default(),
    );
    scope.outputs = Outputs::new(outputs);
    scope.outputs.set("other", Map::new());
    assert!(format!("{scope:?}").contains("UTC"));

    assert!(matches!(path("now", &scope).await?, Resolved::Date(_)));
    assert_eq!(path("input.note", &scope).await?, Resolved::Json(json!("hi")));
    assert_eq!(path("input.missing", &scope).await?, Resolved::Null);
    assert_eq!(path("input.who", &scope).await?, Resolved::Null);
    assert_eq!(path("trigger.order.id", &scope).await?, Resolved::Json(json!(5)));
    assert_eq!(
        path("steps.task.output.task_id", &scope).await?,
        Resolved::Json(json!(3))
    );
    assert_eq!(
        path("steps.task.output", &scope).await?,
        Resolved::Json(json!({"task_id": 3}))
    );
    assert_eq!(path("steps.lost.output", &scope).await?, Resolved::Null);
    assert_eq!(path("steps.task.input", &scope).await?, Resolved::Null);
    assert_eq!(path("subject.title", &scope).await?, Resolved::Null);
    assert_eq!(path("owner.plan", &scope).await?, Resolved::Null);
    assert_eq!(path("input", &scope).await?, Resolved::Null);
    assert_eq!(path("elsewhere", &scope).await?, Resolved::Null);
    assert_eq!(type_of("input.who", &scope), Some(FieldType::Party));
    assert_eq!(type_of("input.lost", &scope), None);

    assert_eq!(
        resolve(&json!({"ref": "input.note"}), &scope).await?,
        Resolved::Json(json!("hi"))
    );
    assert!(matches!(
        resolve(&json!({"relative": "P1D"}), &scope).await?,
        Resolved::Date(_)
    ));
    assert_eq!(resolve(&json!({"relative": "nope"}), &scope).await?, Resolved::Null);
    assert_eq!(resolve(&json!(4), &scope).await?, Resolved::Json(json!(4)));
    let map = json!({"a": {"ref": "input.note"}, "b": 2})
        .as_object()
        .cloned()
        .unwrap_or_default();
    let resolved = resolve_map(&map, &scope.at(now())).await?;
    assert_eq!(resolved["a"], Resolved::Json(json!("hi")));
    assert_eq!(resolved["b"], Resolved::Json(json!(2)));

    let plain = Resolved::Model(ModelRef::new("document", 4)).plain().await;
    assert_eq!(plain, json!({"id": 4, "type": "document"}));
    assert_eq!(Resolved::Null.plain().await, Value::Null);
    assert_eq!(
        Resolved::Date(now().to_zoned_datetime(utc())).plain().await,
        json!("2026-11-04T10:00:00+00:00")
    );
    Ok(())
}

/// Open every day, all day: one business day after a Friday is the Saturday.
struct AllWeek;

impl BusinessCalendar for AllWeek {
    fn timezone(&self) -> laravel::time::tz::TimeZone {
        utc()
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

/// Owner Q21 (2026-12-16; reverts A25): a `{relative}` business duration without its own
/// `calendar` counts on the graph's default calendar, and PHP now does the same.
#[laravel::test(app = common::create)]
async fn a_relative_business_duration_counts_on_the_graph_calendar(app: Application) -> laravel::Result<()> {
    let _ = &app;
    workflows()
        .await
        .calendars()
        .register("all_week", |_owner, _zone| async {
            Ok(Arc::new(AllWeek) as Arc<dyn BusinessCalendar>)
        })
        .await;
    let friday = "2026-11-06T10:00:00Z"
        .parse::<laravel::time::Timestamp>()
        .expect("instant");
    let relative = json!({"relative": {"amount": 1, "unit": "business_days"}});
    let mut scope = ValueScope::empty(friday, "UTC");
    let day = |resolved: Resolved| {
        let Resolved::Date(at) = resolved else {
            panic!("a date: {resolved:?}");
        };
        at.strftime("%a %H:%M").to_string()
    };
    assert_eq!(day(resolve(&relative, &scope).await?), "Mon 10:00");
    scope.calendar = Some("all_week".to_owned());
    assert_eq!(day(resolve(&relative, &scope).await?), "Sat 10:00");
    // The value's own calendar still wins.
    let own = json!({"relative": {"amount": 1, "unit": "business_days", "calendar": "weekdays"}});
    assert_eq!(day(resolve(&own, &scope).await?), "Mon 10:00");
    Ok(())
}

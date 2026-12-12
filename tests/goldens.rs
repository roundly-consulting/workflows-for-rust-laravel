//! The wire and storage contracts, against the PHP twin's fixtures
//! (`tests/goldens/contract`, copied byte-identical by `./parity.sh`).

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
#![cfg_attr(any(feature = "uuid-ids", feature = "ulid-ids"), allow(unused_imports, dead_code))]

mod common;

use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Map, Value, json};
use workflows_for_rust_laravel::schedule::CronExpression;
use workflows_for_rust_laravel::subjects::host;
use workflows_for_rust_laravel::time::Duration;
use workflows_for_rust_laravel::{failure, graph, resources, schema, workflows};

use common::{golden, published};

fn pretty(value: &Value) -> String {
    let mut text = serde_json::to_string_pretty(value).unwrap_or_default();
    text.push('\n');
    text
}

/// Asserts `actual == expected`, leaving both under `target/golden-diff/` when they differ.
fn same(actual: &Value, expected: &Value, name: &str) {
    if actual != expected {
        let dir = format!("{}/target/golden-diff", common::DIR);
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(format!("{dir}/{name}.actual.json"), pretty(actual));
        let _ = std::fs::write(format!("{dir}/{name}.expected.json"), pretty(expected));
    }
    assert!(
        actual == expected,
        "{name} differs from the PHP golden (see target/golden-diff)"
    );
}

fn freeze(app: &Application, at: &str) {
    app.travel_to(at.parse::<Timestamp>().unwrap_or(Timestamp::UNIX_EPOCH));
}

#[test]
fn the_json_schemas_match_the_php_twin() {
    assert_eq!(schema::graph(), golden("graph-schema.json"));
    assert_eq!(schema::template(), golden("template-schema.json"));
    assert_eq!(
        Value::Object(schema::shared_definitions()),
        golden("definitions-schema.json")
    );
}

#[test]
fn canonical_encodings_and_checksums_match_the_php_twin() {
    let vectors = golden("checksums.json");
    let vectors = vectors.as_array().map_or_default(Vec::as_slice);
    assert_eq!(vectors.len(), 7);
    for vector in vectors {
        assert_eq!(graph::encode(&vector["value"]), vector["encoded"], "{}", vector["name"]);
        assert_eq!(
            graph::checksum(&vector["value"]),
            vector["checksum"],
            "{}",
            vector["name"]
        );
    }
}

#[test]
fn idempotency_digests_match_the_php_twin() {
    let digest = |text: String| {
        crypto_for_rust_laravel::crypto()
            .digest(crypto_for_rust_laravel::hash::HashAlgorithm::Sha256)
            .hex(text.as_bytes())
    };
    let vectors = golden("digests.json");
    let vectors = vectors.as_array().map_or_default(Vec::as_slice);
    assert_eq!(vectors.len(), 5);
    for vector in vectors {
        let text = if vector["kind"] == "start" {
            format!(
                "{}|{}",
                vector["definition_id"],
                vector["key"].as_str().unwrap_or_default()
            )
        } else {
            format!(
                "{}|{}",
                vector["step_key"].as_str().unwrap_or_default(),
                vector["name"].as_str().unwrap_or_default()
            )
        };
        assert_eq!(digest(text), vector["digest"]);
    }
}

#[test]
fn cron_vectors_match_the_php_twin() {
    let fixture = golden("cron.json");
    let after: laravel::time::ZonedDateTime = fixture["after"]
        .as_str()
        .unwrap_or_default()
        .parse::<Timestamp>()
        .unwrap_or(Timestamp::UNIX_EPOCH)
        .in_tz("Europe/Bratislava")
        .unwrap_or_default();
    let vectors = fixture["vectors"].as_array().map_or_default(Vec::as_slice);
    assert_eq!(vectors.len(), 10);
    for vector in vectors {
        let expression = vector["expression"].as_str().unwrap_or_default();
        assert_eq!(
            Value::Bool(CronExpression::is_valid(expression)),
            vector["valid"],
            "{expression}"
        );
        let next = CronExpression::parse(expression)
            .ok()
            .and_then(|cron| cron.next_after(&after, 366))
            .map(|next| next.strftime("%Y-%m-%dT%H:%M:%S%:z").to_string());
        assert_eq!(next.map_or(Value::Null, Value::String), vector["next"], "{expression}");
    }
}

#[laravel::test(app = common::create)]
async fn duration_vectors_match_the_php_twin(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let fixture = golden("durations.json");
    let from = fixture["from"].as_str().unwrap_or_default().parse::<Timestamp>()?;
    let vectors = fixture["vectors"].as_array().cloned().unwrap_or_default();
    assert_eq!(vectors.len(), 10);
    for vector in vectors {
        let duration = Duration::parse(&vector["value"]);
        assert_eq!(Value::Bool(duration.is_some()), vector["valid"], "{}", vector["value"]);
        let at = match duration {
            Some(duration) => Some(
                workflows_for_rust_laravel::calendars::add_duration(&duration, from, "Europe/Bratislava", None, None)
                    .await?,
            ),
            None => None,
        };
        assert_eq!(
            at.map_or(Value::Null, |at| json!(workflows_for_rust_laravel::time::iso(at))),
            vector["at"],
            "{}",
            vector["value"]
        );
    }
    Ok(())
}

#[test]
fn failure_details_match_the_php_twin() {
    let vectors = golden("failure-details.json");
    let vectors = vectors.as_array().map_or_default(Vec::as_slice);
    assert_eq!(vectors.len(), 5);
    for vector in vectors {
        let details = vector["details"].as_object().cloned();
        let normalised = failure::normalise_details(details).ok().flatten();
        assert_eq!(
            normalised.map_or(Value::Null, Value::Object),
            vector["normalised"],
            "{}",
            vector["details"]
        );
    }
}

// The PHP goldens hold integer ids: the string-id builds check their schema in `string_keys.rs`.
#[cfg(not(any(feature = "uuid-ids", feature = "ulid-ids")))]
#[laravel::test(app = common::create)]
async fn the_schema_matches_the_php_twin(app: Application) -> laravel::Result<()> {
    let _ = &app;
    if !common::on_sqlite() {
        return Ok(());
    }
    testing_for_rust_laravel::schema::assert_matches_golden(
        common::DIR,
        "contract/schema.sqlite.json",
        &[
            "workflow_definitions",
            "workflow_versions",
            "workflow_instances",
            "workflow_step_runs",
            "workflow_waits",
            "workflow_escalations",
            "workflow_idempotency_keys",
            "workflow_dry_runs",
        ],
    )
    .await
}

#[laravel::test(app = common::create)]
async fn the_catalogue_template_and_dry_run_match_the_php_twin(app: Application) -> laravel::Result<()> {
    freeze(&app, "2026-11-08T10:00:00Z");
    let acme = common::company("Acme").await?;
    let acme = Some(common::r(&acme));
    published("helper", common::simple(), acme.clone(), Some("document")).await?;
    published("review", common::review_graph(7), acme.clone(), Some("document")).await?;
    let flow = common::graph(
        vec![
            common::node("start", "trigger", json!({"trigger": "manual"})),
            common::node("task", "acme.create_task", json!({"title": "Order"})),
            common::node("done", "end", json!([])),
        ],
        &[("start", "task", None), ("task", "done", None)],
        Value::Null,
    );
    published("flow", flow, None, None).await?;
    let workflows = workflows().await;

    let mut expected = golden("catalogue.json");
    let keys: Vec<Value> = expected
        .as_array()
        .map_or_default(|entries| entries.iter().map(|entry| entry["key"].clone()).collect());
    // The PHP fixture app boots no bridge: bridged steps an enabled feature adds are left out.
    let catalogue: Vec<Value> = workflows
        .catalogue()
        .export()
        .await
        .types
        .iter()
        .map(resources::catalogue_entry)
        .filter(|entry| keys.contains(&entry["key"]))
        .collect();
    if let Some(entries) = expected.as_array_mut() {
        for entry in entries {
            // The bridged `transition` step names its Rust twin crate (and is there with `lifecycle`).
            if entry["package"] == "roundly-consulting/lifecycle-for-laravel" {
                entry["package"] = json!("lifecycle-for-rust-laravel");
                if cfg!(feature = "lifecycle") {
                    entry["available"] = json!(true);
                }
            }
        }
    }
    same(&Value::Array(catalogue), &expected, "catalogue");

    let template = workflows.definition("review", acme).export(None).await?;
    same(&resources::template(&template), &golden("template.json"), "template");

    let dry_run = workflows.definition("flow", None).dry_run(None).await?.run().await?;
    same(&resources::dry_run(&dry_run), &golden("dry-run.json"), "dry-run");
    Ok(())
}

/// The PHP fixture's normalisation: generated ids as placeholders, JSON columns decoded.
fn normalise(value: Value, stored: bool) -> Value {
    match value {
        Value::String(text) => {
            let ulid_like = text.len() == 26
                && text
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || byte.is_ascii_uppercase());
            let dashed_36 = text.len() == 36 && text.matches('-').count() == 4;
            if ulid_like {
                json!("<ulid>")
            } else if dashed_36 {
                json!("<uuid>")
            } else if let Some(rest) = text.strip_prefix("wf:") {
                json!(format!("wf:<ulid>{}", rest.get(26..).unwrap_or_default()))
            } else if let Some(stamp) = text
                .strip_suffix("+00:00")
                .filter(|stamp| stored && stamp.len() == 19 && stamp.as_bytes()[10] == b'T')
            {
                // SQLite keeps Laravel Rust's datetime text (`…T10:00:00+00:00`) where PHP writes
                // `… 10:00:00`; MySQL and PostgreSQL store a native type either way.
                json!(stamp.replacen('T', " ", 1))
            } else if text.starts_with('{') || text.starts_with('[') {
                serde_json::from_str(&text).unwrap_or(Value::String(text))
            } else {
                Value::String(text)
            }
        }
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(key, value)| (key, normalise(value, stored)))
                .collect(),
        ),
        other => other,
    }
}

/// A row as PDO hands it to PHP: integers, floats and text as stored.
fn raw(row: &laravel::db::AnyRow) -> Value {
    let mut map = Map::new();
    for column in row.column_names() {
        let value = if let Ok(value) = row.try_get::<Option<i64>>(column) {
            json!(value)
        } else if let Ok(value) = row.try_get::<Option<f64>>(column) {
            json!(value)
        } else {
            json!(row.try_get::<Option<String>>(column).ok().flatten())
        };
        map.insert(column.to_owned(), value);
    }
    Value::Object(map)
}

async fn rows() -> laravel::Result<Value> {
    let mut tables = Map::new();
    for table in [
        "workflow_instances",
        "workflow_step_runs",
        "workflow_waits",
        "workflow_escalations",
        "workflow_idempotency_keys",
    ] {
        let rows = laravel::db::table(table).order_by("id").into_query().select().await?;
        let rows: Vec<Value> = rows.iter().map(|row| normalise(raw(row), true)).collect();
        tables.insert(table.to_owned(), Value::Array(rows));
    }
    Ok(Value::Object(tables))
}

// The PHP goldens hold integer ids: the string-id builds check their schema in `string_keys.rs`.
#[cfg(not(any(feature = "uuid-ids", feature = "ulid-ids")))]
#[laravel::test(app = common::create)]
async fn the_stored_state_and_resources_match_the_php_twin(app: Application) -> laravel::Result<()> {
    if !common::on_sqlite() {
        return Ok(());
    }
    freeze(&app, "2026-11-08T10:00:00Z");
    published("flow", common::escalating_wait().await?, None, Some("document")).await?;
    let document = common::document(None).await?;
    let workflows = workflows().await;
    let instance = workflows
        .definition("flow", None)
        .start(Some(host(document.clone())))
        .idempotency_key(Some("order-7".to_owned()))
        .dispatch()
        .await?
        .instance
        .ok_or_else(|| laravel::Error::msg("not started"))?;
    let waiting = rows().await?;
    let detail = workflows.instances().detail(instance.clone()).await?;
    let waiting_resource = normalise(resources::instance(&instance, Some(&detail)).await?, false);

    freeze(&app, "2026-11-08T11:30:00Z");
    let mut payload = Map::new();
    payload.insert("by".to_owned(), json!("Ada"));
    workflows.signal("doc.signed", Some(host(document)), payload).await?;
    let completed = rows().await?;
    let instance = workflows
        .instances()
        .find(&instance.ulid)
        .await?
        .ok_or_else(|| laravel::Error::msg("gone"))?;
    let detail = workflows.instances().detail(instance.clone()).await?;
    let completed_resource = normalise(resources::instance(&instance, Some(&detail)).await?, false);

    let mut php = golden("stored-state.json");
    // PHP stores the subject's class (the fixture app has no morph map); the twin stores its morph.
    for phase in ["waiting", "completed"] {
        if let Some(row) = php[phase]["workflow_instances"].get_mut(0) {
            row["subject_type"] = json!("document");
        }
    }
    same(
        &json!({"waiting": waiting, "completed": completed}),
        &php,
        "stored-state",
    );

    let mut php = golden("resources.json");
    // The default reference renders the morph (`document`), PHP the class basename (`Document`).
    for phase in ["waiting", "completed"] {
        php[phase]["subject"]["type"] = json!("document");
    }
    same(
        &json!({"waiting": waiting_resource, "completed": completed_resource}),
        &php,
        "resources",
    );
    Ok(())
}

//! File sync, as the PHP twin's `Feature/SyncTest`; plus the subject registry of
//! `Feature/SubjectsTest`.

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
#![allow(clippy::too_many_lines)]

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Value, json};
use workflows_for_rust_laravel::data::SyncReport;
use workflows_for_rust_laravel::enums::{DefinitionStatus, SyncStatus, VersionStatus};
use workflows_for_rust_laravel::models::WorkflowVersion;
use workflows_for_rust_laravel::{WorkflowsError, workflows};

use common::{company, graph, node, published, r};

fn freeze(app: &Application) {
    app.travel_to("2026-11-04T10:00:00Z".parse::<Timestamp>().expect("instant"));
}

/// A per-test temp dir, removed on drop.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("workflows-sync-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("dir");
        Self(path)
    }

    fn path(&self) -> PathBuf {
        self.0.clone()
    }

    fn write(&self, key: &str, graph: &Value, subject_type: Option<&str>) -> PathBuf {
        let file = self.0.join(format!("{key}.json"));
        let body = json!({
            "schema": "roundly.workflows.template/v1",
            "definition": {"key": key, "name": "A flow", "subject_type": subject_type, "description": null},
            "graph": graph,
        });
        std::fs::write(&file, serde_json::to_vec(&body).expect("json")).expect("write");
        file
    }

    fn raw(&self, name: &str, body: &str) {
        std::fs::write(self.0.join(name), body).expect("write");
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn sync_flow(title: &str) -> Value {
    graph(
        vec![
            node("start", "trigger", json!({"trigger": "manual"})),
            node("task", "acme.create_task", json!({"title": title})),
            node("done", "end", json!([])),
        ],
        &[("start", "task", None), ("task", "done", None)],
        Value::Null,
    )
}

fn statuses(report: &SyncReport) -> BTreeMap<String, String> {
    report
        .definitions
        .iter()
        .map(|definition| (definition.file.clone(), definition.status.as_str().to_owned()))
        .collect()
}

fn expect(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(file, status)| ((*file).to_owned(), (*status).to_owned()))
        .collect()
}

async fn sync(path: &Path, publish: bool, dry_run: bool) -> laravel::Result<SyncReport> {
    Ok(workflows()
        .await
        .definitions()
        .sync(Some(path.to_path_buf()), None, publish, dry_run)
        .await?)
}

async fn current_graph(key: &str) -> laravel::Result<Option<Value>> {
    let definition = workflows().await.definition(key, None).model().await?;
    Ok(WorkflowVersion::query()
        .filter(
            WorkflowVersion::id.eq(definition
                .current_version_id
                .unwrap_or_else(workflows_for_rust_laravel::unsaved_id)),
        )
        .first()
        .await?
        .map(|version| version.graph))
}

#[laravel::test(app = common::create)]
async fn creates_and_publishes_definitions_from_files(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let dir = Dir::new("publish");
    dir.write("alpha", &sync_flow("x"), None);
    dir.write("beta", &sync_flow("y"), Some("document"));
    let report = sync(&dir.path(), true, false).await?;
    assert_eq!(
        statuses(&report),
        expect(&[("alpha.json", "published"), ("beta.json", "published")])
    );
    assert_eq!(report.definitions[0].version, Some(1));
    let workflows = workflows().await;
    assert_eq!(
        workflows.definition("alpha", None).model().await?.status,
        DefinitionStatus::Active
    );
    assert_eq!(
        workflows.definition("beta", None).model().await?.subject_key.as_deref(),
        Some("document")
    );
    assert_eq!(current_graph("alpha").await?, Some(sync_flow("x")));
    assert!(!report.failed());
    Ok(())
}

#[laravel::test(app = common::create)]
async fn is_a_no_op_for_unchanged_files_and_drafts_by_default(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let dir = Dir::new("noop");
    dir.write("alpha", &sync_flow("x"), None);
    sync(&dir.path(), true, false).await?;
    let again = sync(&dir.path(), true, false).await?;
    assert_eq!(statuses(&again), expect(&[("alpha.json", "unchanged")]));
    assert_eq!(WorkflowVersion::query().count().await?, 1);
    assert!(workflows().await.definition("alpha", None).draft().await?.is_none());

    dir.write("alpha", &sync_flow("changed"), None);
    let drafted = sync(&dir.path(), false, false).await?;
    assert_eq!(statuses(&drafted), expect(&[("alpha.json", "drafted")]));
    let handle = workflows().await.definition("alpha", None);
    assert_eq!(
        handle.draft().await?.map(|draft| draft.graph),
        Some(sync_flow("changed"))
    );
    assert_eq!(
        statuses(&sync(&dir.path(), false, false).await?),
        expect(&[("alpha.json", "unchanged")])
    );
    assert_eq!(
        statuses(&sync(&dir.path(), true, false).await?),
        expect(&[("alpha.json", "published")])
    );
    assert_eq!(
        handle
            .versions()
            .await?
            .iter()
            .filter(|version| version.status == VersionStatus::Published)
            .map(|version| version.number)
            .collect::<Vec<_>>(),
        [2]
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn reports_an_invalid_file_and_publishes_nothing_for_it(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let dir = Dir::new("invalid");
    dir.write("alpha", &sync_flow("x"), None);
    dir.write(
        "broken",
        &graph(
            vec![
                node("start", "trigger", json!({"trigger": "manual"})),
                node("lost", "end", json!([])),
            ],
            &[],
            Value::Null,
        ),
        None,
    );
    dir.raw("garbage.json", "{not json");
    dir.raw("other.json", r#"{"schema": "nope"}"#);
    let report = sync(&dir.path(), true, false).await?;
    assert_eq!(
        statuses(&report),
        expect(&[
            ("alpha.json", "published"),
            ("broken.json", "invalid"),
            ("garbage.json", "invalid"),
            ("other.json", "invalid"),
        ])
    );
    let invalid = report.with(SyncStatus::Invalid);
    assert!(invalid[0].report.as_ref().is_some_and(|report| !report.valid()));
    assert!(
        invalid[0]
            .message
            .as_deref()
            .unwrap_or_default()
            .contains("The workflow graph is invalid")
    );
    assert!(
        workflows()
            .await
            .definition("broken", None)
            .model()
            .await?
            .current_version_id
            .is_none()
    );
    assert!(report.failed());
    Ok(())
}

#[laravel::test(app = common::create)]
async fn reports_untracked_definitions_and_overwritten_drafts(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let dir = Dir::new("untracked");
    published("manual", sync_flow("x"), None, Some("document")).await?;
    dir.write("alpha", &sync_flow("x"), None);
    let report = sync(&dir.path(), false, false).await?;
    assert_eq!(report.untracked, ["manual"]);
    assert_eq!(
        workflows().await.definition("manual", None).model().await?.status,
        DefinitionStatus::Active
    );
    sync(&dir.path(), true, false).await?;
    let handle = workflows().await.definition("alpha", None);
    handle.edit(sync_flow("from the builder"), None).await?;
    dir.write("alpha", &sync_flow("from the file"), None);
    let replaced = sync(&dir.path(), false, false).await?;
    assert!(replaced.definitions[0].draft_overwritten);
    assert_eq!(
        handle.draft().await?.map(|draft| draft.graph),
        Some(sync_flow("from the file"))
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn writes_nothing_in_a_dry_run(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let dir = Dir::new("dry");
    dir.write("alpha", &sync_flow("x"), None);
    dir.write(
        "broken",
        &graph(
            vec![node("start", "trigger", json!({"trigger": "manual"}))],
            &[],
            Value::Null,
        ),
        None,
    );
    let gamma = dir.write("gamma", &sync_flow("x"), None);
    sync(&gamma, true, false).await?;
    dir.write("gamma", &sync_flow("new"), None);
    let report = sync(&dir.path(), true, true).await?;
    assert_eq!(
        statuses(&report),
        expect(&[
            ("alpha.json", "published"),
            ("broken.json", "invalid"),
            ("gamma.json", "published")
        ])
    );
    assert!(report.dry_run);
    assert!(!workflows().await.definitions().exists("alpha", None).await?);
    assert_eq!(current_graph("gamma").await?, Some(sync_flow("x")));
    assert_eq!(
        statuses(&sync(&dir.path(), false, true).await?),
        expect(&[
            ("alpha.json", "created"),
            ("broken.json", "created"),
            ("gamma.json", "drafted")
        ])
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn syncs_into_an_owner_and_fails_a_file_whose_subject_type_is_unknown(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let dir = Dir::new("owner");
    let acme = company("Acme").await?;
    dir.write("alpha", &sync_flow("x"), None);
    dir.write("odd", &sync_flow("x"), Some("spaceship"));
    let report = workflows()
        .await
        .definitions()
        .sync(Some(dir.path()), Some(r(&acme)), false, false)
        .await?;
    assert_eq!(
        statuses(&report),
        expect(&[("alpha.json", "created"), ("odd.json", "failed")])
    );
    let definitions = workflows().await.definitions();
    assert!(definitions.exists("alpha", Some(&r(&acme))).await?);
    assert!(!definitions.exists("alpha", None).await?);
    Ok(())
}

fn configured() -> Application {
    let dir = std::env::temp_dir().join(format!("workflows-sync-configured-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    common::configure()
        .with_envs([("WORKFLOWS_SYNC_PATH".to_owned(), dir.display().to_string())])
        .create()
}

#[laravel::test(app = configured)]
async fn reads_the_configured_path_and_records_syncs_under_the_fake(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let dir = std::env::temp_dir().join(format!("workflows-sync-configured-{}", std::process::id()));
    let file = dir.join("alpha.json");
    std::fs::write(
        &file,
        serde_json::to_vec(&json!({
            "schema": "roundly.workflows.template/v1",
            "definition": {"key": "alpha", "name": "A flow", "subject_type": null, "description": null},
            "graph": sync_flow("x"),
        }))?,
    )?;
    let report = workflows().await.definitions().sync(None, None, false, false).await?;
    assert_eq!(report.definitions.len(), 1);
    let fake = std::sync::Arc::new(workflows_for_rust_laravel::WorkflowsFake::new());
    app.swap_as(fake.clone() as std::sync::Arc<dyn workflows_for_rust_laravel::WorkflowsApi>);
    fake.assert_not_synced();
    let faked = workflows()
        .await
        .definitions()
        .sync(Some(dir.clone()), None, true, false)
        .await?;
    assert_eq!(
        faked.definitions,
        [] as [workflows_for_rust_laravel::data::SyncedDefinition; 0]
    );
    fake.assert_synced(Some(&dir), Some(true));
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn exports_a_subject_type_and_refuses_an_unknown_one(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let subjects = workflows().await.subjects();
    let export = subjects.export("document", None).await?;
    assert_eq!(export.key, "document");
    let rendered = workflows_for_rust_laravel::resources::subject_type(&export);
    assert!(rendered.get("model").is_none());
    assert_eq!(
        export.get("department").map(|field| field.options.clone()),
        Some(vec![json!("legal"), json!("finance"), json!("sales")])
    );
    assert_eq!(
        export.get("approver_manager").map(|field| field.path.clone()),
        Some(Some("approver.manager".to_owned()))
    );
    assert!(subjects.find("nope").await.is_none());
    let keys: Vec<_> = subjects.all().await.iter().map(|kind| kind.key.clone()).collect();
    assert!(keys.contains(&"document".to_owned()) && keys.contains(&"company".to_owned()));
    assert!(matches!(
        subjects.export("nope", None).await,
        Err(WorkflowsError::UnknownSubjectType { .. })
    ));
    Ok(())
}

/// A21: as PHP's `glob('*.json')`, a symlinked file syncs and a dotfile is skipped.
#[cfg(unix)]
#[laravel::test(app = common::create)]
async fn sync_follows_symlinked_files_and_skips_dotfiles(app: Application) -> laravel::Result<()> {
    freeze(&app);
    let source = Dir::new("a21-source");
    let target = source.write("flow", &sync_flow("Linked"), None);
    let dir = Dir::new("a21");
    std::os::unix::fs::symlink(&target, dir.path().join("flow.json"))?;
    dir.raw("._flow.json", "\u{0}\u{5}binary resource fork");
    let report = sync(&dir.path(), false, false).await?;
    assert_eq!(report.definitions.len(), 1, "{:?}", statuses(&report));
    assert_eq!(report.definitions[0].key.as_deref(), Some("flow"));
    Ok(())
}

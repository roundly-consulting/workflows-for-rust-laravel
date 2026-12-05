//! The `workflows:*` console commands, with the PHP twin's names, arguments and output.

use std::path::PathBuf;

use laravel::console::{Console, command};
use package_toolkit_for_rust_laravel::reference::{ModelRef, RefKey};
use serde_json::Value;

use crate::config::WorkflowsConfig;
use crate::data::ValidationReport;
use crate::enums::{DoctorLevel, InstanceStatus};
use crate::error::WorkflowsError;
use crate::handles::workflows;
use crate::models::WorkflowInstance;
use crate::support::PhpJson;
use crate::templates::TemplatePayload;
use crate::time::{Timestamp, stored};

const SUCCESS: u8 = 0;
const FAILURE: u8 = 1;

fn when(at: Option<Timestamp>) -> String {
    at.map_or_default(stored)
}

/// The `--owner-type`/`--owner-id` owner: `Err(())` (reported) when the model is gone or the id is
/// missing; an id without a type is app-wide, as in PHP.
async fn owner(
    console: &mut Console,
    kind: Option<String>,
    id: Option<String>,
) -> laravel::Result<Result<Option<ModelRef>, ()>> {
    let Some(kind) = kind else {
        return Ok(Ok(None));
    };
    // A type without an id names no owner: refuse, as PHP does, rather than act app-wide.
    let Some(id) = id else {
        console.error("Owner not found.");
        return Ok(Err(()));
    };
    let reference = ModelRef::new(
        kind,
        crate::subjects::int_key(&id).map_or_else(|| RefKey::from(id.clone()), RefKey::from),
    );
    if let Some(owner) = crate::engine::runtime::existing(Some(reference)).await? {
        Ok(Ok(Some(owner)))
    } else {
        console.error("Owner not found.");
        Ok(Err(()))
    }
}

async fn instance(console: &mut Console, id: &str) -> laravel::Result<Option<WorkflowInstance>> {
    let found = workflows().await.instances().find(id).await?;
    if found.is_none() {
        console.error("Instance not found.");
    }
    Ok(found)
}

fn failed(console: &mut Console, error: &WorkflowsError) -> u8 {
    console.error(error.to_string());
    FAILURE
}

/// Wakes due timers, retries, escalations and schedules.
#[command("workflows:wake")]
pub async fn wake(console: &mut Console) -> laravel::Result<u8> {
    let report = workflows().await.wake(None).await?;
    let rows: Vec<[String; 2]> = report.to_value().as_object().map_or_default(|members| {
        members
            .iter()
            .map(|(what, count)| [what.clone(), count.to_string()])
            .collect()
    });
    console.table(["What", "Count"], rows);
    Ok(SUCCESS)
}

/// Prunes old instances, expired idempotency keys and dry-run logs.
#[command("workflows:prune")]
pub async fn prune(console: &mut Console) -> laravel::Result<u8> {
    let report = workflows().await.prune().await?;
    console.line(format!(
        "Pruned {} instance(s), {} idempotency key(s), {} dry run(s).",
        report.instances, report.idempotency_keys, report.dry_runs
    ));
    Ok(SUCCESS)
}

/// Lists the step types.
#[command("workflows:catalogue")]
pub async fn catalogue(console: &mut Console) -> laravel::Result<u8> {
    let export = workflows().await.catalogue().export().await;
    let yes = |flag: bool| if flag { "yes" } else { "no" }.to_owned();
    let rows: Vec<[String; 6]> = export
        .types
        .iter()
        .map(|entry| {
            [
                entry.key.clone(),
                entry.label.clone(),
                yes(entry.side_effects),
                entry
                    .outcomes
                    .iter()
                    .map(|outcome| outcome.key.clone())
                    .collect::<Vec<_>>()
                    .join(", "),
                entry.package.clone().unwrap_or_else(|| "—".to_owned()),
                yes(entry.available),
            ]
        })
        .collect();
    console.table(
        ["Key", "Label", "Side effects", "Outcomes", "Package", "Available"],
        rows,
    );
    Ok(SUCCESS)
}

fn print(console: &mut Console, report: &ValidationReport) -> u8 {
    if report.errors.is_empty() {
        console.line("Valid.");
        return SUCCESS;
    }
    let rows: Vec<[String; 5]> = report
        .errors
        .iter()
        .map(|error| {
            [
                error.severity.as_str().to_owned(),
                error.code.as_str().to_owned(),
                error.node.clone().unwrap_or_default(),
                error.path.clone().unwrap_or_default(),
                error.message.clone(),
            ]
        })
        .collect();
    console.table(["Severity", "Code", "Node", "Path", "Message"], rows);
    if report.valid() { SUCCESS } else { FAILURE }
}

/// Validates a definition (its current version, its draft, or a file).
#[command("workflows:validate")]
pub async fn validate(
    console: &mut Console,
    /// The definition key.
    key: Option<String>,
    #[arg(long)] owner_type: Option<String>,
    #[arg(long)] owner_id: Option<String>,
    #[arg(long)] draft: bool,
    /// A definition file to validate instead.
    #[arg(long)]
    file: Option<String>,
) -> laravel::Result<u8> {
    let Ok(owner) = owner(console, owner_type, owner_id).await? else {
        return Ok(FAILURE);
    };
    let api = workflows().await;
    if let Some(file) = file {
        let bytes = tokio::fs::read(&file).await.unwrap_or_default();
        let decoded = crate::php::json_decode(&bytes, 512).unwrap_or(Value::Null);
        let template = match TemplatePayload::from_value(&if decoded.is_object() {
            decoded
        } else {
            Value::Object(serde_json::Map::new())
        }) {
            Ok(template) => template,
            Err(error) => return Ok(failed(console, &error)),
        };
        return Ok(
            match api
                .versions()
                .validate(template.graph, template.subject_type, owner)
                .await
            {
                Ok(report) => print(console, &report),
                Err(error) => failed(console, &error),
            },
        );
    }
    let Some(key) = key else {
        console.error("Name a definition key or pass --file.");
        return Ok(FAILURE);
    };
    let handle = api.definition(&key, owner.clone());
    let model = match handle.model().await {
        Ok(model) => model,
        Err(error) => return Ok(failed(console, &error)),
    };
    let current = crate::engine::definitions::current_version(&model).await?;
    let validated = match current {
        Some(version) if !draft => {
            api.versions()
                .validate(version.graph, model.subject_key.clone(), owner)
                .await
        }
        _ => handle.validate().await,
    };
    let report = match validated {
        Ok(report) => report,
        Err(error) => return Ok(failed(console, &error)),
    };
    Ok(print(console, &report))
}

/// Retries a failed instance.
#[command("workflows:retry")]
pub async fn retry(console: &mut Console, instance_id: String) -> laravel::Result<u8> {
    let Some(found) = instance(console, &instance_id).await? else {
        return Ok(FAILURE);
    };
    if let Err(error) = workflows().await.instances().retry(found).await {
        return Ok(failed(console, &error));
    }
    console.line("Retried.");
    Ok(SUCCESS)
}

/// Cancels an instance.
#[command("workflows:cancel")]
pub async fn cancel(
    console: &mut Console,
    instance_id: String,
    #[arg(long)] reason: Option<String>,
) -> laravel::Result<u8> {
    let Some(found) = instance(console, &instance_id).await? else {
        return Ok(FAILURE);
    };
    if let Err(error) = workflows().await.instances().cancel(found, reason).await {
        return Ok(failed(console, &error));
    }
    console.line("Cancelled.");
    Ok(SUCCESS)
}

/// Checks the installation.
#[command("workflows:doctor")]
pub async fn doctor(
    console: &mut Console,
    /// Print the findings as JSON.
    #[arg(long)]
    json: bool,
    /// Exit non-zero on warnings too.
    #[arg(long)]
    strict: bool,
) -> laravel::Result<u8> {
    let findings = crate::doctor::run().await?;
    if json {
        let rendered = Value::Array(findings.iter().map(crate::doctor::DoctorFinding::to_value).collect());
        console.line(crate::support::php_json(
            &rendered,
            PhpJson {
                pretty: true,
                ..PhpJson::UNESCAPED
            },
        ));
    } else {
        let rows: Vec<[String; 3]> = findings
            .iter()
            .map(|finding| {
                [
                    finding.level.as_str().to_uppercase(),
                    finding.check.clone(),
                    finding.message.clone(),
                ]
            })
            .collect();
        console.table(["Level", "Check", "Message"], rows);
    }
    let failing = |level: DoctorLevel| level == DoctorLevel::Fail || (strict && level == DoctorLevel::Warn);
    Ok(if findings.iter().any(|finding| failing(finding.level)) {
        FAILURE
    } else {
        SUCCESS
    })
}

/// Prints the setup steps (the migrations run with the provider).
#[command("workflows:install")]
pub async fn install(console: &mut Console) -> laravel::Result<u8> {
    console.line("The migrations run with WorkflowsServiceProvider (WORKFLOWS_RUN_MIGRATIONS): run `laravel migrate`.");
    console.line("");
    console.line("Then schedule the engine:");
    console.line("  schedule.command(\"workflows:wake\").every_minute();");
    console.line("  schedule.command(\"workflows:prune\").daily();");
    console.line("");
    console.line("Register your subject types on the provider:");
    console.line("  WorkflowsServiceProvider::new().subject::<PurchaseRequest>().users::<User>()");
    Ok(SUCCESS)
}

/// Lists instances.
#[command("workflows:list")]
pub async fn list(
    console: &mut Console,
    /// running, waiting, completed, failed or cancelled.
    #[arg(long)]
    status: Option<String>,
    /// A definition key.
    #[arg(long)]
    definition: Option<String>,
    #[arg(long)] owner_type: Option<String>,
    #[arg(long)] owner_id: Option<String>,
    /// At most this many.
    #[arg(long, default_value_t = 25)]
    limit: u64,
) -> laravel::Result<u8> {
    let parsed = status.as_deref().map(InstanceStatus::from_value);
    if let Some(None) = parsed {
        let values: Vec<&str> = InstanceStatus::ALL.iter().map(|status| status.as_str()).collect();
        console.error(format!("Unknown status: use {}.", values.join(", ")));
        return Ok(FAILURE);
    }
    let Ok(owner) = owner(console, owner_type, owner_id).await? else {
        return Ok(FAILURE);
    };
    let instances = workflows()
        .await
        .instances()
        .recent(parsed.flatten(), definition.as_deref(), owner.as_ref(), limit)
        .await?;
    if instances.is_empty() {
        console.line("No instances.");
        return Ok(SUCCESS);
    }
    let mut rows = Vec::new();
    for instance in instances {
        let definition = crate::models::WorkflowDefinition::query()
            .filter(crate::models::WorkflowDefinition::id.eq(instance.definition_id))
            .first()
            .await?
            .map_or_default(|definition| definition.key);
        let version = crate::models::WorkflowVersion::query()
            .filter(crate::models::WorkflowVersion::id.eq(instance.version_id))
            .first()
            .await?
            .map_or_default(|version| version.number.to_string());
        rows.push([
            instance.ulid.clone(),
            definition,
            version,
            instance.status.as_str().to_owned(),
            instance.current_node_id.clone().unwrap_or_default(),
            when(instance.started_at),
            when(instance.ended_at),
            instance.failure_code.clone().unwrap_or_default(),
        ]);
    }
    console.table(
        [
            "Instance",
            "Definition",
            "Version",
            "Status",
            "Node",
            "Started",
            "Ended",
            "Failure",
        ],
        rows,
    );
    Ok(SUCCESS)
}

fn reference(reference: Option<ModelRef>) -> String {
    reference.map_or_default(|reference| format!("{}#{}", reference.kind, reference.id))
}

/// Shows an instance with its step log, waits and next escalation.
#[command("workflows:show")]
pub async fn show(
    console: &mut Console,
    /// The instance id or ULID.
    instance_id: String,
    /// Print the instance detail as JSON.
    #[arg(long)]
    json: bool,
) -> laravel::Result<u8> {
    let Some(found) = instance(console, &instance_id).await? else {
        return Ok(FAILURE);
    };
    let detail = workflows().await.instances().detail(found).await?;
    if json {
        let rendered = crate::resources::instance(&detail.instance, Some(&detail)).await?;
        console.line(crate::support::php_json(
            &rendered,
            PhpJson {
                pretty: true,
                ..PhpJson::UNESCAPED
            },
        ));
        return Ok(SUCCESS);
    }
    let instance = &detail.instance;
    console.table(
        [
            "Instance",
            "Definition",
            "Version",
            "Status",
            "Owner",
            "Subject",
            "Failure",
        ],
        [[
            instance.ulid.clone(),
            detail
                .definition
                .as_ref()
                .map_or_default(|definition| definition.key.clone()),
            detail
                .version
                .as_ref()
                .map_or_default(|version| version.number.to_string()),
            instance.status.as_str().to_owned(),
            reference(instance.owner()),
            reference(instance.subject()),
            instance.failure_code.clone().unwrap_or_default(),
        ]],
    );
    console.line(format!("Path: {}", detail.path().join(" → ")));
    let runs: Vec<[String; 8]> = detail
        .step_runs
        .iter()
        .map(|run| {
            [
                run.node_id.clone(),
                run.visit.to_string(),
                run.attempt.to_string(),
                run.status.as_str().to_owned(),
                run.outcome.clone().unwrap_or_default(),
                run.error_code.clone().unwrap_or_default(),
                when(run.started_at),
                when(run.finished_at),
            ]
        })
        .collect();
    console.table(
        [
            "Node", "Visit", "Attempt", "Status", "Outcome", "Error", "Started", "Finished",
        ],
        runs,
    );
    if !detail.waits.is_empty() {
        let waits: Vec<[String; 3]> = detail
            .waits
            .iter()
            .map(|wait| {
                [
                    wait.kind.as_str().to_owned(),
                    wait.event_key.clone().unwrap_or_default(),
                    when(wait.due_at),
                ]
            })
            .collect();
        console.table(["Waiting on", "Event", "Due"], waits);
    }
    if let Some(next) = detail.escalations.first() {
        console.line(format!(
            "Next escalation: level {} at {}",
            next.level,
            stored(next.due_at)
        ));
    }
    Ok(SUCCESS)
}

/// Syncs definitions from JSON files.
#[command("workflows:sync")]
pub async fn sync(
    console: &mut Console,
    /// A directory of definition files, or one file (default: workflows.sync.path).
    path: Option<String>,
    #[arg(long)] owner_type: Option<String>,
    #[arg(long)] owner_id: Option<String>,
    /// Publish every created or changed definition that is valid.
    #[arg(long)]
    publish: bool,
    /// Report what would change without writing.
    #[arg(long)]
    dry: bool,
) -> laravel::Result<u8> {
    let Ok(owner) = owner(console, owner_type, owner_id).await? else {
        return Ok(FAILURE);
    };
    let report = workflows()
        .await
        .definitions()
        .sync(path.map(PathBuf::from), owner, publish, dry)
        .await?;
    if report.definitions.is_empty() {
        console.line("No definition files.");
    } else {
        let rows: Vec<[String; 5]> = report
            .definitions
            .iter()
            .map(|definition| {
                [
                    definition.file.clone(),
                    definition.key.clone().unwrap_or_default(),
                    definition.status.as_str().to_owned(),
                    definition.version.map_or_default(|version| version.to_string()),
                    if definition.draft_overwritten {
                        "replaced a draft edited elsewhere".to_owned()
                    } else {
                        definition.message.clone().unwrap_or_default()
                    },
                ]
            })
            .collect();
        console.table(["File", "Key", "Result", "Version", "Note"], rows);
    }
    if !report.untracked.is_empty() {
        console.line(format!(
            "Untracked (no file, left as they are): {}",
            report.untracked.join(", ")
        ));
    }
    if report.dry_run {
        console.line("Dry run: nothing was written.");
    }
    Ok(if report.failed() { FAILURE } else { SUCCESS })
}

/// Exports a definition to a JSON file.
#[command("workflows:export")]
pub async fn export(
    console: &mut Console,
    /// The definition key.
    key: String,
    /// A version number (default: the current version).
    #[arg(long)]
    number: Option<i64>,
    /// The directory (default: workflows.sync.path).
    #[arg(long)]
    path: Option<String>,
    #[arg(long)] owner_type: Option<String>,
    #[arg(long)] owner_id: Option<String>,
) -> laravel::Result<u8> {
    let Ok(owner) = owner(console, owner_type, owner_id).await? else {
        return Ok(FAILURE);
    };
    let template = match workflows().await.definition(&key, owner).export(number).await {
        Ok(template) => template,
        Err(error) => return Ok(failed(console, &error)),
    };
    let directory = path
        .filter(|path| !path.is_empty())
        .map_or_else(|| WorkflowsConfig::current().sync_dir(), PathBuf::from);
    let file = directory.join(format!("{}.json", template.key));
    tokio::fs::create_dir_all(&directory).await?;
    let encoded = crate::support::php_json(
        &template.to_value(),
        PhpJson {
            pretty: true,
            ..PhpJson::CANONICAL
        },
    );
    tokio::fs::write(&file, format!("{encoded}\n")).await?;
    console.line(format!("Exported to {}.", file.display()));
    Ok(SUCCESS)
}

/// Creates a workflow step type in `src/workflows/steps/`.
#[command("make:workflow-step")]
pub async fn make_step(console: &mut Console, name: String) -> laravel::Result<u8> {
    let Some(stub) = crate::support::step_stub(&name) else {
        console.error("The name must be a Rust type name (PascalCase).");
        return Ok(FAILURE);
    };
    let relative = PathBuf::from("src/workflows/steps").join(format!("{}.rs", stub.module));
    let file = laravel::config().app.base_path.join(&relative);
    if tokio::fs::try_exists(&file).await.unwrap_or(false) {
        console.error("Workflow step already exists.");
        return Ok(FAILURE);
    }
    if let Some(dir) = file.parent() {
        tokio::fs::create_dir_all(dir).await?;
    }
    tokio::fs::write(&file, stub.source).await?;
    console.line(format!("Workflow step [{}] created successfully.", relative.display()));
    Ok(SUCCESS)
}

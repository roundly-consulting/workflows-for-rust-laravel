# Changelog

All notable changes to `workflows-for-rust-laravel` are documented in this file. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## Unreleased

### Added

- Versioned workflow definitions stored as `roundly.workflows.graph/v1` JSON graphs, with drafts,
  publishing, retiring, restoring, diffs, overlays, templates (export/import) and file sync.
- The engine: manual, event, schedule and webhook triggers, conditions, branches, loops, waits,
  business-time delays, child workflows, retries, timeouts, escalations and idempotent starts and
  effects, with locks so no step runs twice under concurrent workers.
- Validation, dry runs, the step catalogue, subject types, business calendars and the doctor.
- Commands: `workflows:wake`, `workflows:prune`, `workflows:catalogue`, `workflows:validate`,
  `workflows:retry`, `workflows:cancel`, `workflows:doctor`, `workflows:install`,
  `workflows:list`, `workflows:show`, `workflows:sync`, `workflows:export` and
  `make:workflow-step`.
- The webhook trigger route, JSON resources with swappable owner/subject/user references, the
  `WorkflowsFake` and test helpers.
- Optional bridges as Cargo features: `approvals`, `forms`, `lifecycle`, `notifications`,
  `opening-hours`, `teams` and `webhooks`.
- English and Slovak translations.


# Changelog

All notable changes to `workflows-for-rust-laravel` are documented in this file. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## 0.2.0 - 2026-12-17

### Changed

- Builds on Laravel Rust 0.4 (`laravel-rust = "0.4"`) and the 0.2 roundly crates.
- **Breaking:** `UserKey`, `OwnerKey`, `SubjectKey` and `WorkflowId` in ULID builds (`ulid-keys`,
  `ulid-owner-keys`, `ulid-subject-keys`, `ulid-ids`) are `laravel::str::Ulid` instead of the
  toolkit's removed `LowerUlid`, and the `workflows_for_rust_laravel::LowerUlid` re-export is gone.
  Keys still bind, store and print lower case; mixed-case spellings are still refused.
- Instance ulids, webhook ids and claim/resume tokens are still written upper case, as PHP's
  `(string) Str::ulid()` writes them, although Laravel Rust 0.4's ULID prints lower case.

## 0.1.0 - 2026-12-16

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
- The crate re-exports `ModelRef`, `RefKey`, `DefaultReference`, `RenderReference`,
  `async_trait` and `Helpers`, so hosts don't add the toolkit for them.
- The API outside a running application answers `NoApplication` instead of panicking.
- `WORKFLOWS_TIMEZONE` takes only `UTC` or a canonical zone name, as in PHP (`US/Eastern`,
  `Etc/UTC` and a lower-case name are refused), and host keys must be canonical (`"5"`, never
  `"05"`, `"+5"`, `"-5"` or `" 5"`).
- UUID and ULID keys as Cargo features, the PHP twin's four key settings: `uuid-keys` /
  `ulid-keys` (users, `WORKFLOWS_KEY_TYPE`), `uuid-owner-keys` / `ulid-owner-keys`,
  `uuid-subject-keys` / `ulid-subject-keys` (blank = the user type) and `uuid-ids` / `ulid-ids`
  (the package's own ids). The features turn on the same type in the bridged crates that store
  the same keys, and the boot refuses a variable that doesn't name the build's type. A key of
  another type is refused with `invalid_configuration`. A keyset walk over lower-case ULIDs stops
  with an error instead of repeating a page forever.

### Changed

- Builds on Laravel Rust 0.3 (`laravel-rust = "0.3"`); migrations take 0.3's `Transaction`. With the
  approvals, lifecycle and teams bridges on 0.3, their host models (`GivesApprovals`,
  `LifecycleSubject`, `HasTeams`) also implement the toolkit's `SoftDeletable`.
- Host models name their soft-delete column once, on the toolkit's `SoftDeletable` (re-exported as
  `workflows_for_rust_laravel::SoftDeletable`): `WorkflowSubject` and `WorkflowUser` require it and lose
  their own `DELETED_AT` constant (breaking: move the constant to `impl SoftDeletable for X`, or write
  `impl SoftDeletable for X {}`). A trashed host row is gone wherever PHP's `SoftDeletes` scope hides it:
  `subjects().load()` (PHP's `query()->find()`), the webhook subject lookup and the schedule walk skip it.
  An owner the caller hands to a start or a dry run is still read as given, trashed or not, as PHP takes
  the model itself.
- Zone names are checked and resolved through the toolkit's copy of PHP's lists (`timezone::is_valid`,
  `listIdentifiers(ALL)`, for `WORKFLOWS_TIMEZONE` and graph timezones, as before) instead of the crate's
  own list, and never read only from the host's tz database: an `APP_TIMEZONE` link such as
  `US/Eastern` computes in its zone on a host without the links (Ubuntu) instead of as UTC. An
  `APP_TIMEZONE` spelled in another case (`europe/prague`) still resolves, as PHP's `new DateTimeZone`
  ignores case.
- ULID keys (`ulid-keys`, `ulid-owner-keys`, `ulid-subject-keys`, `ulid-ids`) are the toolkit's
  `LowerUlid` (re-exported as `workflows_for_rust_laravel::LowerUlid`): stored, bound and printed lower
  case, as PHP's `HasUlids` stores them, so rows a PHP app wrote are found, paged and pruned. Either case
  is still read; mixed case is refused. `LowerUlid` has no `Default`: `unsaved_id()` is the id of a row
  the fake hands back unsaved (`0`, the nil UUID or the all-zero ULID). Tables with upper-case ULIDs
  from an earlier build need a one-time `update … set id = lower(id)` (and the key columns pointing at
  them).
- `{relative}` business units without their own `calendar` count on the graph's `settings.calendar` again (owner Q21), reverting the temporary `weekdays` choice of the wave 6c review (A25); PHP follows. `for_each` schedule filters now pass the version's calendar too.

### Fixed (dual review before the first release)

- Graph durations never panic: each part is capped at 100 000, and a result past the representable
  dates is the far future, never "now". Retry backoff values are capped at 30 days.
- Each attempt is bounded at the engine lease − 30 s; `once()` commits its effect and ledger row
  together; the wake and maintenance sweeps no longer bind one parameter per row.
- Signals resolve the subject's owner and never deliver an internal `@` key; an event claimed before
  a timeout wins, and one claimed during an attempt moves to its retry.
- Trashed instances, step runs, definitions, subjects, users, teams, memberships and approval rounds
  are skipped as PHP's `SoftDeletes` scope skips them; a gone team owner fails closed.
- After-commit listener failures (host listeners, lifecycle emits, approval signals, subject deletes)
  are reported, never returned for work that committed.
- Validation returns `Result` and surfaces resolver errors; lookup failures (teams, opening hours,
  membership) retry instead of failing for good.
- Canonical JSON, URL and e-mail rules, paths, `contains` and zone names match PHP; the webhook route
  never leaks a database error; the doctor gains the cache, schema, condition-wait, owner-key-type
  and webhook-route checks; `WorkflowInstance::path()`; `map_exceptions` on the provider.

### Fixed

- `workflows:prune` / `prune()` on SQLite reports one per deleted instance again (0.3's SQLite count also
  held the step runs, waits and idempotency keys the delete cascaded to).
- A trashed instance no longer escalates: firing an escalation skips trashed instances, escalations and step runs, as PHP's soft-delete scope hides them.
- A waiting `start_workflow` step fails over a trashed child instead of waiting for it forever, and cancelling refuses a trashed instance and skips trashed children, as PHP.
- `set_field` on a `date` field stores the calendar day in the version timezone instead of the UTC day (east of UTC it moved back a day).
- An escalation whose first step run is gone fails with the `step_missing` message instead of the version-missing one.
- A condition wait on a field the host reads through `workflow_field` (not a serialized attribute, e.g. a party from `approver_id`) is re-checked on any write to the subject, as PHP follows a relation's foreign key.
- README usage: registers the approvals provider the approval step needs and reads the approver from `approver_id` (`.path("approver_id")`); `tests/readme.rs` now runs that exact subject type.
- `uuid-keys` / `ulid-keys` no longer forward the owner and subject key features to the opening-hours, webhooks, lifecycle and notifications bridges, so `uuid-keys` with `ulid-owner-keys` (or `-subject-keys`) builds; with one of those bridges on, name the `*-owner-keys` / `*-subject-keys` feature too (a `compile_error!` says which).

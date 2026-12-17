<!-- roundly-hero:start -->
<p align="center">
  <a href="https://roundly-consulting.com/open-source/docs/workflows-for-rust-laravel?utm_source=github&utm_medium=readme&utm_campaign=open-source&utm_content=workflows-for-rust-laravel">
    <img src="https://raw.githubusercontent.com/roundly-consulting/workflows-for-rust-laravel/main/art/hero.png" alt="Workflows for Rust Laravel — Roundly open source" width="100%">
  </a>
</p>
<!-- roundly-hero:end -->

<!-- roundly-badges:start -->
<p align="center">
  <a href="https://crates.io/crates/workflows-for-rust-laravel"><img src="https://img.shields.io/crates/v/workflows-for-rust-laravel?style=flat-square&label=release" alt="Latest release"></a>
  <a href="https://docs.rs/workflows-for-rust-laravel"><img src="https://img.shields.io/docsrs/workflows-for-rust-laravel?style=flat-square&label=docs.rs" alt="docs.rs"></a>
  <a href="https://github.com/roundly-consulting/workflows-for-rust-laravel/actions/workflows/run-tests.yml"><img src="https://img.shields.io/github/actions/workflow/status/roundly-consulting/workflows-for-rust-laravel/run-tests.yml?branch=main&style=flat-square&label=tests" alt="Tests"></a>
  <a href="https://github.com/roundly-consulting/workflows-for-rust-laravel/actions/workflows/lint.yml"><img src="https://img.shields.io/github/actions/workflow/status/roundly-consulting/workflows-for-rust-laravel/lint.yml?branch=main&style=flat-square&label=lint" alt="Lint"></a>
  <a href="https://donate.stripe.com/dRmeVe8FX5PF1Qd9pXcEw00"><img src="https://img.shields.io/badge/donate-support%20our%20open%20source-F24E29?style=flat-square&logo=stripe&logoColor=white" alt="Donate"></a>
  <a href="https://www.patreon.com/cw/roundly"><img src="https://img.shields.io/badge/patreon-become%20a%20patron-F96854?style=flat-square&logo=patreon&logoColor=white" alt="Patreon"></a>
  <a href="https://roundly-consulting.com/support-us?utm_source=github&utm_medium=readme&utm_campaign=open-source&utm_content=workflows-for-rust-laravel#crypto"><img src="https://img.shields.io/badge/crypto-BTC%20%C2%B7%20ETH%20%C2%B7%20BNB%20%C2%B7%20SOL-F7931A?style=flat-square&logo=bitcoin&logoColor=white" alt="Crypto"></a>
</p>
<!-- roundly-badges:end -->

# Workflows for Rust Laravel

Versioned workflows stored as JSON graphs and run step by step on your queues: triggers, conditions,
approvals, durable waits, business-time delays, escalations, retries, dry runs and templates. Your
users edit a workflow in a builder; the engine runs each published version exactly as it was
published. Same tables, graph format and rules as its PHP twin,
[Workflows for Laravel](https://github.com/roundly-consulting/workflows-for-laravel).

## Installation

Requires Rust 1.99, Laravel Rust 0.4 and a MySQL or PostgreSQL database.

```bash
cargo add workflows-for-rust-laravel
cargo add approvals-for-rust-laravel   # the approval step below
```

The approval step comes with the `approvals` bridge feature, switched on in your `Cargo.toml`;
your app adds the approvals provider before the workflows one:

```toml
[dependencies]
workflows-for-rust-laravel = { version = "0.2", features = ["approvals"] }
approvals-for-rust-laravel = "0.2"
```

Users, owners and subjects keyed by UUID or ULID take the `uuid-keys` / `ulid-keys` feature
(`WORKFLOWS_KEY_TYPE`; `*-owner-keys` and `*-subject-keys` set those two apart, and name them for the
opening-hours, webhooks, notifications and lifecycle bridges); the package's own ids as UUID or ULID
take `uuid-ids` / `ulid-ids` (`WORKFLOWS_PRIMARY_KEY_TYPE`):

```toml
workflows-for-rust-laravel = { version = "0.2", features = ["uuid-keys", "uuid-ids"] }
```

The crate's `sqlite`, `postgres` and `mysql` features are for its standalone builds, tests and
docs.rs only: your app's own `laravel-rust` driver feature (`database-postgres`, `database-mysql`
or `database-sqlite`) completes the build.

Delays, timeouts, retries, escalations and schedules wake on the scheduler, so run
`laravel workflows:wake` every minute.

## Usage

```rust
use approvals_for_rust_laravel::{ApprovalsServiceProvider, GivesApprovals, HasApprovals};
use workflows_for_rust_laravel::enums::{FieldType, InstanceStatus};
use workflows_for_rust_laravel::graph::build::{Party, Trigger, When};
use workflows_for_rust_laravel::subjects::{FieldDefinition, SubjectType, WorkflowSubject, WorkflowUser, host};
use workflows_for_rust_laravel::{SoftDeletable, WorkflowsServiceProvider, workflows};

// What a purchase request looks like to the engine: the approver is the user in `approver_id`.
impl WorkflowSubject for PurchaseRequest {
    fn workflow_type() -> SubjectType {
        SubjectType::new("purchase_request")
            .label("Purchase request")
            .owned_by("team_id", "team")
            .field(FieldDefinition::new("amount", FieldType::Decimal).label("Amount"))
            .field(FieldDefinition::new("approver", FieldType::Party).label("Approver").path("approver_id"))
    }
}

// Soft deletes, named once for every crate: a trashed user is never a party.
impl SoftDeletable for User {
    const DELETED_AT: Option<&'static str> = Some("deleted_at");
}
impl SoftDeletable for PurchaseRequest {}

// Who parties resolve to.
impl WorkflowUser for User {}

// The approval step runs on the approvals crate.
impl GivesApprovals for User {}
impl HasApprovals for PurchaseRequest {}

Application::configure().with_providers(|providers| {
    providers.add(WorkflowsServiceProvider::new().subject::<PurchaseRequest>().users::<User>());
    providers.add(ApprovalsServiceProvider::new().approver::<User>().approvable::<PurchaseRequest>());
});

// The workflow itself is data: a JSON graph your users edit in a builder, or built in Rust.
let workflows = workflows().await;
workflows.definitions().create("purchase-approval", "Purchase approval", Some("purchase_request".into()), Some(team.clone())).await?;
let graph = workflows.graph()
    .trigger("start", Trigger::manual([]))
    .condition("check", When::field("subject.amount").gt("500"))
    .approval("approve", &[Party::field("subject.approver")], "any", &[], None, None, &[])
    .end("done", None, None)
    .connect("start", "check", &[])
    .connect("check", "approve", &["true"])
    .connect("check", "done", &["false"])
    .connect("approve", "done", &["approved", "rejected", "expired"]);
let definition = workflows.definition("purchase-approval", Some(team.clone()));
definition.edit_with(&graph, None).await?;
definition.publish(Some(admin)).await?;

// Start it: it runs on to the approval step, where it waits.
let result = definition.start(Some(host(request.clone())))
    .idempotency_key(Some(format!("submit:{}", request.id)))
    .dispatch()
    .await?;
assert_eq!(result.instance.map(|instance| instance.status), Some(InstanceStatus::Waiting));
```

Approval, notify, transition, opening-hours, form, team and webhook steps light up with the
matching Cargo feature; everything else works on its own.

<!-- roundly-docs:start -->
## Documentation

The full documentation (configuration, every feature and its API, and testing) lives on our
website: **[roundly-consulting.com/open-source/docs/workflows-for-rust-laravel](https://roundly-consulting.com/open-source/docs/workflows-for-rust-laravel?utm_source=github&utm_medium=readme&utm_campaign=open-source&utm_content=workflows-for-rust-laravel)**

Release notes are in [CHANGELOG.md](CHANGELOG.md). To contribute, see the
[contributing guide](https://github.com/roundly-consulting/.github/blob/main/CONTRIBUTING.md).
<!-- roundly-docs:end -->

<!-- roundly-support:start -->
## Support our work

This crate is free and open source, built and maintained by
[Roundly Consulting](https://roundly-consulting.com/open-source?utm_source=github&utm_medium=readme&utm_campaign=open-source&utm_content=workflows-for-rust-laravel).
If it saves you time, please consider supporting our open-source work — a one-time donation, a
monthly pledge on Patreon or a crypto donation helps fund maintenance, new features and new
packages.

<a href="https://donate.stripe.com/dRmeVe8FX5PF1Qd9pXcEw00"><img src="https://img.shields.io/badge/Donate-Support%20Roundly%20open%20source-F24E29?style=for-the-badge&logo=stripe&logoColor=white" alt="Donate to Roundly open source"></a>
<a href="https://www.patreon.com/cw/roundly"><img src="https://img.shields.io/badge/Patreon-Become%20a%20patron-F96854?style=for-the-badge&logo=patreon&logoColor=white" alt="Become a patron on Patreon"></a>
<a href="https://roundly-consulting.com/support-us?utm_source=github&utm_medium=readme&utm_campaign=open-source&utm_content=workflows-for-rust-laravel#crypto"><img src="https://img.shields.io/badge/Crypto-BTC%20%C2%B7%20ETH%20%C2%B7%20BNB%20%C2%B7%20SOL-F7931A?style=for-the-badge&logo=bitcoin&logoColor=white" alt="Donate crypto: BTC, ETH, BNB or SOL"></a>
<!-- roundly-support:end -->

## License

The MIT License (MIT). See [LICENSE.md](LICENSE.md).

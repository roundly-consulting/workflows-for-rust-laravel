//! Input and output structs (the PHP DTOs).

mod catalogue;
mod dry_run;
mod emit;
mod engine;
mod owners;
mod start;
mod validation;
mod versions;
mod wake;

pub use catalogue::{CatalogueEntry, CatalogueExport, InstanceDetail};
pub use dry_run::{DryRunData, DryRunResult, DryRunStep, WouldBeAction};
pub use emit::{EmitData, EmitFailure, EmitResult, WebhookDelivery};
pub use engine::{Actor, MAX_BACKOFF_SECONDS, PartyReference, RetryPolicy, SideEffect, Signal, TransitionOutcome};
pub use owners::{ExportedDefinition, ExportedVersion, OWNER_EXPORT_SCHEMA, OwnerExport, PruneReport, RunSummary};
pub use start::{StartData, StartResult};
pub use validation::{EdgeReference, ReviewFlag, ValidationError, ValidationReport};
pub use versions::{
    CreateDefinition, EdgeChange, ImportResult, NodeChange, NodeOverlay, OverlayReport, SyncReport, SyncedDefinition,
    VersionDiff,
};
pub use wake::{ReclaimReport, WakeReport};

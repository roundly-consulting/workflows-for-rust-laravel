//! Structured failure details (1.4.0) on step runs and instances.

use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("workflow_step_runs", |table| {
            table.json("error_details").nullable().after("error_retryable");
        })
        .await?;
    tx.schema()
        .alter("workflow_instances", |table| {
            table.json("failure_details").nullable().after("failed_node_id");
        })
        .await
}

//! One row per attempt of a node visit.

use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("workflow_step_runs", |table| {
            crate::keys::primary(table);
            crate::keys::id_column(table, "instance_id");
            table.string("node_id").length(64);
            table.string("node_type").length(64);
            table.integer("visit").unsigned();
            table.small_integer("attempt").unsigned();
            table.string("status").length(16);
            table.string("idempotency_key").length(100);
            table.json("input").nullable();
            table.json("output").nullable();
            table.json("resume_signal").nullable();
            table.string("outcome").length(32).nullable();
            table.string("error_code").length(64).nullable();
            table.text("error_message").nullable();
            table.boolean("error_retryable").nullable();
            table.string("claim_token").length(26).nullable();
            table.date_time("lease_until").nullable();
            table.date_time("scheduled_for").nullable();
            table.date_time("dispatched_at").nullable();
            table.date_time("probe_pushed_at").nullable();
            table.date_time("started_at").nullable();
            table.date_time("finished_at").nullable();
            table.date_time("created_at").nullable();
            table.date_time("updated_at").nullable();
            table.date_time("deleted_at").nullable();
            table
                .unique(["instance_id", "node_id", "visit", "attempt"])
                .name("wstep_attempt_unique");
            table.index(["status", "lease_until"]).name("wstep_lease_idx");
            table.index(["status", "updated_at"]).name("wstep_queued_idx");
            table.index(["status", "probe_pushed_at"]).name("wstep_probe_idx");
            table
                .foreign(["instance_id"])
                .references("workflow_instances", ["id"])
                .name("wstep_instance_fk")
                .cascade_on_delete();
        })
        .await
}

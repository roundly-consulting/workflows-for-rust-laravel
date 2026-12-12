//! What a waiting step waits for: a timer, an event, a condition, a retry or a timeout.

use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("workflow_waits", |table| {
            crate::keys::primary(table);
            crate::keys::id_column(table, "instance_id").index();
            crate::keys::id_column(table, "step_run_id").index();
            table.string("kind").length(16);
            table.date_time("due_at").nullable();
            table.string("event_key").length(191).nullable();
            table.json("match").nullable();
            table.json("condition").nullable();
            table.string("outcome").length(32).nullable();
            table.json("payload").nullable();
            table.string("status").length(16);
            table.string("claim_token").length(26).nullable();
            table.date_time("claimed_at").nullable();
            table.date_time("fired_at").nullable();
            table.date_time("created_at").nullable();
            table.date_time("updated_at").nullable();
            table.date_time("deleted_at").nullable();
            table.index(["status", "due_at"]).name("wwait_due_idx");
            table.index(["status", "event_key"]).name("wwait_event_idx");
            table
                .foreign(["instance_id"])
                .references("workflow_instances", ["id"])
                .name("wwait_instance_fk")
                .cascade_on_delete();
            table
                .foreign(["step_run_id"])
                .references("workflow_step_runs", ["id"])
                .name("wwait_step_fk")
                .cascade_on_delete();
        })
        .await
}

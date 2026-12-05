//! Escalation levels scheduled for a waiting step.

use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("workflow_escalations", |table| {
            table.id();
            table.big_integer("instance_id").unsigned().index();
            table.big_integer("step_run_id").unsigned().index();
            table.small_integer("level").unsigned();
            table.date_time("due_at");
            table.json("actions");
            table.string("status").length(16);
            table.small_integer("attempts").unsigned().default("0");
            table.string("claim_token").length(26).nullable();
            table.date_time("claimed_at").nullable();
            table.date_time("fired_at").nullable();
            table.date_time("cancelled_at").nullable();
            table.string("error_code").length(64).nullable();
            table.text("error_message").nullable();
            table.date_time("created_at").nullable();
            table.date_time("updated_at").nullable();
            table.date_time("deleted_at").nullable();
            table.index(["status", "due_at"]).name("wesc_due_idx");
            table
                .foreign(["instance_id"])
                .references("workflow_instances", ["id"])
                .name("wesc_instance_fk")
                .cascade_on_delete();
            table
                .foreign(["step_run_id"])
                .references("workflow_step_runs", ["id"])
                .name("wesc_step_fk")
                .cascade_on_delete();
        })
        .await
}

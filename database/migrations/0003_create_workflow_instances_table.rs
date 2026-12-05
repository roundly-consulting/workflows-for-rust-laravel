//! Running and ended instances of a version.

use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("workflow_instances", |table| {
            table.id();
            table.char("ulid").length(26);
            table.unique(["ulid"]).name("winst_ulid_unique");
            table.big_integer("definition_id").unsigned();
            table.big_integer("version_id").unsigned().index();
            table.nullable_morphs("owner");
            table.string("subject_key").length(100).nullable();
            table.nullable_morphs("subject");
            table.string("trigger_type").length(16);
            table.string("trigger_key").length(191).nullable();
            table.json("trigger_payload").nullable();
            table.char("idempotency_digest").length(64).nullable();
            table.index(["idempotency_digest"]).name("winst_idem_idx");
            table.string("status").length(16);
            table.string("current_node_id").length(64).nullable();
            // Quoted, as the PHP twin writes it: the schema golden compares the DDL default.
            table.integer("steps_count").unsigned().default("0");
            table.tiny_integer("depth").unsigned().default("0");
            table.big_integer("parent_instance_id").unsigned().nullable().index();
            table.big_integer("parent_step_run_id").unsigned().nullable().index();
            table.big_integer("root_instance_id").unsigned().nullable().index();
            table.string("actor_mode").length(16);
            table.nullable_morphs("starter");
            table.string("failure_code").length(64).nullable();
            table.text("failure_message").nullable();
            table.string("failed_node_id").length(64).nullable();
            table.date_time("started_at").nullable();
            table.date_time("ended_at").nullable();
            table.integer("lock_version").unsigned().default("0");
            table.date_time("created_at").nullable();
            table.date_time("updated_at").nullable();
            table.date_time("deleted_at").nullable();
            table.index(["version_id", "status", "current_node_id"]).name("winst_overlay_idx");
            table.index(["definition_id", "created_at"]).name("winst_rate_idx");
            table.index(["status", "updated_at"]).name("winst_status_idx");
            table
                .foreign(["definition_id"])
                .references("workflow_definitions", ["id"])
                .name("winst_definition_fk");
            table
                .foreign(["version_id"])
                .references("workflow_versions", ["id"])
                .name("winst_version_fk");
            table
                .foreign(["parent_instance_id"])
                .references("workflow_instances", ["id"])
                .name("winst_parent_fk")
                .null_on_delete();
        })
        .await
}

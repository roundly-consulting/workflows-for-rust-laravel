//! Immutable published versions (and the one mutable draft) of a definition.

use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("workflow_versions", |table| {
            crate::keys::primary(table);
            crate::keys::id_column(table, "definition_id");
            table.integer("number").unsigned();
            table.string("status").length(16);
            table.string("schema_version").length(32);
            table.json("graph");
            table.json("trigger");
            table.string("trigger_type").length(16);
            table.string("trigger_key").length(191).nullable();
            table.string("actor_mode").length(16);
            table.json("settings");
            table.char("checksum").length(64);
            table.json("review_flags").nullable();
            table.date_time("published_at").nullable();
            crate::keys::morph::<crate::keys::UserKey>(table, "publisher");
            table.date_time("schedule_cursor_at").nullable();
            table.date_time("created_at").nullable();
            table.date_time("updated_at").nullable();
            table.date_time("deleted_at").nullable();
            table.unique(["definition_id", "number"]).name("wver_number_unique");
            table.index(["trigger_type", "trigger_key", "status"]).name("wver_trigger_idx");
            table
                .foreign(["definition_id"])
                .references("workflow_definitions", ["id"])
                .name("wver_definition_fk")
                .restrict_on_delete();
        })
        .await
}

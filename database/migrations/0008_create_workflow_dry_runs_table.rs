//! Logged dry runs.

use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("workflow_dry_runs", |table| {
            crate::keys::primary(table);
            crate::keys::id_column(table, "definition_id").index();
            crate::keys::id_column(table, "version_id").nullable().index();
            crate::keys::morph::<crate::keys::OwnerKey>(table, "owner");
            crate::keys::morph::<crate::keys::SubjectKey>(table, "subject");
            table.json("input").nullable();
            table.json("result");
            crate::keys::morph::<crate::keys::UserKey>(table, "requester");
            table.date_time("created_at").nullable();
            table.date_time("updated_at").nullable();
            table.date_time("deleted_at").nullable();
            table
                .foreign(["definition_id"])
                .references("workflow_definitions", ["id"])
                .name("wdry_definition_fk")
                .cascade_on_delete();
            table
                .foreign(["version_id"])
                .references("workflow_versions", ["id"])
                .name("wdry_version_fk")
                .null_on_delete();
        })
        .await
}

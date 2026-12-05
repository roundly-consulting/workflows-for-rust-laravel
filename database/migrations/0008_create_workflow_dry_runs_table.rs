//! Logged dry runs.

use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("workflow_dry_runs", |table| {
            table.id();
            table.big_integer("definition_id").unsigned().index();
            table.big_integer("version_id").unsigned().nullable().index();
            table.nullable_morphs("owner");
            table.nullable_morphs("subject");
            table.json("input").nullable();
            table.json("result");
            table.nullable_morphs("requester");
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

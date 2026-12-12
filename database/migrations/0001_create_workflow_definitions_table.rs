//! Workflow definitions: a key per owner scope, the current version and the webhook id.

use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("workflow_definitions", |table| {
            crate::keys::primary(table);
            table.string("key").length(100);
            table.string("name").length(200);
            table.text("description").nullable();
            crate::keys::morph::<crate::keys::OwnerKey>(table, "owner");
            table.string("owner_scope").length(191);
            table.string("subject_key").length(100).nullable();
            table.string("status").length(16);
            crate::keys::id_column(table, "current_version_id").nullable().index();
            table.string("webhook_id").length(26).nullable();
            table.unique(["webhook_id"]).name("wdef_hook_unique");
            table.date_time("created_at").nullable();
            table.date_time("updated_at").nullable();
            table.date_time("deleted_at").nullable();
            table.unique(["owner_scope", "key"]).name("wdef_key_unique");
        })
        .await
}

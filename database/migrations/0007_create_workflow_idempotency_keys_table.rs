//! The idempotency ledger: start keys (with a TTL) and step effects.

use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("workflow_idempotency_keys", |table| {
            table.id();
            table.string("scope").length(16);
            table.char("key").length(64);
            table.big_integer("definition_id").unsigned().nullable().index();
            table.big_integer("instance_id").unsigned().nullable().index();
            table.json("result").nullable();
            table.date_time("expires_at").nullable();
            table.index(["expires_at"]).name("widem_expires_idx");
            table.date_time("created_at").nullable();
            table.unique(["scope", "key"]).name("widem_unique");
            table
                .foreign(["definition_id"])
                .references("workflow_definitions", ["id"])
                .name("widem_definition_fk")
                .null_on_delete();
            table
                .foreign(["instance_id"])
                .references("workflow_instances", ["id"])
                .name("widem_instance_fk")
                .cascade_on_delete();
        })
        .await
}

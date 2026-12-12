//! Host tables keyed by this build's key types: members (users, `WORKFLOWS_KEY_TYPE`), tenants
//! (owners, `WORKFLOWS_OWNER_KEY_TYPE`) and tickets (subjects, `WORKFLOWS_SUBJECT_KEY_TYPE`).

use laravel::db::AnyTransaction;
use laravel::db::schema::Blueprint;

fn primary(table: &mut Blueprint, key_type: &str) {
    match key_type {
        "uuid" => {
            table.uuid("id");
            table.primary("id");
        }
        "ulid" => {
            table.ulid("id");
            table.primary("id");
        }
        _ => {
            table.id();
        }
    }
}

fn key(table: &mut Blueprint, name: &str, key_type: &str) {
    match key_type {
        "uuid" => table.uuid(name).nullable(),
        "ulid" => table.ulid(name).nullable(),
        _ => table.big_integer(name).nullable(),
    };
}

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    let (users, owners, subjects) = (
        workflows_for_rust_laravel::key_type(),
        workflows_for_rust_laravel::owner_key_type(),
        workflows_for_rust_laravel::subject_key_type(),
    );
    tx.schema()
        .create("key_members", |table| {
            primary(table, users);
            table.string("name");
            table.timestamps();
        })
        .await?;
    tx.schema()
        .create("key_tenants", |table| {
            primary(table, owners);
            table.string("name");
            table.string("plan").nullable();
            table.timestamps();
        })
        .await?;
    tx.schema()
        .create("key_tickets", |table| {
            primary(table, subjects);
            key(table, "tenant_id", owners);
            key(table, "assignee_id", users);
            table.string("title").nullable();
            table.boolean("urgent").nullable();
            table.timestamps();
            table.soft_deletes();
        })
        .await
}

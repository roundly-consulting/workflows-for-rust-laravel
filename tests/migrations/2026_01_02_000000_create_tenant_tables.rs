use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("tenants", |table| {
            table.id();
            table.string("name");
            table.string("region").nullable();
            table.json("fields").nullable();
            table.timestamps();
        })
        .await?;
    tx.schema()
        .create("tickets", |table| {
            table.id();
            table.big_integer("tenant_id").nullable();
            table.string("title").nullable();
            table.big_integer("requester_id").nullable();
            table.json("custom").nullable();
            table.timestamps();
        })
        .await?;
    tx.schema()
        .create("gadgets", |table| {
            table.id();
            table.string("name").nullable();
            table.big_integer("count").nullable();
            table.decimal("price", 10, 2).nullable();
            table.boolean("active").nullable();
            table.date("due_on").nullable();
            table.date_time("starts_at").nullable();
            table.string("kind").nullable();
            table.big_integer("owner_id").nullable();
            table.timestamps();
        })
        .await
}

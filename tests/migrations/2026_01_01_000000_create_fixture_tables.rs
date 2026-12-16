use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("companies", |table| {
            table.id();
            table.string("name");
            table.string("plan").nullable();
            table.timestamps();
            table.soft_deletes();
        })
        .await?;
    tx.schema()
        .create("users", |table| {
            table.id();
            table.string("name");
            table.string("email").nullable();
            table.big_integer("company_id").nullable();
            table.big_integer("manager_id").nullable();
            table.timestamps();
            table.soft_deletes();
        })
        .await?;
    tx.schema()
        .create("documents", |table| {
            table.id();
            table.big_integer("company_id").nullable();
            table.string("title").nullable();
            table.double("amount").nullable();
            table.string("priority").nullable();
            table.string("department").nullable();
            table.string("secret").nullable();
            table.boolean("urgent").nullable();
            table.date_time("due_on").nullable();
            table.big_integer("requester_id").nullable();
            table.big_integer("approver_id").nullable();
            table.timestamps();
            table.soft_deletes();
        })
        .await?;
    tx.schema()
        .create("purchase_requests", |table| {
            table.id();
            table.big_integer("company_id").nullable();
            table.string("title").nullable();
            table.string("state").nullable();
            table.timestamps();
        })
        .await?;
    tx.schema()
        .create("tasks", |table| {
            table.id();
            table.string("title");
            table.string("workflow_key").length(100).nullable().unique();
            table.timestamps();
        })
        .await
}

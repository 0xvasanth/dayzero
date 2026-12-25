//! The people who may write notes.

use dayzero::sea_orm_migration::{self, prelude::*, schema::*};

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let table = Table::create()
            .table("users")
            .col(big_pk_auto("id"))
            .col(string("name"))
            .col(string_uniq("token"))
            .to_owned();
        manager.create_table(table).await
    }
}

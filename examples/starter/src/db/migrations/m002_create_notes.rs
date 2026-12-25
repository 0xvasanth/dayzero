//! The notes. Their pictures are files, not rows.

use dayzero::sea_orm_migration::{self, prelude::*, schema::*};

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let table = Table::create()
            .table("notes")
            .col(big_pk_auto("id"))
            .col(string("title"))
            .to_owned();
        manager.create_table(table).await
    }
}

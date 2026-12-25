//! The changes to the tables, oldest first. One that has run somewhere stays as it is: the next
//! change is a new file, and it only runs if it is in the list below.

use dayzero::sea_orm_migration::prelude::*;

mod m001_create_users;
mod m002_create_notes;

pub struct Migrator;

#[async_trait::async_trait]
impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![
            Box::new(m001_create_users::Migration),
            Box::new(m002_create_notes::Migration),
        ]
    }
}

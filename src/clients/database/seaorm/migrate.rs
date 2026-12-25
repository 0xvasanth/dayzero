//! Running SeaORM's migrations, one copy of the app at a time.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures::FutureExt;
use sea_orm::{ActiveValue::Set, ConnectionTrait, DbConn, DbErr, EntityTrait, QueryTrait};
use sea_orm_migration::{MigrationTrait, MigratorTrait, SchemaManager, seaql_migrations};

use crate::clients::database::error::Cause;
use crate::clients::database::migrations::log_unknown;
use crate::clients::database::seaorm::connect::connect_one;
use crate::clients::database::seaorm::transaction::all_or_nothing;
use crate::clients::database::{DatabaseError, Migrations, Orm, Plan, turn};
use crate::config::DatabaseConfig;

impl<M: MigratorTrait + 'static> Migrations<DbConn> for M {
    fn plan(self) -> Plan {
        Plan::new(
            Orm::SeaOrm,
            |config| async move { migrate::<M>(&config).await },
        )
    }
}

async fn migrate<M: MigratorTrait>(config: &DatabaseConfig) -> Result<Vec<String>, DatabaseError> {
    let mut db = connect_one(config).await?;
    let applied = in_turn::<M>(&mut db, config).await;
    // The end of the connection gives the turn to the next copy.
    db.close().await.ok();
    applied
}

/// SeaORM's own `up` does the same, but it refuses a database with migrations that it does not
/// know, and does not say which one failed.
async fn in_turn<M: MigratorTrait>(
    db: &mut DbConn,
    config: &DatabaseConfig,
) -> Result<Vec<String>, DatabaseError> {
    let start = |error: DbErr| DatabaseError::MigrationStart(error.into());
    turn::wait(Duration::from_secs(config.migration_wait_secs), db, |db| {
        async move {
            let taken = db.query_one(&turn::take()).await.map_err(start)?;
            Ok(taken.is_some())
        }
        .boxed()
    })
    .await?;
    let db = &*db;

    let known = M::migrations();
    let before = M::get_migration_models(db).await.map_err(start)?;
    let mut unknown: Vec<_> = before.iter().map(|row| row.version.clone()).collect();
    unknown.retain(|name| !known.iter().any(|migration| migration.name() == name));
    log_unknown(&unknown);

    let mut applied = Vec::new();
    for migration in known {
        let name = migration.name().to_owned();
        if before.iter().any(|row| row.version == name) {
            continue;
        }
        tracing::info!(migration = name, "running a migration");
        if let Err(cause) = apply::<M>(db, migration.as_ref()).await {
            return Err(DatabaseError::Migration { name, cause });
        }
        applied.push(name);
    }
    Ok(applied)
}

async fn apply<M: MigratorTrait>(db: &DbConn, migration: &dyn MigrationTrait) -> Result<(), Cause> {
    // Some changes, such as an index that is built while the table stays in use, cannot run in
    // a transaction.
    if migration.use_transaction() == Some(false) {
        migration.up(&SchemaManager::new(db)).await?;
        record::<M>(db, migration.name()).await?;
        return Ok(());
    }
    all_or_nothing(db, async |tx| {
        migration.up(&SchemaManager::new(tx)).await?;
        Ok(record::<M>(tx, migration.name()).await?)
    })
    .await
}

/// Run a statement that cannot be in a transaction, on a connection of its own.
pub(crate) async fn run_statement(
    config: &DatabaseConfig,
    statement: &str,
) -> Result<(), DatabaseError> {
    let db = connect_one(config).await?;
    let done = db.execute_unprepared(statement).await;
    db.close().await.ok();
    done.map(|_| ())
        .map_err(|error| DatabaseError::Statement(error.into()))
}

/// Note in SeaORM's own table that a migration ran.
async fn record<M: MigratorTrait>(db: &impl ConnectionTrait, name: &str) -> Result<(), DbErr> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let mut row = seaql_migrations::Entity::insert(seaql_migrations::ActiveModel {
        version: Set(name.to_owned()),
        applied_at: Set(i64::try_from(now.as_secs()).unwrap_or(i64::MAX)),
    });
    row.query().into_table(M::migration_table_name());
    row.exec_without_returning(db).await?;
    Ok(())
}

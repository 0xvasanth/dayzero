//! Running Toasty's migrations, one copy of the app at a time.

use std::sync::Arc;
use std::time::Duration;

use ::toasty::{Db, migration::MigrationSet};
use futures::FutureExt;
use sea_query::PostgresQueryBuilder;
use toasty_core::driver::operation::{RawSql, RawSqlRet};
use toasty_core::driver::{Capability, Connection};
use toasty_core::schema::db::Migration;
use toasty_core::schema::{Builder, app};
use toasty_core::{Error, Result, Schema};

use crate::clients::database::migrations::log_unknown;
use crate::clients::database::toasty::driver::LazyDriver;
use crate::clients::database::toasty::error::without_values;
use crate::clients::database::toasty::list::MigrationList;
use crate::clients::database::{DatabaseError, Migrations, Orm, Plan, turn};
use crate::config::DatabaseConfig;

impl Migrations<Db> for MigrationSet {
    fn plan(self) -> Plan {
        MigrationList::new(self).plan()
    }
}

impl Migrations<Db> for MigrationList {
    fn plan(self) -> Plan {
        let list = Arc::new(self);
        Plan::new(Orm::Toasty, move |config| {
            let list = Arc::clone(&list);
            async move { migrate(&list, &config).await }
        })
    }
}

/// One connection takes the turn and runs the migrations. If it breaks, both end together, so no
/// other copy starts while this one still changes something.
async fn migrate(
    list: &MigrationList,
    config: &DatabaseConfig,
) -> Result<Vec<String>, DatabaseError> {
    let entries = list.entries()?;
    let start = |error: Error| DatabaseError::MigrationStart(error.into());

    let driver = LazyDriver::new(config).await?;
    let mut connection = driver.open(config).await?;
    let no_models = no_models().map_err(start)?;
    let limit = Duration::from_secs(config.migration_wait_secs);
    turn::wait(limit, &mut connection, |connection| {
        let schema = Arc::clone(&no_models);
        async move { take_turn(connection.as_mut(), &schema).await.map_err(start) }.boxed()
    })
    .await?;

    let before = connection.applied_migrations().await.map_err(start)?;
    let before: Vec<u64> = before.iter().map(|migration| migration.id()).collect();
    let unknown = before
        .iter()
        .filter(|id| !entries.iter().any(|entry| entry.id == **id));
    log_unknown(&unknown.map(u64::to_string).collect::<Vec<_>>());

    let mut applied = Vec::new();
    for entry in entries.iter().filter(|entry| !before.contains(&entry.id)) {
        tracing::info!(migration = entry.name, "running a migration");
        let migration = Migration::new_sql(entry.text.clone());
        let result = connection
            .apply_migration(entry.id, &entry.name, &migration)
            .await;
        result.map_err(|error| DatabaseError::Migration {
            name: entry.name.clone(),
            cause: without_values(error),
        })?;
        applied.push(entry.name.clone());
    }
    Ok(applied)
}

async fn take_turn(connection: &mut dyn Connection, schema: &Arc<Schema>) -> Result<bool> {
    let take = turn::take().to_string(PostgresQueryBuilder);
    Ok(run(connection, schema, take).await? == 1)
}

/// Run a statement, and return how many rows it gave or changed.
async fn run(
    connection: &mut dyn Connection,
    schema: &Arc<Schema>,
    statement: String,
) -> Result<u64> {
    let statement = RawSql {
        sql: statement,
        params: Vec::new(),
        ret: RawSqlRet::None,
    };
    let answer = connection.exec(schema, statement.into()).await?;
    Ok(answer.values.into_count())
}

/// Toasty wants a schema with every call, also for one that has nothing to do with a model.
fn no_models() -> Result<Arc<Schema>> {
    let schema = Builder::new().build(app::Schema::default(), &Capability::POSTGRESQL)?;
    Ok(Arc::new(schema))
}

/// Run a statement that cannot be in a transaction, on a connection of its own.
#[cfg(not(feature = "seaorm"))]
pub(crate) async fn run_statement(
    config: &DatabaseConfig,
    statement: &str,
) -> std::result::Result<(), DatabaseError> {
    let failed = |error: Error| DatabaseError::Statement(error.into());
    let mut connection = LazyDriver::new(config).await?.open(config).await?;
    let schema = no_models().map_err(failed)?;
    let done = run(connection.as_mut(), &schema, statement.to_owned()).await;
    done.map(|_| ()).map_err(failed)
}

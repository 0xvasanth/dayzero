//! The migrations of an app, whichever ORM they are for.

use std::fmt;
use std::future::Future;

use futures::future::{BoxFuture, FutureExt};

use crate::clients::database::DatabaseError;
use crate::config::DatabaseConfig;

type Run =
    dyn Fn(DatabaseConfig) -> BoxFuture<'static, Result<Vec<String>, DatabaseError>> + Send + Sync;

/// The changes to an app's tables, in the order they run.
///
/// SeaORM's own migrator is one, and so are the files that Toasty's tool writes, with or without
/// [steps in Rust](crate::database::toasty::MigrationList) between them. An app does not
/// implement it.
///
/// `Db` is the connection of the ORM. The compiler finds it, so it is never written out.
pub trait Migrations<Db> {
    /// Prepare them to run.
    fn plan(self) -> Plan;
}

/// The library that reads and writes the app's tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Orm {
    /// [SeaORM](https://docs.rs/sea-orm), the feature `seaorm`.
    SeaOrm,
    /// [Toasty](https://docs.rs/toasty), the feature `toasty`.
    Toasty,
}

/// Migrations that are ready to run.
pub struct Plan {
    orm: Orm,
    run: Box<Run>,
}

impl Plan {
    pub(super) fn new<Done>(
        orm: Orm,
        run: impl Fn(DatabaseConfig) -> Done + Send + Sync + 'static,
    ) -> Self
    where
        Done: Future<Output = Result<Vec<String>, DatabaseError>> + Send + 'static,
    {
        Self {
            orm,
            run: Box::new(move |config| run(config).boxed()),
        }
    }

    /// The ORM they are written for.
    pub fn orm(&self) -> Orm {
        self.orm
    }

    /// Run the migrations that the database does not have yet, and return their names.
    ///
    /// Copies of the app that start together take turns: one runs them, and the others wait for
    /// up to `migration_wait_secs` and then find nothing left to do. A copy that is killed gives
    /// up its turn.
    ///
    /// Each migration runs in a transaction of its own. When one fails, it is undone, the error
    /// names it, and those before it stay. A SeaORM migration can ask to run without a transaction,
    /// and then has to be able to run again after it failed.
    ///
    /// Migrations of a newer version of the app that the
    /// database has already are logged and left alone, so an older version can start again.
    ///
    /// This opens one connection of its own to the address in `config`, and closes it at the
    /// end. It must lead to Postgres itself or to a pooler in session mode, because the turn
    /// belongs to the connection.
    pub async fn run(&self, config: &DatabaseConfig) -> Result<Vec<String>, DatabaseError> {
        let applied = (self.run)(config.clone()).await?;
        tracing::info!(?applied, "the database is up to date");
        Ok(applied)
    }
}

impl fmt::Debug for Plan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Plan").field("orm", &self.orm).finish()
    }
}

/// Say which migrations the database has and this version of the app does not know.
pub(super) fn log_unknown(names: &[String]) {
    if !names.is_empty() {
        tracing::warn!(
            ?names,
            "the database has migrations that this version of the app does not know, so a newer \
             version has run before"
        );
    }
}

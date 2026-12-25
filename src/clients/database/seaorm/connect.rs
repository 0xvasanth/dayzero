//! Opening the database for SeaORM, and closing it at the end.

use std::any::TypeId;
use std::time::Duration;

use futures::future::join_all;
use sea_orm::DbConn;
use tokio::time::timeout;

use crate::clients::database::DatabaseError;
use crate::clients::database::seaorm::health;
#[cfg(feature = "postgres")]
use crate::clients::database::seaorm::postgres::{open, open_one};
use crate::clients::{Clients, Connected, Planned, Unasked};
use crate::config::DatabaseConfig;
use crate::runtime::{Shutdown, time_to_wait};

/// The most that closing may take. Requests and jobs have ended by then, so a connection that is
/// still in use was forgotten.
const CLOSE_LIMIT: Duration = Duration::from_secs(1);

/// Open the database for SeaORM.
///
/// The result is a pool that SeaORM shares between all its clones. Its settings are described in
/// [`DatabaseConfig`]. For up to `connect_timeout_secs`, this waits for a database that is still
/// starting. With `required: false` it does not ask the database at all, and the pool connects
/// when it is used.
///
/// An error never shows the password. A connection that stops answering is replaced, and each
/// query that takes longer than a second is logged, without its values.
pub async fn connect(config: &DatabaseConfig) -> Result<DbConn, DatabaseError> {
    open(config).await
}

/// Open it at start, if the app uses SeaORM.
pub(crate) fn plan(name: &str, section: DatabaseConfig) -> Planned {
    let kinds = [TypeId::of::<DbConn>()];
    let planned = Planned::new("database", name, kinds, move |name| async move {
        let db = connect(&section).await?;
        let check = health(&db).required(section.required);
        Ok::<_, DatabaseError>(Connected::client(&name, db).health(check))
    });
    planned.unasked(Unasked::LeaveOut)
}

/// Close the connections when everything that uses them has ended, also those of the databases
/// with a name.
pub(crate) fn close_on(shutdown: &Shutdown, clients: &Clients) {
    close(shutdown, clients.all::<DbConn>());
}

/// The same for the main one alone, if the app has just added it as its own.
pub(crate) fn close_own_on(shutdown: &Shutdown, clients: &Clients, kind: TypeId) {
    if kind == TypeId::of::<DbConn>() {
        close(shutdown, clients.try_get().into_iter().collect());
    }
}

fn close(shutdown: &Shutdown, pools: Vec<DbConn>) {
    if !pools.is_empty() {
        shutdown.on_cleanup_until("database", move |end| async move {
            // It waits for the connections that are in use, and one of them can have gone silent.
            // All at once, so that a server that is gone does not use up the time of the others.
            let closing = join_all(pools.into_iter().map(DbConn::close));
            let limit = CLOSE_LIMIT.min(time_to_wait(end));
            timeout(limit, closing).await.ok();
        });
    }
}

/// Open a single connection. It is never replaced, because the turn to migrate belongs to it.
pub(super) async fn connect_one(config: &DatabaseConfig) -> Result<DbConn, DatabaseError> {
    open_one(config).await
}

#[cfg(not(feature = "postgres"))]
async fn open(_: &DatabaseConfig) -> Result<DbConn, DatabaseError> {
    Err(DatabaseError::MissingFeature("postgres"))
}

#[cfg(not(feature = "postgres"))]
async fn open_one(config: &DatabaseConfig) -> Result<DbConn, DatabaseError> {
    open(config).await
}

#[cfg(all(test, feature = "postgres"))]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use tokio::net::TcpListener;

    use super::*;
    use crate::runtime::ShutdownTimings;

    /// A query can still wait for it when the app stops.
    #[tokio::test]
    async fn a_silent_database_leaves_time_for_the_other_cleanup_hooks() {
        let silent = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("postgres://app@{}/db", silent.local_addr().unwrap());
        let config = DatabaseConfig {
            required: false,
            ..DatabaseConfig::new(url)
        };
        let db = connect(&config).await.unwrap();

        let shutdown = Shutdown::new(ShutdownTimings {
            cleanup_timeout: Duration::from_millis(400),
            ..Default::default()
        });
        let ran = Arc::new(AtomicBool::new(false));
        let last = Arc::clone(&ran);
        shutdown.on_cleanup("the last traces", move || async move {
            last.store(true, Ordering::Relaxed);
        });
        close(&shutdown, vec![db.clone()]);
        let query = tokio::spawn(async move { db.ping().await });
        let _opened = silent.accept().await.unwrap();
        shutdown.run_cleanup().await;
        assert!(ran.load(Ordering::Relaxed));
        query.abort();
    }
}

//! The pool, made with sqlx.
//!
//! SeaORM's own `connect` writes the address with its password into its trace, and does not say
//! why a connection failed. So the pool is made here and handed to SeaORM.

use std::io;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use sea_orm::sqlx::postgres::{PgConnectOptions, PgConnection, PgPoolOptions};
use sea_orm::sqlx::{self, Connection};
use sea_orm::{DbConn, SqlxPostgresConnector};

use crate::clients::database::DatabaseError;
use crate::clients::database::address::Address;
use crate::clients::database::meaning::Meaning;
use crate::clients::database::ready::{first_connection, limit};
use crate::clients::database::seaorm::error::meaning_of_sqlx;
use crate::config::DatabaseConfig;

/// How long a connection of the pool may take to answer before it is replaced.
const ANSWER_LIMIT: Duration = Duration::from_secs(5);

/// The pool of the app.
pub(super) async fn open(config: &DatabaseConfig) -> Result<DbConn, DatabaseError> {
    let (options, server) = options(config)?;
    if config.required {
        ask(config, &options, &server).await?;
    }
    let pool = PgPoolOptions::new()
        .max_connections(config.pool_size)
        .acquire_timeout(config.connect_timeout())
        .idle_timeout(limit(config.idle_timeout_secs))
        .max_lifetime(limit(config.max_lifetime_secs))
        // sqlx tests a connection before and after its use as well, but without a limit. Once
        // the network goes silent, each connection would keep its place in the pool for good.
        .test_before_acquire(false)
        .before_acquire(|connection, _| Box::pin(answers(connection)))
        .after_release(|connection, _| Box::pin(answers(connection)))
        .connect_lazy_with(options);
    Ok(SqlxPostgresConnector::from_sqlx_postgres_pool(pool))
}

/// A pool with one connection that is never replaced, not even when it breaks. A second one would
/// migrate without having the turn.
pub(super) async fn open_one(config: &DatabaseConfig) -> Result<DbConn, DatabaseError> {
    let (options, server) = options(config)?;
    ask(config, &options, &server).await?;
    let opened = AtomicBool::new(false);
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(config.connect_timeout())
        .idle_timeout(None)
        .max_lifetime(None)
        .test_before_acquire(false)
        .after_connect(move |_, _| {
            let is_second = opened.swap(true, Ordering::Relaxed);
            Box::pin(async move {
                match is_second {
                    true => Err(io::Error::other("the connection was lost").into()),
                    false => Ok(()),
                }
            })
        })
        .connect_lazy_with(options);
    Ok(SqlxPostgresConnector::from_sqlx_postgres_pool(pool))
}

/// The address for sqlx, and the server in it for messages.
fn options(config: &DatabaseConfig) -> Result<(PgConnectOptions, String), DatabaseError> {
    let address = Address::check(config)?;
    if address.requires_channel_binding() {
        // sqlx ignores it, and would send the password to whoever answers.
        return Err(DatabaseError::Address(
            "SeaORM cannot do `channel_binding=require`. Leave it out, and use \
             `sslmode=verify-full` to be sure of the server"
                .to_owned(),
        ));
    }
    let options = PgConnectOptions::from_str(&address.url)
        .map_err(|error| DatabaseError::Address(error.to_string()))?;
    Ok((options, address.server))
}

/// Open one connection and close it, because the pool does not say why it cannot connect.
async fn ask(
    config: &DatabaseConfig,
    options: &PgConnectOptions,
    server: &str,
) -> Result<(), DatabaseError> {
    let connection = first_connection(server, config, || async {
        PgConnection::connect_with(options)
            .await
            .map_err(|error| DatabaseError::Connect {
                server: server.to_owned(),
                temporary: meaning_of_sqlx(&error) == Meaning::Unavailable,
                cause: error.into(),
            })
    });
    // It worked, so it does not matter how it ends.
    connection.await?.close().await.ok();
    Ok(())
}

/// Whether a connection still works. After an error, the pool drops it and opens a new one.
async fn answers(connection: &mut PgConnection) -> Result<bool, sqlx::Error> {
    match tokio::time::timeout(ANSWER_LIMIT, connection.ping()).await {
        Ok(answer) => answer.map(|()| true),
        Err(_) => Err(io::Error::from(io::ErrorKind::TimedOut).into()),
    }
}

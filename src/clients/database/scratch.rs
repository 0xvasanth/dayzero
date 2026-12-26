//! A database of its own for one test.
//!
//! The two statements here are the only SQL text in dayzero: no ORM has them, and neither does
//! sea-query. The name in them is made here, so nothing from outside gets into the text.

use std::time::Duration;

use tokio::time::{Instant, timeout};
use url::Url;

use crate::clients::database::DatabaseError;
use crate::config::DatabaseConfig;
use crate::runtime::retry;
use crate::types::time_ordered_id;

/// The limit on one statement. A server with much to do takes seconds to copy an empty database.
const STATEMENT_LIMIT: Duration = Duration::from_secs(30);
/// How long after a failure the deleting is tried again, and the limit on each connection for it.
const DELETE_LIMIT: Duration = Duration::from_secs(10);
const DELETE_CONNECT_SECS: u64 = 2;
/// The first and the longest pause between two tries to delete.
const DELETE_PAUSES: (Duration, Duration) = (Duration::from_millis(100), Duration::from_secs(1));

/// An empty database on the server of the settings. It is deleted when this is dropped, also
/// after a test that failed.
pub(crate) struct ScratchDatabase {
    server: DatabaseConfig,
    name: String,
}

impl ScratchDatabase {
    /// The user of `server` needs the right `CREATEDB`.
    pub(crate) async fn create(server: &DatabaseConfig) -> Result<Self, DatabaseError> {
        let name = format!("test_{}", time_ordered_id().replace('-', ""));
        let created = run(server, &format!("CREATE DATABASE {name}")).await;
        if let Err(DatabaseError::Statement(_)) = created {
            // Maybe only the answer was lost.
            delete(server, &name);
        }
        created?;
        Ok(Self {
            server: server.clone(),
            name,
        })
    }

    /// Whether it stands for the database that `section` leads to, whoever logs in there.
    pub(crate) fn replaces(&self, section: &DatabaseConfig) -> bool {
        place(&self.server.url) == place(&section.url)
    }

    /// The same settings, for the new database.
    pub(crate) fn config(&self) -> DatabaseConfig {
        DatabaseConfig {
            url: with_name(&self.server.url, &self.name),
            ..self.server.clone()
        }
    }
}

impl Drop for ScratchDatabase {
    fn drop(&mut self) {
        delete(&self.server, &self.name);
    }
}

/// Delete a database and wait for it, in a thread of its own, because the runtime of the test may
/// already be on its way out. A database that is not there is fine, so this can be repeated when
/// the connection breaks.
fn delete(server: &DatabaseConfig, name: &str) {
    let server = DatabaseConfig {
        connect_timeout_secs: DELETE_CONNECT_SECS,
        ..server.clone()
    };
    // `FORCE` ends the connections that the test still has open.
    let statement = format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)");
    let deleting = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build();
        let runtime = runtime.map_err(|error| error.to_string())?;
        let deleted = runtime.block_on(async {
            let end = Instant::now() + DELETE_LIMIT;
            let what = "deleting a test database";
            let delete = || run(&server, &statement);
            retry(what, DELETE_PAUSES, end, |_| true, delete).await
        });
        deleted.map_err(|error| error.to_string())
    });
    if let Ok(Err(error)) = deleting.join() {
        tracing::warn!(database = name, error, "a test database is left over");
    }
}

/// Run one statement on a connection of its own, with whichever ORM is built in.
async fn run(server: &DatabaseConfig, statement: &str) -> Result<(), DatabaseError> {
    #[cfg(feature = "seaorm")]
    let done = super::seaorm::run_statement(server, statement);
    #[cfg(not(feature = "seaorm"))]
    let done = super::toasty::run_statement(server, statement);
    let done = timeout(STATEMENT_LIMIT, done).await;
    done.unwrap_or_else(|_| {
        let cause = format!("no answer within {STATEMENT_LIMIT:?}");
        Err(DatabaseError::Statement(cause.into()))
    })
}

/// The same address with the database `name`. An address that cannot be read stays as it is, and
/// the ORM says what is wrong with it.
fn with_name(address: &str, name: &str) -> String {
    let Ok(mut url) = Url::parse(address) else {
        return address.to_owned();
    };
    url.set_path(name);
    // This one would count more than the path.
    let others = url.query_pairs().into_owned();
    let others: Vec<_> = others.filter(|(key, _)| key != "dbname").collect();
    url.set_query(None);
    if !others.is_empty() {
        url.query_pairs_mut().extend_pairs(others);
    }
    url.into()
}

/// The host, the port and the name of a database. For an address that cannot be read, its text.
fn place(address: &str) -> (String, u16, String) {
    let Ok(url) = Url::parse(address) else {
        return (address.to_owned(), 0, String::new());
    };
    let parameter = |name: &str| {
        let found = url.query_pairs().find(|(key, _)| key == name);
        found.map(|(_, value)| value.into_owned())
    };
    let host = parameter("host").or(url.host_str().map(str::to_owned));
    let port = parameter("port").and_then(|port| port.parse().ok());
    let name = parameter("dbname").unwrap_or(url.path().trim_start_matches('/').to_owned());
    (
        host.unwrap_or_default(),
        port.or(url.port()).unwrap_or(5432),
        name,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_name_of_the_database_changes() {
        let cases = [
            (
                "postgres://u:p%40@db:5432/notes",
                "postgres://u:p%40@db:5432/test_1",
            ),
            ("postgres://db", "postgres://db/test_1"),
            (" postgres://db/notes\n", "postgres://db/test_1"),
            (
                "postgres://db/notes?sslmode=require&dbname=other",
                "postgres://db/test_1?sslmode=require",
            ),
            ("not an address", "not an address"),
        ];
        for (address, expected) in cases {
            assert_eq!(with_name(address, "test_1"), expected);
        }
    }

    #[test]
    fn two_logins_can_lead_to_one_database() {
        let same = [
            "postgres://ann:x@db/notes",
            "postgres://reports@db:5432/notes?sslmode=require",
            "postgres://db/other?dbname=notes",
            " postgres://db/notes\n",
        ];
        for address in same {
            assert_eq!(place(address), place("postgres://db/notes"), "{address}");
        }
        for address in [
            "postgres://db/other",
            "postgres://db:1/notes",
            "postgres://x/notes",
        ] {
            assert_ne!(place(address), place("postgres://db/notes"), "{address}");
        }
    }
}

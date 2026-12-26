//! The `database` section.

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use serde::Deserialize;
use serde::de::{Deserializer, Error as _, Unexpected};

use crate::config::checks::{
    LONGEST_SECS, NAMED_INSIDE, at_least_one, named_sections, not_blank, time_limit, yes,
};
use crate::config::redact::redact_url;

/// How the app reaches its database. Only `url` has no default.
///
/// ```yaml
/// database:
///   url: postgres://localhost/notes
///   pool_size: 20
///   named:
///     reports:
///       url: postgres://replica.internal/notes
///       required: false
/// ```
///
/// There is no setting for the ORM: the one that the app's routes, jobs or migrations use
/// opens the database.
#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct DatabaseConfig {
    /// The address, `postgres://user:password@host:5432/name`. Must not be blank.
    ///
    /// Some characters of a password have another meaning in an address. Write `@` as
    /// `%40`, `/` as `%2F`, `?` as `%3F`, `#` as `%23` and `%` as `%25`.
    #[serde(deserialize_with = "not_blank")]
    pub url: String,
    /// Most connections that each copy of the app opens. At least 1.
    #[serde(default = "default_pool_size")]
    #[serde(deserialize_with = "at_least_one")]
    pub pool_size: u32,
    /// Seconds to wait for a connection, whether a new one is opened or all are in use. At
    /// start, a database that is not up yet gets this long as well. At least 1.
    #[serde(default = "default_connect_timeout_secs")]
    #[serde(deserialize_with = "time_limit")]
    pub connect_timeout_secs: u64,
    /// Seconds that a query of Toasty may take. After that it fails, and its connection is
    /// replaced. 0 for no limit.
    ///
    /// Toasty goes on waiting for the answer when the caller has given up. Without this limit, a
    /// query in a network that went silent would keep its connection for good. SeaORM ignores this
    /// setting: it replaces a connection that still does not answer a few seconds after its caller
    /// gave up, so a limit around the call is enough.
    ///
    /// The default is longer than that of `server.time_limit_secs`. A query that really needs
    /// longer fails as well, so raise it, or set 0, for an app with long queries in its jobs or in
    /// routes with a longer `time_limit`. Migrations have no such limit.
    ///
    /// The database may go on with such a query until it is done, or save such a transaction. Until
    /// then its connection comes on top of `pool_size`.
    #[serde(default = "default_query_timeout_secs")]
    pub query_timeout_secs: u64,
    /// Seconds before an unused connection is closed. 0 for no limit.
    #[serde(default = "default_idle_timeout_secs")]
    pub idle_timeout_secs: u64,
    /// Seconds before any connection is replaced by a new one. 0 for no limit.
    #[serde(default = "default_max_lifetime_secs")]
    pub max_lifetime_secs: u64,
    /// Seconds to wait at start while another copy of the app runs the migrations. At
    /// least 1.
    #[serde(default = "default_migration_wait_secs")]
    #[serde(deserialize_with = "at_least_one")]
    pub migration_wait_secs: u64,
    /// Whether the app stops at start if the database does not answer. An app with migrations
    /// stops then in any case, because they run at start.
    #[serde(default = "yes")]
    pub required: bool,
    /// More databases, each with a whole section. A handler asks for one by its name, see
    /// [`Named`](crate::Named). A name has only small letters, digits and `_`, so that a variable
    /// such as `NOTES_DATABASE_NAMED_REPORTS_URL` reaches it.
    #[serde(default, deserialize_with = "named_databases")]
    pub named: BTreeMap<String, DatabaseConfig>,
}

impl DatabaseConfig {
    /// The defaults for the database at `url`.
    ///
    /// ```
    /// use dayzero::config::DatabaseConfig;
    ///
    /// let config = DatabaseConfig { pool_size: 2, ..DatabaseConfig::new("postgres://localhost/notes") };
    /// assert_eq!(config.connect_timeout_secs, 30);
    /// ```
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            pool_size: default_pool_size(),
            connect_timeout_secs: default_connect_timeout_secs(),
            query_timeout_secs: default_query_timeout_secs(),
            idle_timeout_secs: default_idle_timeout_secs(),
            max_lifetime_secs: default_max_lifetime_secs(),
            migration_wait_secs: default_migration_wait_secs(),
            required: true,
            named: BTreeMap::new(),
        }
    }

    /// `connect_timeout_secs`, also when the app built these settings itself.
    #[allow(dead_code, reason = "only the ORMs connect")]
    pub(crate) fn connect_timeout(&self) -> Duration {
        Duration::from_secs(self.connect_timeout_secs.min(LONGEST_SECS))
    }
}

fn named_databases<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, DatabaseConfig>, D::Error> {
    let named: BTreeMap<String, DatabaseConfig> = named_sections(deserializer)?;
    match named.values().all(|one| one.named.is_empty()) {
        true => Ok(named),
        false => Err(D::Error::invalid_value(Unexpected::Map, &NAMED_INSIDE)),
    }
}

fn default_pool_size() -> u32 {
    10
}
fn default_connect_timeout_secs() -> u64 {
    30
}
fn default_query_timeout_secs() -> u64 {
    60
}
fn default_idle_timeout_secs() -> u64 {
    600
}
fn default_max_lifetime_secs() -> u64 {
    1800
}
fn default_migration_wait_secs() -> u64 {
    300
}

impl fmt::Debug for DatabaseConfig {
    /// Hides the password in `url`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            url,
            pool_size,
            connect_timeout_secs,
            query_timeout_secs,
            idle_timeout_secs,
            max_lifetime_secs,
            migration_wait_secs,
            required,
            named,
        } = self;
        f.debug_struct("DatabaseConfig")
            .field("url", &redact_url(url))
            .field("pool_size", pool_size)
            .field("connect_timeout_secs", connect_timeout_secs)
            .field("query_timeout_secs", query_timeout_secs)
            .field("idle_timeout_secs", idle_timeout_secs)
            .field("max_lifetime_secs", max_lifetime_secs)
            .field("migration_wait_secs", migration_wait_secs)
            .field("required", required)
            .field("named", named)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ServerConfig;

    #[test]
    fn a_named_database_has_the_same_defaults_and_checks_as_the_main_one() {
        let read = |named: &str| {
            let json = format!(
                r#"{{"url": "postgres://localhost/a", "pool_size": 3, "named": {{"reports": {named}}}}}"#
            );
            serde_json::from_str::<DatabaseConfig>(&json)
        };

        let config = read(r#"{"url": "postgres://localhost/b"}"#).unwrap();
        assert_eq!(
            config.named["reports"],
            DatabaseConfig::new("postgres://localhost/b"),
            "nothing is taken over from the main one"
        );
        assert!(read("{}").is_err(), "a url is needed");
        assert!(read(r#"{"url": "postgres://localhost/b", "pool_size": 0}"#).is_err());

        // Nothing would ever connect to it.
        let inner = r#"{"url": "postgres://b", "named": {"x": {"url": "postgres://c"}}}"#;
        let error = read(inner).unwrap_err().to_string();
        assert!(error.contains(NAMED_INSIDE), "{error}");
    }

    /// Otherwise it would end a query that a request still waits for.
    #[test]
    fn a_query_may_take_longer_than_a_request() {
        let database = DatabaseConfig::new("postgres://localhost/a");
        assert!(database.query_timeout_secs > ServerConfig::default().time_limit_secs);
    }

    #[test]
    fn no_password_is_printed_not_even_of_a_named_database() {
        let mut config = DatabaseConfig::new("postgres://app:hunter2@localhost/a");
        config.named.insert(
            "reports".into(),
            DatabaseConfig::new("postgres://app:hunter3@localhost/b"),
        );
        let printed = format!("{config:?}");
        assert!(!printed.contains("hunter"), "{printed}");
        assert!(
            printed.contains("reports") && printed.contains("localhost/b"),
            "{printed}"
        );
    }
}

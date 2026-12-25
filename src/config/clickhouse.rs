//! The `clickhouse` section.

use std::collections::BTreeMap;
use std::fmt;

use serde::Deserialize;
use serde::de::{Deserializer, Error as _, Unexpected};

use crate::config::checks::at_least_one;
use crate::config::redact::{redact_secret, redact_url};

/// ClickHouse settings.
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct ClickHouseConfig {
    /// Whether the app may only start when a server answers. Off by default: then a warning
    /// is logged, and calls fail until a server is back.
    pub required: bool,
    /// The HTTP address of each server, in order of preference, such as
    /// `https://ch-1:8443` or `http://localhost:8123`. `https` uses the certificates
    /// trusted by the system, or those in the file named by `SSL_CERT_FILE`.
    #[serde(deserialize_with = "server_urls")]
    pub urls: Vec<String>,
    /// Default database.
    pub database: String,
    /// User name.
    pub username: String,
    /// Password.
    pub password: String,
    /// Compress data in both directions with LZ4.
    pub compression: bool,
    /// Seconds to open a connection, and to wait when checking that a server is alive.
    /// At least 1.
    #[serde(deserialize_with = "at_least_one")]
    pub connect_timeout_secs: u64,
    /// Seconds a read may take in all, including failover. When streaming, seconds
    /// without any new data. At least 1.
    #[serde(deserialize_with = "at_least_one")]
    pub query_timeout_secs: u64,
    /// Seconds an insert or another statement may take in all. At least 1.
    #[serde(deserialize_with = "at_least_one")]
    pub write_timeout_secs: u64,
    /// ClickHouse settings sent with every request, such as `max_threads`.
    pub settings: BTreeMap<String, String>,
}

impl Default for ClickHouseConfig {
    fn default() -> Self {
        Self {
            required: false,
            urls: vec!["http://localhost:8123".into()],
            database: "default".into(),
            username: "default".into(),
            password: String::new(),
            compression: true,
            connect_timeout_secs: 5,
            query_timeout_secs: 30,
            write_timeout_secs: 60,
            settings: BTreeMap::new(),
        }
    }
}

impl fmt::Debug for ClickHouseConfig {
    /// Hides the password, and the values of `settings`, which can hold keys too.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            required,
            urls,
            database,
            username,
            password,
            compression,
            connect_timeout_secs,
            query_timeout_secs,
            write_timeout_secs,
            settings,
        } = self;
        let urls: Vec<String> = urls.iter().map(|url| redact_url(url)).collect();
        f.debug_struct("ClickHouseConfig")
            .field("required", required)
            .field("urls", &urls)
            .field("database", database)
            .field("username", username)
            .field("password", &redact_secret(password))
            .field("compression", compression)
            .field("connect_timeout_secs", connect_timeout_secs)
            .field("query_timeout_secs", query_timeout_secs)
            .field("write_timeout_secs", write_timeout_secs)
            .field("settings", &settings.keys().collect::<Vec<_>>())
            .finish()
    }
}

fn server_urls<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<String>, D::Error> {
    let urls = Vec::deserialize(deserializer)?;
    if check_urls(&urls).is_err() {
        return Err(D::Error::invalid_value(
            Unexpected::Other("other text"),
            &"addresses such as https://ch-1:8443, at least one and without user or password",
        ));
    }
    Ok(urls)
}

/// What is wrong with `urls`, if anything. Names a URL by its position, since a malformed one
/// may hold a password.
pub(crate) fn check_urls(urls: &[String]) -> Result<(), String> {
    if urls.is_empty() {
        return Err("urls must name at least one server".into());
    }
    for (number, url) in (1..).zip(urls) {
        let rest = url
            .strip_prefix("https://")
            .or_else(|| url.strip_prefix("http://"));
        let problem = match rest {
            None => "must start with http:// or https://",
            Some(rest) if rest.contains('@') => {
                "must not hold credentials, use username and password"
            }
            Some(rest) if rest.starts_with('/') || rest.is_empty() || rest.contains(['?', '#']) => {
                "is not a server address"
            }
            Some(_) => continue,
        };
        return Err(format!("urls: number {number} {problem}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::config::{Config, Loader};

    fn load(vars: &[(&str, &str)]) -> Result<Config, crate::config::Error> {
        Loader::new("APP").vars(vars.iter().copied()).load()
    }

    #[test]
    fn it_is_off_until_a_setting_names_it() {
        assert_eq!(load(&[]).unwrap().clickhouse, None);
        let vars = [
            ("APP_CLICKHOUSE_URLS", "http://a:8123,https://b:8443"),
            ("APP_CLICKHOUSE_PASSWORD", "hunter2"),
        ];
        let config = load(&vars).unwrap().clickhouse.unwrap();
        assert_eq!(config.urls, ["http://a:8123", "https://b:8443"]);
        assert!(!config.required);
        assert!(!format!("{config:?}").contains("hunter2"));
    }

    #[test]
    fn a_wrong_setting_is_named_without_its_value() {
        for (name, value, setting) in [
            ("APP_CLICKHOUSE_URLS", "hunter2", "clickhouse.urls"),
            (
                "APP_CLICKHOUSE_URLS",
                "http://me:hunter2@ch",
                "clickhouse.urls",
            ),
            (
                "APP_CLICKHOUSE_QUERY_TIMEOUT_SECS",
                "0",
                "clickhouse.query_timeout_secs",
            ),
        ] {
            let error = load(&[(name, value)]).unwrap_err().to_string();
            assert!(error.contains(setting) || error.contains(name), "{error}");
            assert!(!error.contains("hunter2"), "{error}");
        }
    }
}

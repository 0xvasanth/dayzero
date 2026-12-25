//! The `server` section.

use std::collections::BTreeMap;
use std::time::Duration;

use http::{HeaderName, HeaderValue};
use serde::Deserialize;
use serde::de::{Deserializer, Error as _, Unexpected};

use crate::config::checks::{LONGEST_SECS, at_least_one, name_or_empty};

/// Settings of the web server, and of what runs around every route.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    /// Address to bind.
    pub host: String,
    /// Port to bind.
    pub port: u16,
    /// Seconds that a connection may take to send the headers of its next request, which
    /// includes the time between two requests. After that it is closed. At least 1. Behind a
    /// load balancer, keep it above the time that one keeps idle connections open.
    #[serde(deserialize_with = "at_least_one")]
    pub header_timeout_secs: u64,
    /// The most bytes that an argument such as `Json` reads from a body, and the most of each file
    /// in an `Upload`. More is a 413. At least 1. `body_limit` changes it for a group of routes.
    #[serde(deserialize_with = "at_least_one")]
    pub body_limit_bytes: usize,
    /// Seconds until an answer has to begin. After that it is a 504, and the handler is
    /// dropped. 0 means no limit. `time_limit` changes it for a group of routes, for example
    /// for one that takes large uploads.
    pub time_limit_secs: u64,
    /// How many of your own proxies and load balancers a request passes before it gets here.
    /// With 0, the client is whoever connected, and `X-Forwarded-For` is ignored. Too high a
    /// number lets clients make up their address.
    pub trusted_proxies: usize,
    /// Whether to send `Strict-Transport-Security`, which tells browsers to use only HTTPS for
    /// this host and its subdomains for a year. Turn on when all of them are served over HTTPS.
    pub hsts: bool,
    /// Headers for every answer that does not have them already. One with the name of a
    /// built-in security header replaces it, and an empty value leaves it out. `_` in a name
    /// counts as `-`, so that environment variables work.
    #[serde(deserialize_with = "headers")]
    pub headers: BTreeMap<String, String>,
    /// Whether the request log shows query strings. Leave it off if one can hold a secret, such
    /// as the code of a sign-in or a signed link.
    pub log_query: bool,
    /// Starts every key that the rate limits and the repeated requests keep in Redis, so that
    /// apps can share one. Letters, digits, `-` and `_`. Empty means the name of the app.
    #[serde(deserialize_with = "name_or_empty")]
    pub key_prefix: String,
    /// Seconds to go on taking requests after the app was told to stop, while `/health/ready`
    /// already says that it is not ready. The load balancer needs them to notice, so have it ask
    /// that address: `/health` does not change. Empty means 5, and none in `development` and
    /// `test`.
    pub drain_secs: Option<u64>,
    /// Seconds that open requests and running jobs then get to finish.
    pub grace_secs: u64,
    /// Seconds for what is left to do at the end, such as `App::on_stop`.
    pub cleanup_secs: u64,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            host: "0.0.0.0".into(),
            port: 8080,
            header_timeout_secs: 75,
            body_limit_bytes: 2 * 1024 * 1024,
            time_limit_secs: 30,
            trusted_proxies: 0,
            hsts: false,
            headers: BTreeMap::new(),
            log_query: false,
            key_prefix: String::new(),
            drain_secs: None,
            grace_secs: 30,
            cleanup_secs: 5,
        }
    }
}

impl ServerConfig {
    /// The `host:port` to bind.
    pub fn addr(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }

    pub(crate) fn header_timeout(&self) -> Duration {
        Duration::from_secs(self.header_timeout_secs.min(LONGEST_SECS))
    }
}

fn headers<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, String>, D::Error> {
    let headers = BTreeMap::<String, String>::deserialize(deserializer)?;
    let is_valid = |(name, value): (&String, &String)| {
        HeaderName::from_bytes(name.as_bytes()).is_ok() && HeaderValue::from_str(value).is_ok()
    };
    if !headers.iter().all(is_valid) {
        return Err(D::Error::invalid_value(
            Unexpected::Other("other text"),
            &"names and values that are allowed in a header",
        ));
    }
    Ok(headers)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(json: &str) -> Result<ServerConfig, serde_json::Error> {
        serde_json::from_str(json)
    }

    #[test]
    fn limits_can_be_turned_off_only_where_that_makes_sense() {
        assert_eq!(read("{}").unwrap(), ServerConfig::default());
        assert_eq!(
            read(r#"{"time_limit_secs": 0}"#).unwrap().time_limit_secs,
            0
        );
        assert!(read(r#"{"body_limit_bytes": 0}"#).is_err());
        assert!(read(r#"{"trusted_proxies": -1}"#).is_err());
    }

    #[test]
    fn a_header_that_could_not_be_sent_stops_the_start() {
        let good = r#"{"headers": {"x-frame-options": "SAMEORIGIN", "x-extra": ""}}"#;
        assert_eq!(read(good).unwrap().headers.len(), 2);
        for bad in [
            r#"{"x y": "1"}"#,
            r#"{"": "1"}"#,
            r#"{"x-a": "1\r\nx-b: hunter2"}"#,
        ] {
            let error = read(&format!(r#"{{"headers": {bad}}}"#)).unwrap_err();
            assert!(!error.to_string().contains("hunter2"), "{error}");
        }
    }

    #[test]
    fn a_key_prefix_holds_nothing_that_separates_keys() {
        assert_eq!(
            read(r#"{"key_prefix": "my-app_2"}"#).unwrap().key_prefix,
            "my-app_2"
        );
        assert!(read(r#"{"key_prefix": "a:b"}"#).is_err());
    }

    #[test]
    fn every_setting_can_come_from_the_environment() {
        #[derive(Deserialize)]
        struct App {
            server: ServerConfig,
        }
        let vars = [
            ("APP_SERVER_BODY_LIMIT_BYTES", "1000"),
            ("APP_SERVER_HEADERS_X_FRAME_OPTIONS", "SAMEORIGIN"),
            ("APP_SERVER_KEY_PREFIX", "shop"),
            ("APP_SERVER_LOG_QUERY", "true"),
            ("APP_SERVER_TIME_LIMIT_SECS", "0"),
            ("APP_SERVER_TRUSTED_PROXIES", "2"),
        ];
        let app: App = crate::config::Loader::new("APP").vars(vars).load().unwrap();
        let expected = ServerConfig {
            body_limit_bytes: 1000,
            headers: [("x_frame_options".to_owned(), "SAMEORIGIN".to_owned())].into(),
            key_prefix: "shop".into(),
            log_query: true,
            time_limit_secs: 0,
            trusted_proxies: 2,
            ..Default::default()
        };
        assert_eq!(app.server, expected);
    }
}

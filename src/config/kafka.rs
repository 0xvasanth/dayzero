//! The `kafka` section.

use std::{collections::BTreeMap, fmt};

use serde::Deserialize;
use serde::de::{Deserializer, Error as _, Unexpected};

use crate::config::checks::at_least_one;
use crate::config::redact::{is_secret_name, redact_secret};

/// How to talk to the brokers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KafkaSecurity {
    /// No encryption and no login.
    #[default]
    Plaintext,
    /// Encrypted. The client may log in with a certificate.
    #[serde(alias = "ssl")]
    Tls,
    /// A login without encryption. With `PLAIN`, the password itself crosses the network.
    SaslPlaintext,
    /// Encrypted, with a login.
    #[serde(alias = "sasl_ssl")]
    SaslTls,
}

/// How a login proves the password.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum KafkaSaslMechanism {
    /// Sends the password as it is.
    #[serde(rename = "PLAIN", alias = "plain")]
    Plain,
    /// SCRAM-SHA-256.
    #[serde(rename = "SCRAM-SHA-256", alias = "scram-sha-256")]
    ScramSha256,
    /// SCRAM-SHA-512.
    #[serde(rename = "SCRAM-SHA-512", alias = "scram-sha-512")]
    ScramSha512,
}

/// Where a consumer group starts on a partition it has no committed offset for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KafkaStart {
    /// The oldest message.
    #[default]
    Earliest,
    /// Only messages that arrive from now on.
    Latest,
}

/// Settings for Kafka producers and consumers.
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct KafkaConfig {
    /// Whether the app refuses to start when no broker answers. Otherwise it starts with a
    /// warning in the log, and its producers and consumers connect once a broker is there.
    pub required: bool,
    /// Brokers to contact first, as `host:port`. At least one.
    #[serde(deserialize_with = "addresses")]
    pub brokers: Vec<String>,
    /// `plaintext`, `tls`, `sasl_plaintext` or `sasl_tls`.
    pub security: KafkaSecurity,
    /// `PLAIN`, `SCRAM-SHA-256` or `SCRAM-SHA-512`. Required with a `sasl_` security.
    pub sasl_mechanism: Option<KafkaSaslMechanism>,
    /// Login name. Required with a `sasl_` security.
    pub username: String,
    /// Login password. Required with a `sasl_` security.
    pub password: String,
    /// PEM file of the CA that signed the brokers' certificates. Empty means the
    /// system's CAs.
    pub ca_file: String,
    /// PEM file of the client's certificate, for brokers that ask for one.
    pub cert_file: String,
    /// PEM file of the client certificate's private key.
    pub key_file: String,
    /// Password of `key_file`, if it has one.
    pub key_password: String,
    /// Seconds `connect` may take. At least 1.
    #[serde(deserialize_with = "at_least_one")]
    pub connect_timeout_secs: u64,
    /// Seconds to wait for a broker to answer. At least 1.
    #[serde(deserialize_with = "at_least_one")]
    pub request_timeout_secs: u64,
    /// Seconds to keep trying to deliver a sent message. At least 1.
    #[serde(deserialize_with = "at_least_one")]
    pub send_timeout_secs: u64,
    /// Consumer group. Required for consumers.
    pub group_id: String,
    /// `earliest` or `latest`: where a new consumer group starts.
    pub start_from: KafkaStart,
    /// Messages handled at the same time, each from a different partition. At least 1.
    #[serde(deserialize_with = "at_least_one")]
    pub concurrency: usize,
    /// How often a message is tried before it is dead-lettered. At least 1.
    #[serde(deserialize_with = "at_least_one")]
    pub tries: u32,
    /// Milliseconds to wait before the second try. Every further pause is twice as long.
    pub first_pause_ms: u64,
    /// The longest pause between two tries, in milliseconds, the first one included. 0 means no
    /// pause. A dead letter that a broker refuses still waits for 100 milliseconds.
    pub longest_pause_ms: u64,
    /// Topic for dead letters. Empty means the message's own topic followed by `.dlq`.
    pub dead_letter_topic: String,
    /// Further [librdkafka settings], such as `compression.type`. Underscores in names
    /// count as dots, so that environment variables work. Names that have a setting of
    /// their own here, or that could weaken security, are refused.
    ///
    /// [librdkafka settings]: https://github.com/confluentinc/librdkafka/blob/master/CONFIGURATION.md
    pub options: BTreeMap<String, String>,
}

impl Default for KafkaConfig {
    fn default() -> Self {
        Self {
            required: false,
            brokers: vec!["localhost:9092".into()],
            security: KafkaSecurity::default(),
            sasl_mechanism: None,
            username: String::new(),
            password: String::new(),
            ca_file: String::new(),
            cert_file: String::new(),
            key_file: String::new(),
            key_password: String::new(),
            connect_timeout_secs: 10,
            request_timeout_secs: 10,
            send_timeout_secs: 30,
            group_id: String::new(),
            start_from: KafkaStart::default(),
            concurrency: 10,
            tries: 5,
            first_pause_ms: 500,
            longest_pause_ms: 30_000,
            dead_letter_topic: String::new(),
            options: BTreeMap::new(),
        }
    }
}

impl fmt::Debug for KafkaConfig {
    /// Hides passwords, and the value of every option whose name hints at a secret.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            required,
            brokers,
            security,
            sasl_mechanism,
            username,
            password,
            ca_file,
            cert_file,
            key_file,
            key_password,
            connect_timeout_secs,
            request_timeout_secs,
            send_timeout_secs,
            group_id,
            start_from,
            concurrency,
            tries,
            first_pause_ms,
            longest_pause_ms,
            dead_letter_topic,
            options,
        } = self;
        let options: BTreeMap<_, _> = options
            .iter()
            .map(|(name, value)| (name, if is_secret(name) { "***" } else { value }))
            .collect();
        f.debug_struct("KafkaConfig")
            .field("required", required)
            .field("brokers", brokers)
            .field("security", security)
            .field("sasl_mechanism", sasl_mechanism)
            .field("username", username)
            .field("password", &redact_secret(password))
            .field("ca_file", ca_file)
            .field("cert_file", cert_file)
            .field("key_file", key_file)
            .field("key_password", &redact_secret(key_password))
            .field("connect_timeout_secs", connect_timeout_secs)
            .field("request_timeout_secs", request_timeout_secs)
            .field("send_timeout_secs", send_timeout_secs)
            .field("group_id", group_id)
            .field("start_from", start_from)
            .field("concurrency", concurrency)
            .field("tries", tries)
            .field("first_pause_ms", first_pause_ms)
            .field("longest_pause_ms", longest_pause_ms)
            .field("dead_letter_topic", dead_letter_topic)
            .field("options", &options)
            .finish()
    }
}

/// Whether an option may hold a secret, going by its name.
pub(crate) fn is_secret(option: &str) -> bool {
    let option = option.to_ascii_lowercase();
    is_secret_name(&option) || option.contains("sasl") || option.contains("pem")
}

fn addresses<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<String>, D::Error> {
    let addresses = Vec::<String>::deserialize(deserializer)?;
    if addresses.is_empty() || addresses.iter().any(|address| address.trim().is_empty()) {
        return Err(D::Error::invalid_value(
            Unexpected::Other("no address, or a blank one"),
            &"at least one address, such as localhost:9092, and no blank ones",
        ));
    }
    Ok(addresses)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_hides_passwords_everywhere() {
        let options = [
            ("ssl.keystore.password", "hunter3"),
            ("ssl_key_pem", "hunter4"),
            ("sasl.oauthbearer.config", "hunter5"),
            ("client.id", "visible"),
        ];
        let config = KafkaConfig {
            password: "hunter2".into(),
            key_password: "hunter6".into(),
            options: options
                .map(|(name, value)| (name.into(), value.into()))
                .into(),
            ..Default::default()
        };
        let text = format!("{config:?}");
        assert!(!text.contains("hunter"), "{text}");
        assert!(text.contains("visible"), "{text}");
    }

    #[test]
    fn values_that_cannot_work_are_refused_while_reading() {
        for (setting, value) in [
            ("brokers", "[]"),
            ("brokers", r#"["a:9092", " "]"#),
            ("connect_timeout_secs", "0"),
            ("request_timeout_secs", "0"),
            ("send_timeout_secs", "0"),
            ("concurrency", "0"),
            ("tries", "0"),
        ] {
            let text = format!(r#"{{"{setting}": {value}}}"#);
            let error = serde_json::from_str::<KafkaConfig>(&text).unwrap_err();
            assert!(error.to_string().contains("at least"), "{setting}: {error}");
        }
    }
}

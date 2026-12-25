//! From the `kafka` section to the library's own settings.

use std::{collections::BTreeMap, time::Duration};

use rdkafka::ClientConfig;

use super::{KafkaError, security};
use crate::config::{KafkaConfig, KafkaStart};

/// Options that belong to a setting of the section, with that setting. An empty one means
/// that dayzero depends on the value.
const TAKEN: &[(&str, &str)] = &[
    ("bootstrap.servers", "brokers"),
    ("metadata.broker.list", "brokers"),
    ("group.id", "group_id"),
    ("auto.offset.reset", "start_from"),
    ("socket.timeout.ms", "request_timeout_secs"),
    ("socket.connection.setup.timeout.ms", "connect_timeout_secs"),
    ("message.timeout.ms", "send_timeout_secs"),
    ("delivery.timeout.ms", "send_timeout_secs"),
    ("enable.auto.commit", ""),
    ("auto.commit.enable", ""),
    ("enable.auto.offset.store", ""),
];

/// The settings of a producer.
pub(super) fn producer(config: &KafkaConfig) -> Result<ClientConfig, KafkaError> {
    let options = options(config)?;
    let mut client = connection(config, &options)?;
    client
        .set("enable.idempotence", "true")
        .set("acks", "all")
        .set("message.timeout.ms", millis(config.send_timeout_secs));
    client.extend(options);
    Ok(client)
}

/// The settings of a consumer.
pub(super) fn consumer(config: &KafkaConfig) -> Result<ClientConfig, KafkaError> {
    if config.group_id.trim().is_empty() {
        return Err(KafkaError::invalid("group_id is required for a consumer"));
    }
    let options = options(config)?;
    let mut client = connection(config, &options)?;
    let start = match config.start_from {
        KafkaStart::Earliest => "earliest",
        KafkaStart::Latest => "latest",
    };
    client
        .set("group.id", &config.group_id)
        .set("auto.offset.reset", start)
        .set("enable.auto.commit", "false")
        .set("enable.auto.offset.store", "false")
        // These limits hold for each partition. The library's own would allow 64 MB.
        .set("queued.min.messages", "10000")
        .set("queued.max.messages.kbytes", "16384");
    client.extend(options);
    Ok(client)
}

/// The same section, for messages that were received and have to be sent on whatever their size.
pub(super) fn for_dead_letters(config: &KafkaConfig) -> KafkaConfig {
    const COMPRESSION: [&str; 2] = ["compression.type", "compression.codec"];
    let mut config = config.clone();
    for (name, value) in [
        // The limit is left to the broker.
        ("message.max.bytes", "1000000000"),
        // Or several messages together could be too large, although each of them is not.
        ("batch.num.messages", "1"),
    ] {
        config
            .options
            .retain(|given, _| library_name(given) != name);
        config.options.insert(name.into(), value.into());
    }
    let mut names = config.options.keys().map(|name| library_name(name));
    if !names.any(|name| COMPRESSION.contains(&name.as_str())) {
        // The broker counts compressed bytes, and the message may have arrived compressed.
        config.options.insert(COMPRESSION[0].into(), "zstd".into());
    }
    config
}

/// How long the library lets a consumer go without polling, or a group wait for one of its
/// members to give up partitions.
pub(super) fn max_poll_interval(config: &KafkaConfig) -> Duration {
    let mut options = config.options.iter();
    let millis = options
        .find(|(name, _)| library_name(name) == "max.poll.interval.ms")
        .and_then(|(_, value)| value.trim().parse().ok());
    Duration::from_millis(millis.unwrap_or(300_000))
}

/// What producers and consumers share. The checks repeat those made while the section is
/// read, for an app that fills it in itself.
fn connection(
    config: &KafkaConfig,
    options: &BTreeMap<String, String>,
) -> Result<ClientConfig, KafkaError> {
    if config.brokers.is_empty()
        || config
            .brokers
            .iter()
            .any(|address| address.trim().is_empty())
    {
        return Err(KafkaError::invalid(
            "brokers needs at least one address and no blank ones",
        ));
    }
    for (setting, is_zero) in [
        ("connect_timeout_secs", config.connect_timeout_secs == 0),
        ("request_timeout_secs", config.request_timeout_secs == 0),
        ("send_timeout_secs", config.send_timeout_secs == 0),
        ("concurrency", config.concurrency == 0),
        ("tries", config.tries == 0),
    ] {
        if is_zero {
            return Err(KafkaError::invalid(format!("{setting} must be at least 1")));
        }
    }
    let mut client = ClientConfig::new();
    client
        .set("bootstrap.servers", config.brokers.join(","))
        .set("socket.timeout.ms", millis(config.request_timeout_secs))
        .set(
            "socket.connection.setup.timeout.ms",
            millis(config.connect_timeout_secs),
        );
    security::apply(config, options, &mut client)?;
    Ok(client)
}

/// The app's further options, under the library's names.
fn options(config: &KafkaConfig) -> Result<BTreeMap<String, String>, KafkaError> {
    let mut options = BTreeMap::new();
    for (given, value) in &config.options {
        let name = library_name(given);
        let refused = match TAKEN.iter().find(|(taken, _)| *taken == name) {
            Some((_, "")) => {
                Some("cannot be changed, offsets are committed after processing".into())
            }
            Some((_, setting)) => Some(format!("must be set with {setting}")),
            None => security::refuse(config, &name),
        };
        if let Some(why) = refused {
            return Err(KafkaError::invalid(format!("options: {given} {why}")));
        }
        if options.insert(name, value.clone()).is_some() {
            return Err(KafkaError::invalid(format!(
                "options: {given} is set twice"
            )));
        }
    }
    Ok(options)
}

/// The library's spelling of an option's name.
fn library_name(name: &str) -> String {
    name.trim().to_ascii_lowercase().replace('_', ".")
}

fn millis(secs: u64) -> String {
    secs.saturating_mul(1000).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_options(options: &[(&str, &str)]) -> KafkaConfig {
        KafkaConfig {
            group_id: "g".into(),
            options: options
                .iter()
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .collect(),
            ..Default::default()
        }
    }

    fn rejected(config: &KafkaConfig) -> String {
        let error = consumer(config).expect_err("should be refused");
        let KafkaError::InvalidConfig(message) = error else {
            panic!("wrong error: {error}")
        };
        message
    }

    #[test]
    fn defaults_are_safe() {
        let producer = producer(&with_options(&[])).unwrap();
        assert_eq!(producer.get("enable.idempotence"), Some("true"));
        assert_eq!(producer.get("acks"), Some("all"));
        let consumer = consumer(&with_options(&[])).unwrap();
        assert_eq!(consumer.get("enable.auto.commit"), Some("false"));
        assert_eq!(consumer.get("auto.offset.reset"), Some("earliest"));
    }

    #[test]
    fn options_cannot_weaken_security_or_replace_settings() {
        for name in [
            "security.protocol",
            "enable.ssl.certificate.verification",
            "ENABLE_SSL_CERTIFICATE_VERIFICATION",
            " enable.ssl.certificate.verification",
            "ssl.endpoint.identification.algorithm",
            "ssl.cipher.suites",
            "ssl.ca.location",
            "sasl.mechanisms",
            "sasl.password",
            "enable.sasl.oauthbearer.unsecure.jwt",
            "plugin.library.paths",
            "bootstrap.servers",
            "metadata.broker.list",
            "enable.auto.commit",
            "auto_commit_enable",
        ] {
            let message = rejected(&with_options(&[(name, "secret-value")]));
            assert!(message.contains(name), "{message}");
            assert!(!message.contains("secret-value"), "{message}");
        }
    }

    #[test]
    fn other_options_are_passed_on() {
        let config = with_options(&[("client_id", "svc"), ("session.timeout.ms", "6000")]);
        let client = consumer(&config).unwrap();
        assert_eq!(client.get("client.id"), Some("svc"));
        assert_eq!(client.get("session.timeout.ms"), Some("6000"));
        let twice = with_options(&[("client_id", "a"), ("client.id", "b")]);
        assert!(rejected(&twice).contains("set twice"));
    }

    #[test]
    fn dead_letters_are_compressed_unless_the_app_says_how() {
        for (given, expected) in [
            (("client.id", "svc"), ("compression.type", "zstd")),
            (("compression_type", "none"), ("compression.type", "none")),
            (("compression.codec", "lz4"), ("compression.codec", "lz4")),
            (
                ("message.max.bytes", "5"),
                ("message.max.bytes", "1000000000"),
            ),
            (("BATCH_NUM_MESSAGES", "9"), ("batch.num.messages", "1")),
        ] {
            let client = producer(&for_dead_letters(&with_options(&[given]))).unwrap();
            assert_eq!(client.get(expected.0), Some(expected.1), "{given:?}");
            // Both names mean the same option, so the one of the app must stand alone.
            let names = ["compression.type", "compression.codec"];
            let set = names.iter().filter(|name| client.get(name).is_some());
            assert_eq!(set.count(), 1, "{given:?}");
        }
    }

    #[test]
    fn a_section_filled_in_by_the_app_is_checked_too() {
        for (setting, set) in [
            (
                "connect_timeout_secs",
                (|c| c.connect_timeout_secs = 0) as fn(&mut KafkaConfig),
            ),
            ("request_timeout_secs", |c| c.request_timeout_secs = 0),
            ("send_timeout_secs", |c| c.send_timeout_secs = 0),
            ("concurrency", |c| c.concurrency = 0),
            ("tries", |c| c.tries = 0),
            ("group_id", |c| c.group_id = " ".into()),
            ("brokers", |c| c.brokers.clear()),
            ("brokers", |c| c.brokers.push(String::new())),
        ] {
            let mut config = with_options(&[]);
            set(&mut config);
            let message = rejected(&config);
            assert!(message.starts_with(setting), "{message}");
        }
    }

    #[test]
    fn the_time_between_polls_is_found_under_any_spelling() {
        assert_eq!(
            max_poll_interval(&with_options(&[])),
            Duration::from_secs(300)
        );
        for name in ["max.poll.interval.ms", "MAX_POLL_INTERVAL_MS"] {
            let config = with_options(&[(name, "6000")]);
            assert_eq!(max_poll_interval(&config), Duration::from_secs(6));
        }
    }
}

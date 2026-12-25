//! How a client logs in and encrypts, and what an app may set for that itself.

use std::{collections::BTreeMap, fs::File};

use rdkafka::ClientConfig;

use super::KafkaError;
use crate::config::{KafkaConfig, KafkaSaslMechanism, KafkaSecurity};

/// Options that take part in security. All are refused except those in `IDENTITY`.
const SECURITY: &[&str] = &[
    "security.",
    "ssl.",
    "sasl.",
    "https.",
    "enable.ssl.",
    "enable.sasl.",
    "oauthbearer",
    // Loads native code into the process.
    "plugin.",
];

/// Security options that only say who the client is or whom it trusts, or add a check, with
/// the setting they replace. They need TLS.
const IDENTITY: &[(&str, &str)] = &[
    ("ssl.ca.pem", "ca_file"),
    ("ssl.certificate.pem", "cert_file"),
    ("ssl.key.pem", "key_file"),
    ("ssl.keystore.location", "cert_file"),
    ("ssl.keystore.password", ""),
    ("ssl.crl.location", ""),
];

/// Set the login and the encryption. `options` are the app's further ones.
pub(super) fn apply(
    config: &KafkaConfig,
    options: &BTreeMap<String, String>,
    client: &mut ClientConfig,
) -> Result<(), KafkaError> {
    let protocol = match config.security {
        KafkaSecurity::Plaintext => "plaintext",
        KafkaSecurity::Tls => "ssl",
        KafkaSecurity::SaslPlaintext => "sasl_plaintext",
        KafkaSecurity::SaslTls => "sasl_ssl",
    };
    client.set("security.protocol", protocol);
    login(config, client)?;
    encryption(config, options, client)
}

/// Why an app may not set this option itself, if so.
pub(super) fn refuse(config: &KafkaConfig, option: &str) -> Option<String> {
    let Some((_, setting)) = IDENTITY.iter().find(|(allowed, _)| *allowed == option) else {
        let mut prefixes = SECURITY.iter();
        return prefixes
            .any(|prefix| option.starts_with(prefix))
            .then(|| "is a security setting and cannot be set here".into());
    };
    if !uses_tls(config) {
        return Some("is set, but security is not tls or sasl_tls".into());
    }
    let replaced = match *setting {
        "ca_file" => &config.ca_file,
        "cert_file" => &config.cert_file,
        "key_file" => &config.key_file,
        _ => "",
    };
    (!replaced.is_empty()).then(|| format!("and {setting} cannot both be set"))
}

fn login(config: &KafkaConfig, client: &mut ClientConfig) -> Result<(), KafkaError> {
    let is_used = matches!(
        config.security,
        KafkaSecurity::SaslPlaintext | KafkaSecurity::SaslTls
    );
    for (setting, is_set) in [
        ("sasl_mechanism", config.sasl_mechanism.is_some()),
        ("username", !config.username.is_empty()),
        ("password", !config.password.is_empty()),
    ] {
        let problem = match (is_set, is_used) {
            // It would look as if it protected something.
            (true, false) => "is set, but security is not sasl_plaintext or sasl_tls",
            (false, true) => "is required when security is sasl_plaintext or sasl_tls",
            (true, true) | (false, false) => continue,
        };
        return Err(KafkaError::invalid(format!("{setting} {problem}")));
    }
    let mechanism = match config.sasl_mechanism {
        None => return Ok(()),
        Some(KafkaSaslMechanism::Plain) => "PLAIN",
        Some(KafkaSaslMechanism::ScramSha256) => "SCRAM-SHA-256",
        Some(KafkaSaslMechanism::ScramSha512) => "SCRAM-SHA-512",
    };
    if mechanism != "PLAIN" {
        require_tls_feature("sasl_mechanism", mechanism)?;
    } else if !uses_tls(config) {
        tracing::warn!("kafka password is sent without encryption");
    }
    client
        .set("sasl.mechanism", mechanism)
        .set("sasl.username", &config.username)
        .set("sasl.password", &config.password);
    Ok(())
}

fn encryption(
    config: &KafkaConfig,
    options: &BTreeMap<String, String>,
    client: &mut ClientConfig,
) -> Result<(), KafkaError> {
    let files = [
        ("ca_file", &config.ca_file, "ssl.ca.location"),
        ("cert_file", &config.cert_file, "ssl.certificate.location"),
        ("key_file", &config.key_file, "ssl.key.location"),
    ];
    if !uses_tls(config) {
        let password = ("key_password", &config.key_password, "");
        let mut settings = files.iter().chain([&password]);
        return match settings.find(|(_, value, _)| !value.is_empty()) {
            Some((setting, ..)) => Err(KafkaError::invalid(format!(
                "{setting} is set, but security is not tls or sasl_tls"
            ))),
            None => Ok(()),
        };
    }
    require_tls_feature("security", "TLS")?;
    client
        .set("enable.ssl.certificate.verification", "true")
        .set("ssl.endpoint.identification.algorithm", "https");
    for (setting, path, option) in files {
        if !path.is_empty() {
            File::open(path).map_err(|error| {
                KafkaError::invalid(format!("{setting}: cannot read {path}: {error}"))
            })?;
            client.set(option, path);
        }
    }
    let has_cert = !config.cert_file.is_empty() || options.contains_key("ssl.certificate.pem");
    let has_key = !config.key_file.is_empty() || options.contains_key("ssl.key.pem");
    if has_cert != has_key {
        return Err(KafkaError::invalid(
            "cert_file and key_file must be set together",
        ));
    }
    if !config.key_password.is_empty() {
        if !has_key {
            return Err(KafkaError::invalid("key_password is set without key_file"));
        }
        client.set("ssl.key.password", &config.key_password);
    }
    if config.ca_file.is_empty() && !options.contains_key("ssl.ca.pem") {
        // Look in the usual places. An OpenSSL built into the program has no default.
        client.set("ssl.ca.location", "probe");
    }
    Ok(())
}

fn uses_tls(config: &KafkaConfig) -> bool {
    matches!(config.security, KafkaSecurity::Tls | KafkaSecurity::SaslTls)
}

fn require_tls_feature(setting: &str, value: &str) -> Result<(), KafkaError> {
    if cfg!(feature = "kafka-tls") {
        return Ok(());
    }
    Err(KafkaError::invalid(format!(
        "{setting}: {value} needs dayzero's `kafka-tls` feature"
    )))
}

#[cfg(test)]
mod tests {
    use super::super::settings::consumer;
    use super::*;

    fn with_login(security: KafkaSecurity, mechanism: KafkaSaslMechanism) -> KafkaConfig {
        KafkaConfig {
            security,
            sasl_mechanism: Some(mechanism),
            username: "svc".into(),
            password: "hunter2".into(),
            group_id: "g".into(),
            ..Default::default()
        }
    }

    fn without_login() -> KafkaConfig {
        KafkaConfig {
            group_id: "g".into(),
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
    fn a_login_must_be_complete_and_used() {
        use {KafkaSaslMechanism::Plain, KafkaSecurity as S};
        let good = with_login(S::SaslPlaintext, Plain);
        let client = consumer(&good).unwrap();
        assert_eq!(client.get("sasl.password"), Some("hunter2"));
        for (setting, forget) in [
            (
                "sasl_mechanism",
                (|c| c.sasl_mechanism = None) as fn(&mut KafkaConfig),
            ),
            ("username", |c| c.username.clear()),
            ("password", |c| c.password.clear()),
        ] {
            let mut config = good.clone();
            forget(&mut config);
            let message = rejected(&config);
            assert!(
                message.starts_with(&format!("{setting} is required")),
                "{message}"
            );
        }
        let unused = rejected(&with_login(S::Plaintext, Plain));
        assert!(unused.contains("sasl_mechanism is set, but"), "{unused}");
    }

    #[test]
    fn tls_settings_without_tls_are_refused() {
        for set in [
            |c: &mut KafkaConfig| c.ca_file = "/x".into(),
            |c: &mut KafkaConfig| c.cert_file = "/x".into(),
            |c: &mut KafkaConfig| c.key_file = "/x".into(),
            |c: &mut KafkaConfig| c.key_password = "x".into(),
            |c: &mut KafkaConfig| drop(c.options.insert("ssl.ca.pem".into(), "x".into())),
        ] {
            let mut config = without_login();
            set(&mut config);
            let message = rejected(&config);
            assert!(message.contains("security is not tls"), "{message}");
        }
    }

    #[cfg(not(feature = "kafka-tls"))]
    #[test]
    fn tls_and_scram_name_the_missing_feature() {
        let scram = with_login(
            KafkaSecurity::SaslPlaintext,
            KafkaSaslMechanism::ScramSha256,
        );
        assert!(rejected(&scram).contains("kafka-tls"));
        let mut tls = without_login();
        tls.security = KafkaSecurity::Tls;
        assert!(rejected(&tls).contains("kafka-tls"));
    }

    #[cfg(feature = "kafka-tls")]
    #[test]
    fn tls_always_verifies_the_broker() {
        let config = with_login(KafkaSecurity::SaslTls, KafkaSaslMechanism::ScramSha512);
        let client = consumer(&config).unwrap();
        for (name, value) in [
            ("security.protocol", "sasl_ssl"),
            ("sasl.mechanism", "SCRAM-SHA-512"),
            ("enable.ssl.certificate.verification", "true"),
            ("ssl.endpoint.identification.algorithm", "https"),
        ] {
            assert_eq!(client.get(name), Some(value));
        }
    }

    #[cfg(feature = "kafka-tls")]
    #[test]
    fn certificates_are_checked() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let path = file.path().to_str().unwrap().to_string();
        let mut config = without_login();
        config.security = KafkaSecurity::Tls;

        config.ca_file = "/does/not/exist.pem".into();
        assert!(rejected(&config).starts_with("ca_file: cannot read"));
        config.ca_file = path.clone();
        assert!(consumer(&config).is_ok());

        config.key_password = "x".into();
        assert!(rejected(&config).contains("without key_file"));
        config.cert_file = path.clone();
        assert!(rejected(&config).contains("together"));
        config.key_file = path;
        assert!(consumer(&config).is_ok());

        config.options.insert("ssl.ca.pem".into(), "x".into());
        assert!(rejected(&config).contains("cannot both be set"));
    }
}

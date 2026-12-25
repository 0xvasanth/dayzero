//! The sections of email, encryption, content delivery and their providers, as an app
//! writes them.

#[path = "support/config/mod.rs"]
mod common;

use common::{env, files};
use dayzero::config::{CdnKind, Config, EmailKind, EncryptionKind, Loader};

#[test]
fn a_file_and_variables_fill_the_sections_and_their_overrides() {
    let yaml = "
aws:
  region: eu-central-1
  endpoint: http://127.0.0.1:5000
gcp:
  project: notes
email:
  provider: ses
  from: Acme <hello@acme.example>
  aws:
    region: eu-west-1
encryption:
  provider: gcp-kms
  key_name: projects/p/locations/l/keyRings/r/cryptoKeys/k
cdn:
  provider: cloudfront
  distribution: E123
  required: true
";
    let dir = files([("base.yaml", yaml)]);
    let config: Config = Loader::new("MYAPP")
        .config_dir(dir.path())
        .vars([
            ("MYAPP_EMAIL_AWS_ACCESS_KEY", "0123"),
            ("MYAPP_EMAIL_AWS_SECRET_KEY", "hunter2"),
            ("MYAPP_GCP_CREDENTIALS_JSON", "{\"private_key\":\"s3cret\"}"),
            ("MYAPP_GCP_HTTP_TIMEOUT_SECS", "7"),
        ])
        .load()
        .unwrap();
    let shown = format!("{config:?}");
    for secret in ["0123", "hunter2", "s3cret"] {
        assert!(!shown.contains(secret), "{shown}");
    }

    let email = config.email.unwrap();
    assert_eq!(email.provider, EmailKind::Ses);
    assert!(!email.required);
    let aws = config.aws.with(&email.aws);
    assert_eq!(aws.region, "eu-west-1");
    assert_eq!(aws.endpoint, "http://127.0.0.1:5000");
    // Digits only, which must stay text.
    assert_eq!(aws.access_key, "0123");
    assert_eq!(config.encryption.unwrap().provider, EncryptionKind::GcpKms);
    let cdn = config.cdn.unwrap();
    assert_eq!(
        (cdn.provider, &*cdn.distribution),
        (CdnKind::CloudFront, "E123")
    );
    assert!(cdn.required);
    assert_eq!(
        (&*config.gcp.project, config.gcp.http.timeout_secs),
        ("notes", 7)
    );
}

#[test]
fn unusable_values_are_refused_while_they_are_read() {
    for (vars, expected) in [
        ([("MYAPP_CDN_PROVIDER", "cloud-front"); 2], "gcp-cdn"),
        (
            [
                ("MYAPP_ENCRYPTION_PROVIDER", "aws-kms"),
                ("MYAPP_ENCRYPTION_KEY_NAME", " "),
            ],
            "encryption.key_name",
        ),
        ([("MYAPP_GCP_KMS_URL", "kms.example"); 2], "http"),
    ] {
        let error = env(vars).load::<Config>().unwrap_err();
        let text = format!("{error} {error:?}");
        assert!(text.contains(expected), "{text}");
    }
}

/// Only builds without the features of these providers run it.
#[cfg(not(any(feature = "ses", feature = "aws-kms", feature = "gcp-cdn")))]
#[tokio::test]
async fn a_provider_that_was_not_built_in_is_named() {
    use dayzero::cdn::Cdn;
    use dayzero::config::{CdnConfig, EmailConfig, EncryptionConfig};
    use dayzero::email::Email;
    use dayzero::encryption::Encryption;

    let config = Config::default();
    let email = Email::connect(&EmailConfig::new(EmailKind::Ses), &config).await;
    let section = EncryptionConfig::new(EncryptionKind::AwsKms, "k");
    let encryption = Encryption::connect(&section, &config).await;
    let cdn = Cdn::connect(&CdnConfig::new(CdnKind::GcpCdn), &config).await;
    for (error, section, feature) in [
        (email.err().unwrap().to_string(), "email", "ses"),
        (
            encryption.err().unwrap().to_string(),
            "encryption",
            "aws-kms",
        ),
        (cdn.err().unwrap().to_string(), "cdn", "gcp-cdn"),
    ] {
        assert!(error.contains(&format!("`{section}`")), "{error}");
        assert!(error.contains(&format!("add `{feature}`")), "{error}");
    }
}

//! What every encryption provider has to do. A new one passes by joining this suite.
#![cfg(any(feature = "aws-kms", feature = "gcp-kms"))]

#[path = "support/clients/mod.rs"]
mod common;

use dayzero::config::{Config, EncryptionConfig};
use dayzero::encryption::{Encryption, EncryptionError};

/// The names of keys at a provider.
struct Keys<'a> {
    /// One that works, but not the one of the section.
    other: &'a str,
    disabled: &'a str,
    missing: &'a str,
}

/// `section` names a key that works.
async fn suite(section: &EncryptionConfig, config: &Config, keys: Keys<'_>) {
    let with_key = async |name: &str| {
        let section = EncryptionConfig {
            key_name: name.into(),
            ..section.clone()
        };
        Encryption::connect(&section, config).await.unwrap()
    };
    let encryption = Encryption::connect(section, config).await.unwrap();
    only_the_same_context_opens(&encryption).await;
    only_the_same_key_opens(&encryption, &with_key(keys.other).await).await;
    the_limits_are_the_same(&encryption).await;
    a_changed_ciphertext_is_refused(&encryption).await;

    let (name, error) = common::run_check(encryption.health()).await;
    assert_eq!((name.as_str(), error), ("encryption", None));
    for (key, expected) in [(keys.disabled, "disabled"), (keys.missing, "not")] {
        let encryption = with_key(key).await;
        let error = common::run_check(encryption.health()).await.1.unwrap();
        assert!(error.to_lowercase().contains(expected), "{key}: {error}");
    }
}

async fn only_the_same_context_opens(encryption: &Encryption) {
    let plaintext = b"\x00binary\xff";
    let context = [("tenant", "42"), ("table", "users")];
    let sealed = encryption.encrypt(plaintext, &context).await.unwrap();
    assert!(!sealed.windows(6).any(|window| window == b"binary"));
    let reordered = [("table", "users"), ("tenant", "42")];
    let opened = encryption.decrypt(&sealed, &reordered).await.unwrap();
    assert_eq!(&*opened, plaintext);

    let others: [&[(&str, &str)]; 3] = [
        &[("tenant", "43"), ("table", "users")],
        &[("tenant", "42")],
        &[],
    ];
    for other in others {
        let error = encryption.decrypt(&sealed, other).await.unwrap_err();
        assert!(matches!(error, EncryptionError::Failed { .. }));
        assert!(!error.is_temporary(), "{error}");
    }

    let text = encryption.encrypt_base64(b"hi", &[]).await.unwrap();
    // Text read from a file often ends in a line break.
    let opened = encryption.decrypt_base64(&format!("{text}\n"), &[]).await;
    assert_eq!(&*opened.unwrap(), b"hi");
}

/// The credentials of the app may use both keys.
async fn only_the_same_key_opens(encryption: &Encryption, other: &Encryption) {
    let sealed = other.encrypt(b"theirs", &[]).await.unwrap();
    assert_eq!(&*other.decrypt(&sealed, &[]).await.unwrap(), b"theirs");
    let error = encryption.decrypt(&sealed, &[]).await.unwrap_err();
    assert!(matches!(error, EncryptionError::Failed { .. }));
    assert!(!error.is_temporary(), "{error}");
}

async fn the_limits_are_the_same(encryption: &Encryption) {
    let largest = [7; 4096];
    let sealed = encryption.encrypt(&largest, &[]).await.unwrap();
    let opened = encryption.decrypt(&sealed, &[]).await.unwrap();
    assert_eq!(&*opened, largest);

    let twice = [("tenant", "1"), ("tenant", "2")];
    for error in [
        encryption.encrypt(b"", &[]).await.unwrap_err(),
        encryption.encrypt(&[7; 4097], &[]).await.unwrap_err(),
        encryption.encrypt(b"x", &twice).await.unwrap_err(),
        encryption.decrypt(b"", &[]).await.unwrap_err(),
        encryption.decrypt(&sealed, &twice).await.unwrap_err(),
        encryption.decrypt_base64("a*", &[]).await.unwrap_err(),
    ] {
        assert!(matches!(error, EncryptionError::InvalidInput(_)));
    }
}

async fn a_changed_ciphertext_is_refused(encryption: &Encryption) {
    let mut sealed = encryption.encrypt(b"secret", &[]).await.unwrap();
    sealed[0] ^= 1;
    let error = encryption.decrypt(&sealed, &[]).await.unwrap_err();
    assert!(!error.is_temporary(), "{error}");
}

#[cfg(feature = "aws-kms")]
#[path = "support/aws/mod.rs"]
mod aws;

#[cfg(feature = "aws-kms")]
#[tokio::test]
async fn aws_kms() {
    use dayzero::config::EncryptionKind;
    use dayzero::encryption::AwsKms;

    let endpoint = common::aws_endpoint();
    if !common::available("KMS", &endpoint).await {
        return;
    }
    let config = aws::settings(&endpoint);
    let section = |key: &str| EncryptionConfig::new(EncryptionKind::AwsKms, key);
    let kms = AwsKms::connect(&section("new"), &config).await.unwrap();
    let mut keys = Vec::new();
    for _ in 0..3 {
        let created = kms.client().create_key().send().await.unwrap();
        keys.push(created.key_metadata.unwrap().key_id);
    }
    let disable = kms.client().disable_key().key_id(&keys[2]);
    disable.send().await.unwrap();
    let names = Keys {
        other: &keys[1],
        disabled: &keys[2],
        missing: "alias/missing",
    };
    suite(&section(&keys[0]), &config, names).await;
}

#[cfg(feature = "gcp-kms")]
#[path = "support/gcp/mod.rs"]
mod gcp;
#[cfg(feature = "gcp-kms")]
#[path = "support/gcp/server.rs"]
mod google;
#[cfg(feature = "gcp-kms")]
#[path = "support/gcp/kms.rs"]
mod kms;
#[cfg(feature = "gcp-kms")]
#[path = "support/http/mod.rs"]
mod server;

#[cfg(feature = "gcp-kms")]
#[tokio::test]
async fn gcp_kms() {
    use dayzero::config::EncryptionKind;

    let server = server::Server::start(|request, _| {
        if google::is_token(request) {
            google::token("t")
        } else {
            kms::answer(request)
        }
    })
    .await;
    let config = Config {
        gcp: gcp::config(&server.url),
        ..Config::default()
    };
    let section = EncryptionConfig::new(EncryptionKind::GcpKms, kms::KEY);
    let missing = kms::KEY.replace("cryptoKeys/k", "cryptoKeys/missing");
    let names = Keys {
        other: kms::OTHER,
        disabled: kms::DISABLED,
        missing: &missing,
    };
    suite(&section, &config, names).await;
}

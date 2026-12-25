//! Nothing that `AwsKms` handles may reach the logs, not even those of Amazon's library.
//!
//! This test has a program of its own. `tracing` remembers for the whole process whether
//! anybody listens to a log line, and tests that run beside this one, and do not listen, made
//! lines disappear here. A leak then went unseen in most runs.
#![cfg(feature = "aws-kms")]

#[path = "support/aws/mod.rs"]
mod aws;
#[path = "support/clients/mod.rs"]
mod common;

use aws::{Mock, Reply, SECRET, settings};
use dayzero::config::{EncryptionConfig, EncryptionKind};
use dayzero::encryption::{AwsKms, EncryptionProvider};

/// 32 bytes of 7, and `top secret text`, in base64.
const DATA_KEY: &str = "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=";
const SECRET_TEXT: &str = "dG9wIHNlY3JldCB0ZXh0";

#[tokio::test]
async fn plaintext_and_keys_stay_out_of_logs_and_debug_output() {
    // Each operation answers with the fields that AWS documents for it. The library hides the
    // answers of the two that return a plaintext, and shows that of `Encrypt`, which never
    // does.
    let mock = Mock::start(|request, number| {
        if request.headers.contains("trentservice.encrypt") {
            return Reply::ok(r#"{"CiphertextBlob":"c2VhbGVk","KeyId":"k"}"#);
        }
        if request.headers.contains("trentservice.generatedatakey") {
            return Reply::ok(format!(
                r#"{{"CiphertextBlob":"c2VhbGVk","Plaintext":"{DATA_KEY}","KeyId":"k"}}"#
            ));
        }
        match number {
            2 => Reply::ok(format!(r#"{{"Plaintext":"{SECRET_TEXT}","KeyId":"k"}}"#)),
            _ => Reply::json_error(400, "InvalidCiphertextException"),
        }
    })
    .await;
    // The runtime has one thread, so this sees everything the SDK logs, at every level.
    let (logs, guard) = common::Logs::capture();
    let section = EncryptionConfig::new(EncryptionKind::AwsKms, "k");
    let config = settings(&mock.endpoint);
    let kms = AwsKms::connect(&section, &config).await.unwrap();
    kms.encrypt(b"top secret text", &[]).await.unwrap();
    let key = kms.generate_data_key(&[]).await.unwrap();
    let opened = kms.decrypt(b"sealed", &[]).await.unwrap();
    let error = kms.decrypt(b"sealed", &[]).await.unwrap_err();
    drop(guard);
    assert_eq!(&*opened, b"top secret text");

    // Without these lines the test would look in the wrong place.
    let logged = logs.text();
    for line in ["TRACE", "transmitting request", "read HTTP response body"] {
        assert!(logged.contains(line), "{line} was not captured");
    }
    let text = format!("{logged}{key:?}{opened:?}{error}{error:?}");
    assert!(text.contains("SecretBytes(***)"));
    let secrets = [
        SECRET,
        "top secret text",
        "[116, 111, 112",
        SECRET_TEXT,
        DATA_KEY,
        "[7, 7, 7",
    ];
    for secret in secrets {
        assert!(!text.contains(secret), "{secret} leaked");
    }
}

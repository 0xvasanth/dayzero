//! `AwsKms` against moto, and against a mock where moto cannot act out the case.
#![cfg(feature = "aws-kms")]

#[path = "support/aws/mod.rs"]
mod aws;
#[path = "support/clients/mod.rs"]
mod common;

use std::time::Duration;

use aws::{Mock, Reply, SECRET, settings};
use dayzero::Error;
use dayzero::config::{AwsConfig, Config, EncryptionConfig, EncryptionKind};
use dayzero::encryption::{AwsKms, Encryption, EncryptionError, EncryptionProvider};

/// `hello` and 32 zero bytes, in base64.
const HELLO: &str = "aGVsbG8=";
const ZEROS: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

async fn connect(config: &Config, key: &str) -> Result<AwsKms, EncryptionError> {
    let section = EncryptionConfig::new(EncryptionKind::AwsKms, key);
    AwsKms::connect(&section, config).await
}

async fn client(mock: &Mock) -> AwsKms {
    let config = settings(&mock.endpoint);
    connect(&config, "alias/app").await.unwrap()
}

/// A client for a new key in moto.
async fn moto() -> Option<AwsKms> {
    let endpoint = common::aws_endpoint();
    if !common::available("KMS", &endpoint).await {
        return None;
    }
    let kms = connect(&settings(&endpoint), "new").await.unwrap();
    let key = kms.client().create_key().send().await.unwrap();
    Some(kms.with_key(&key.key_metadata.unwrap().key_id).unwrap())
}

#[tokio::test]
async fn a_data_key_can_be_recovered_from_its_encrypted_form() {
    let Some(kms) = moto().await else {
        return;
    };
    let context = [("tenant", "42")];
    let first = kms.generate_data_key(&context).await.unwrap();
    let second = kms.generate_data_key(&context).await.unwrap();
    assert_eq!(first.plaintext.len(), 32);
    assert_ne!(&*first.plaintext, &*second.plaintext);

    let recovered = kms.decrypt_data_key(&first.encrypted, &context).await;
    assert_eq!(&*recovered.unwrap(), &*first.plaintext);
    let error = kms.decrypt_data_key(&first.encrypted, &[]).await;
    assert!(matches!(error, Err(EncryptionError::Failed { .. })));

    let not_a_key = kms.encrypt(b"short", &[]).await.unwrap();
    let error = kms.decrypt_data_key(&not_a_key, &[]).await;
    assert!(matches!(error, Err(EncryptionError::InvalidInput(_))));
}

#[tokio::test]
async fn requests_carry_the_input_and_context() {
    let mock = Mock::start(|_, _| {
        Reply::ok(format!(
            r#"{{"CiphertextBlob":"{HELLO}","Plaintext":"{ZEROS}","KeyId":"k"}}"#
        ))
    })
    .await;
    let kms = client(&mock).await;
    let context = [("tenant", "42")];
    kms.encrypt(b"hello", &context).await.unwrap();
    kms.generate_data_key(&context).await.unwrap();
    kms.decrypt(b"hello", &[]).await.unwrap();

    let requests = mock.requests();
    let expected = [
        (
            "encrypt",
            serde_json::json!({
                "KeyId": "alias/app", "Plaintext": HELLO, "EncryptionContext": {"tenant": "42"}
            }),
        ),
        (
            "generatedatakey",
            serde_json::json!({
                "KeyId": "alias/app", "KeySpec": "AES_256", "EncryptionContext": {"tenant": "42"}
            }),
        ),
        (
            "decrypt",
            serde_json::json!({ "KeyId": "alias/app", "CiphertextBlob": HELLO }),
        ),
    ];
    assert_eq!(requests.len(), expected.len());
    for (request, (operation, body)) in requests.iter().zip(expected) {
        let target = format!("x-amz-target: trentservice.{operation}\r\n");
        assert!(request.headers.contains(&target), "{}", request.headers);
        assert!(request.headers.contains("credential=test-key-id/"));
        assert_eq!(request.json(), body);
    }
}

#[tokio::test]
async fn unusable_input_is_refused_before_anything_is_sent() {
    let mock = Mock::start(|_, _| Reply::ok("{}")).await;
    let kms = client(&mock).await;
    let twice = [("tenant", "1"), ("tenant", "2")];
    let errors = [
        kms.encrypt(b"", &[]).await.unwrap_err(),
        kms.encrypt(&[0; 4097], &[]).await.unwrap_err(),
        kms.encrypt(b"x", &twice).await.unwrap_err(),
        kms.generate_data_key(&twice).await.unwrap_err(),
        kms.decrypt(b"", &[]).await.unwrap_err(),
        Encryption::new(kms.clone())
            .decrypt_base64("c2VjcmV0*", &[])
            .await
            .unwrap_err(),
    ];
    for error in &errors {
        assert!(
            matches!(error, EncryptionError::InvalidInput(_)),
            "{error:?}"
        );
        assert!(!error.is_temporary());
        assert!(!format!("{error:?}").contains("c2Vj"), "{error:?}");
    }
    assert!(errors[1].to_string().contains("generate_data_key"));
    assert!(mock.requests().is_empty());

    // The largest input that KMS allows does go out, and an empty reply is an error.
    let error = kms.encrypt(&[0; 4096], &[]).await.unwrap_err();
    assert!(error.to_string().contains("incomplete"), "{error}");
    assert_eq!(mock.requests().len(), 1);
}

#[tokio::test]
async fn a_data_key_of_the_wrong_length_is_an_error() {
    let mock = Mock::start(|_, _| {
        Reply::ok(format!(
            r#"{{"CiphertextBlob":"{HELLO}","Plaintext":"{HELLO}"}}"#
        ))
    })
    .await;
    let kms = client(&mock).await;
    assert!(kms.generate_data_key(&[]).await.is_err());
}

#[tokio::test]
async fn failures_say_whether_to_try_again() {
    let cases = [
        (400, "ThrottlingException", true, 503),
        (500, "KMSInternalException", true, 503),
        (400, "AccessDeniedException", false, 500),
    ];
    for (status, code, temporary, response) in cases {
        let mock = Mock::start(move |_, _| Reply::json_error(status, code)).await;
        let kms = client(&mock).await;
        let error = kms.decrypt(b"x", &[]).await.unwrap_err();
        assert!(error.to_string().contains(code), "{error}");
        assert_eq!(error.is_temporary(), temporary, "{code}");
        assert_eq!(mock.requests().len(), if temporary { 3 } else { 1 });
        assert_eq!(Error::from(error).status, response);
    }
}

#[tokio::test]
async fn unusable_settings_are_refused_by_name() {
    let base = || aws::config("http://127.0.0.1:1");
    let cases = [
        (
            AwsConfig {
                region: " ".into(),
                ..base()
            },
            "region",
        ),
        (
            AwsConfig {
                secret_key: String::new(),
                ..base()
            },
            "secret_key is empty",
        ),
        // Falling back to other credentials here would hide the mistake.
        (
            AwsConfig {
                access_key: String::new(),
                ..base()
            },
            "access_key is empty",
        ),
    ];
    for (aws, expected) in cases {
        let config = Config {
            aws,
            ..Config::default()
        };
        let Err(error) = connect(&config, "k").await else {
            panic!("accepted {config:?}");
        };
        assert!(matches!(error, EncryptionError::InvalidConfig(_)));
        assert!(error.to_string().contains(expected), "{error}");
        assert!(!error.to_string().contains(SECRET));
    }
    assert!(!format!("{:?}", base()).contains(SECRET));
    assert!(!format!("{:?}", base()).contains("test-key-id"));
}

/// Three attempts of 10 seconds each, plus short pauses.
#[tokio::test]
async fn a_silent_server_does_not_hang_even_with_an_sdk_client_without_limits() {
    let without_limits = |kms: &AwsKms| {
        let builder = kms.client().config().to_builder();
        let disabled = aws_sdk_kms::config::timeout::TimeoutConfig::disabled();
        let sdk = builder.timeout_config(disabled).build();
        AwsKms::from_client(aws_sdk_kms::Client::from_conf(sdk), "k").unwrap()
    };
    for own_client in [false, true] {
        let mock = Mock::start(|_, _| Reply::Silence).await;
        let mut kms = client(&mock).await;
        if own_client {
            kms = without_limits(&kms);
        }
        let call = async {
            let call = tokio::time::timeout(Duration::from_secs(40), kms.decrypt(b"x", &[]));
            call.await.expect("a request hung").unwrap_err()
        };
        let (error, ()) = tokio::join!(call, mock.skip_time_after_the_first_request());
        assert!(error.is_temporary(), "{error}");
        tokio::time::resume();
    }
}

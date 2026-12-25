//! What only `GcpKms` does, against a local server.
#![cfg(feature = "gcp-kms")]

#[path = "support/gcp/mod.rs"]
mod gcp;
#[path = "support/gcp/kms.rs"]
mod kms;
#[path = "support/http/mod.rs"]
mod server;

use base64::{Engine, engine::general_purpose::STANDARD};
use crc32c::crc32c;
use dayzero::encryption::{EncryptionError, EncryptionProvider, GcpKms};
use gcp::client;
use kms::{DISABLED, KEY};
use serde_json::json;
use server::{Reply, Server};

/// Data that other programs encrypted has plain bytes as associated data.
#[tokio::test]
async fn plain_associated_data_and_large_or_empty_input_work() {
    // The first call fails and is repeated.
    let server = Server::start(|request, before| match before {
        0 => Reply::status(503),
        _ => kms::answer(request),
    })
    .await;
    let kms = GcpKms::new(&client(&server.url).await, KEY).unwrap();
    let encrypted = kms.encrypt_bytes(b"secret", b"tenant").await.unwrap();
    assert!(encrypted.ciphertext.ends_with(b"terces"));
    assert_eq!(encrypted.key_version, format!("{KEY}/cryptoKeyVersions/3"));
    assert!(!format!("{encrypted:?}").contains("116, 101"));
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].path(), format!("/v1/{KEY}:encrypt"));

    let opened = kms.decrypt_bytes(&encrypted.ciphertext, b"tenant").await;
    assert_eq!(&*opened.unwrap(), b"secret");
    let error = kms.decrypt_bytes(&encrypted.ciphertext, b"other").await;
    let error = error.unwrap_err();
    assert!(!error.is_temporary());
    let expected = "HTTP 400 INVALID_ARGUMENT: Refused";
    assert!(error.to_string().contains(expected), "{error}");

    for plaintext in [vec![], vec![5; 60_000]] {
        let sealed = kms.encrypt_bytes(&plaintext, b"").await.unwrap();
        let opened = kms.decrypt_bytes(&sealed.ciphertext, b"").await.unwrap();
        assert_eq!(&*opened, plaintext);
    }
}

#[tokio::test]
async fn a_context_is_sent_as_json_with_its_names_in_order() {
    let server = Server::start(|request, _| kms::answer(request)).await;
    let kms = GcpKms::new(&client(&server.url).await, KEY).unwrap();
    let context = [("tenant", "42"), ("table", "users")];
    kms.encrypt(b"x", &context).await.unwrap();
    let sent = server.requests()[0].json()["additionalAuthenticatedData"].clone();
    let sent = STANDARD.decode(sent.as_str().unwrap()).unwrap();
    assert_eq!(sent, br#"{"table":"users","tenant":"42"}"#);
}

#[tokio::test]
async fn a_key_has_to_be_a_full_name() {
    let google = client("http://127.0.0.1:1").await;
    for bad in [
        "k",
        "",
        "projects/p/locations/l/keyRings/../cryptoKeys/k",
        "projects/p/locations/l/keyRings/r/cryptoKeys/k/cryptoKeyVersions/1",
    ] {
        let error = GcpKms::new(&google, bad).err().unwrap();
        assert!(matches!(error, EncryptionError::InvalidConfig(_)));
        assert!(
            error.to_string().contains("`encryption.key_name`"),
            "{error}"
        );
    }
    let kms = GcpKms::new(&google, KEY).unwrap();
    assert!(kms.with_key(DISABLED).is_ok() && kms.with_key("k").is_err());
}

#[tokio::test]
async fn kms_damage_on_the_way_is_an_error() {
    let encrypt = |change: fn(&mut serde_json::Value)| async move {
        let server = Server::start(move |_, _| {
            let mut reply = json!({
                "name": "v", "ciphertext": STANDARD.encode(b"abc"),
                "ciphertextCrc32c": crc32c(b"abc").to_string(),
                "verifiedPlaintextCrc32c": true,
                "verifiedAdditionalAuthenticatedDataCrc32c": true,
                "plaintext": STANDARD.encode(b"abc"),
                "plaintextCrc32c": crc32c(b"abc").to_string(),
            });
            change(&mut reply);
            Reply::json(reply)
        })
        .await;
        let kms = GcpKms::new(&client(&server.url).await, KEY).unwrap();
        let encrypted = kms.encrypt(b"x", &[]).await.map(|_| ());
        (encrypted, kms.decrypt(b"x", &[]).await)
    };
    let corrupt = |error: &EncryptionError| {
        matches!(
            error,
            EncryptionError::Failed {
                temporary: false,
                ..
            }
        ) && error.to_string().contains("checksum")
    };

    let (encrypted, decrypted) = encrypt(|_| ()).await;
    assert!(encrypted.is_ok() && decrypted.is_ok());
    for change in [
        (|reply: &mut serde_json::Value| reply["ciphertext"] = json!(STANDARD.encode(b"abd")))
            as fn(&mut serde_json::Value),
        |reply| reply["ciphertextCrc32c"] = json!(""),
        |reply| reply["verifiedPlaintextCrc32c"] = json!(false),
        |reply| reply["verifiedAdditionalAuthenticatedDataCrc32c"] = json!(false),
    ] {
        assert!(corrupt(&encrypt(change).await.0.unwrap_err()));
    }
    for change in [
        (|reply: &mut serde_json::Value| reply["plaintext"] = json!(STANDARD.encode(b"abd")))
            as fn(&mut serde_json::Value),
        |reply| reply["plaintextCrc32c"] = json!(""),
    ] {
        assert!(corrupt(&encrypt(change).await.1.unwrap_err()));
    }
}

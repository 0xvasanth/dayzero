//! Signed URLs of `Gcs` against a local server.
#![cfg(feature = "gcs")]

#[path = "support/gcp/mod.rs"]
mod gcp;
#[path = "support/gcp/server.rs"]
mod google;
#[path = "support/http/mod.rs"]
mod server;

use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD};
use dayzero::config::GcpConfig;
use dayzero::gcp::{Gcp, GcpError};
use dayzero::storage::gcs::Conditions;
use dayzero::storage::{Gcs, Storage, StorageError};
use gcp::{client, config, fake_token, signed_by_key};
use google::{is_token, token, with_key};
use serde_json::json;
use server::{Reply, Server};

/// The canonical request that a signed URL stands for, as the server would build it.
fn string_to_sign(method: &str, url: &str, extra_header: &str, names: &str) -> String {
    let rest = url.strip_prefix("http://").unwrap();
    let (host, rest) = rest.split_once('/').unwrap();
    let host = host.split(':').next().unwrap();
    let (path, query) = rest.split_once('?').unwrap();
    let query = query.split("&X-Goog-Signature=").next().unwrap();
    let request = format!(
        "{method}\n/{path}\n{query}\n{extra_header}host:{host}\n\n{names}\nUNSIGNED-PAYLOAD"
    );
    let hash = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, request.as_bytes());
    let hash: String = hash.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    let date = query
        .split("X-Goog-Date=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap();
    let day = &date[..8];
    format!("GOOG4-RSA-SHA256\n{date}\n{day}/auto/storage/goog4_request\n{hash}")
}

fn signature(url: &str) -> Vec<u8> {
    let hex = url.split("&X-Goog-Signature=").nth(1).unwrap();
    (0..hex.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap())
        .collect()
}

#[tokio::test]
async fn urls_are_signed_with_the_key() {
    let server = Server::start(|_, _| Reply::status(500)).await;
    let storage = Gcs::new(&with_key(&server).await);
    let hour = Duration::from_secs(3600);

    let url = storage
        .presigned_get("bucket", "a b/ü.txt", hour)
        .await
        .unwrap();
    assert!(url.starts_with(&format!("{}/bucket/a%20b/%C3%BC.txt?", server.url)));
    assert!(url.contains("&X-Goog-Expires=3600&"));
    let text = string_to_sign("GET", &url, "", "host");
    assert!(signed_by_key(text.as_bytes(), &signature(&url)));

    let url = storage
        .presigned_put("bucket", "k", "text/plain", hour)
        .await
        .unwrap();
    assert!(url.contains("X-Goog-SignedHeaders=content-type%3Bhost&"));
    let text = string_to_sign(
        "PUT",
        &url,
        "content-type:text/plain\n",
        "content-type;host",
    );
    assert!(signed_by_key(text.as_bytes(), &signature(&url)));
    assert_eq!(server.count(), 0, "signing with a key is local");

    let days = |days: u64| Duration::from_secs(days * 24 * 3600);
    assert!(storage.presigned_get("bucket", "k", days(7)).await.is_ok());
    for (key, expiry) in [
        ("k", days(8)),
        ("k", Duration::ZERO),
        ("a/../b", hour),
        ("", hour),
    ] {
        let error = storage
            .presigned_get("bucket", key, expiry)
            .await
            .unwrap_err();
        assert!(
            matches!(error, GcpError::InvalidInput(_)),
            "{key} {expiry:?}"
        );
    }
    let limited = storage.when(Conditions {
        generation: Some(1),
        ..Default::default()
    });
    assert!(limited.presigned_get("bucket", "k", hour).await.is_err());
}

#[tokio::test]
async fn without_a_key_the_iam_api_signs() {
    let server = Server::start(|request, _| {
        if is_token(request) {
            token("t-meta")
        } else if request.path().ends_with("/email") {
            Reply::status(200).body("vm@p1.iam.gserviceaccount.com\n")
        } else {
            Reply::json(json!({ "keyId": "k", "signedBlob": STANDARD.encode([0xab, 0xcd]) }))
        }
    })
    .await;
    let hour = Duration::from_secs(3600);
    let google = Gcp::connect(&config(&server.url)).await.unwrap();
    let storage = Gcs::new(&google);
    let url = storage.presigned_get("bucket", "k", hour).await.unwrap();
    assert!(url.ends_with("&X-Goog-Signature=abcd"), "{url}");
    assert!(url.contains("X-Goog-Credential=vm%40p1.iam.gserviceaccount.com%2F"));

    let requests = server.requests();
    let sign = requests.last().unwrap();
    assert_eq!(
        sign.path(),
        "/v1/projects/-/serviceAccounts/vm@p1.iam.gserviceaccount.com:signBlob"
    );
    assert_eq!(sign.header("authorization"), Some("Bearer t-meta"));
    let payload = STANDARD
        .decode(sign.json()["payload"].as_str().unwrap())
        .unwrap();
    assert_eq!(payload, string_to_sign("GET", &url, "", "host").as_bytes());

    // The email is asked for once, and the token kept.
    storage.presigned_get("bucket", "k", hour).await.unwrap();
    assert_eq!(server.count(), requests.len() + 1);

    let error = storage
        .presigned_get("bucket", "k", hour * 13)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("12 hours"), "{error}");

    // Another token source needs to be told whose signature to ask for.
    let error = Gcs::new(&client(&server.url).await)
        .presigned_get("bucket", "k", hour)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("signer_email"), "{error}");
}

/// Then nothing is wrong with the bucket or the file.
#[tokio::test]
async fn an_unknown_signer_is_reported_with_its_setting() {
    let server = Server::start(|_, _| {
        Reply::json(json!({ "error": {
            "code": 404, "message": "Not found; Gaia id not found for email nobody@p1",
            "status": "NOT_FOUND"
        }}))
        .with_status(404)
    })
    .await;
    let google = Gcp::connect(&GcpConfig {
        signer_email: "nobody@p1".into(),
        ..config(&server.url)
    })
    .await
    .unwrap();
    let files = Storage::new(Gcs::new(&fake_token(google)).in_bucket("bucket"));
    let minute = Duration::from_secs(60);
    for error in [
        files.download_url("k", minute).await.unwrap_err(),
        files
            .upload_url("k", "text/plain", minute)
            .await
            .unwrap_err(),
    ] {
        assert!(matches!(error, StorageError::InvalidConfig(_)), "{error:?}");
        let text = error.to_string();
        assert!(
            text.contains("signer_email") && text.contains("nobody@p1"),
            "{text}"
        );
    }
}

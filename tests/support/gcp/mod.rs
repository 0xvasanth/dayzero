//! Throwaway keys and clients for the Google Cloud tests.
#![allow(dead_code, unreachable_pub)]

use std::{sync::LazyLock, time::Duration};

use aws_lc_rs::{
    encoding::{AsDer, Pkcs8V1Der},
    rsa::{KeyPair, KeySize},
    signature::{KeyPair as _, RSA_PKCS1_2048_8192_SHA256, UnparsedPublicKey},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use dayzero::config::GcpConfig;
use dayzero::gcp::{AccessToken, Gcp};

pub const EMAIL: &str = "tests@throwaway.iam.gserviceaccount.com";

static KEY: LazyLock<KeyPair> = LazyLock::new(|| KeyPair::generate(KeySize::Rsa2048).unwrap());

/// A key file for a key made just now, whose token server is `token_url`.
pub fn key_json(token_url: &str) -> String {
    let der: Pkcs8V1Der = KEY.as_der().unwrap();
    serde_json::json!({
        "type": "service_account",
        "project_id": "throwaway",
        "private_key_id": "key-1",
        "private_key": format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            STANDARD.encode(der.as_ref())
        ),
        "client_email": EMAIL,
        "token_uri": token_url,
    })
    .to_string()
}

pub fn signed_by_key(data: &[u8], signature: &[u8]) -> bool {
    UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, KEY.public_key().as_ref())
        .verify(data, signature)
        .is_ok()
}

/// Settings where every service is at `url`.
pub fn config(url: &str) -> GcpConfig {
    GcpConfig {
        project: "p1".into(),
        metadata_url: url.into(),
        storage_url: url.into(),
        kms_url: url.into(),
        compute_url: url.into(),
        iam_url: url.into(),
        ..Default::default()
    }
}

/// A client with a made-up token.
pub async fn client(url: &str) -> Gcp {
    fake_token(Gcp::connect(&config(url)).await.unwrap())
}

pub fn fake_token(client: Gcp) -> Gcp {
    client.with_token_source(|_| async {
        Ok::<_, String>(AccessToken::new("fake-token", Duration::from_secs(3600)))
    })
}

/// Where the server that stands in for Cloud Storage is.
pub fn storage_url() -> String {
    std::env::var("DAYZERO_TEST_GCS_URL").unwrap_or_else(|_| "http://127.0.0.1:56443".into())
}

/// Create a bucket there that no other test uses.
pub async fn new_bucket(google: &Gcp) -> String {
    let bucket = format!("bucket-{}", uuid::Uuid::new_v4().simple());
    google
        .post(format!("{}/storage/v1/b?project=test", storage_url()))
        .json(&serde_json::json!({ "name": bucket }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    bucket
}

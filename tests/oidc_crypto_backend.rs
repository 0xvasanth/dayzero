//! The one choice that lasts for the whole process, so this test has a program to itself.
#![cfg(feature = "oidc")]

#[path = "support/http/mod.rs"]
mod server;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use dayzero::auth::JwtError;
use dayzero::auth::oidc::{OidcClient, OidcConfig, OidcError, ProviderMetadata};
use jsonwebtoken::crypto::aws_lc;
use serde_json::{Value, json};
use server::{Reply, Server};

/// `jsonwebtoken` panics at the first signature it checks if another dependency turned on its
/// second backend and nobody chose one. An app that only signs users in has no key of its own, so
/// reading the provider's keys has to choose.
#[tokio::test]
async fn reading_a_providers_keys_chooses_the_backend() {
    // The example key of RFC 7517, appendix A.1. Building a `JwtKey` here would choose as well.
    let jwks = json!({ "keys": [{
        "kty": "EC", "crv": "P-256", "kid": "k",
        "x": "MKBCTNIcKUSDii11ySs3526iDZ8AiTo7Tu6KPAqv7D4",
        "y": "4Etl6SRW2YiLUrN5vfvVHuhp7x8PxltmWWlbbM4IFyM",
    }]});
    let server = Server::start(move |_, _| Reply::json(jwks.clone())).await;
    let metadata = ProviderMetadata::new(
        &server.url,
        format!("{}/authorize", server.url),
        format!("{}/token", server.url),
        format!("{}/jwks", server.url),
    );
    let config = OidcConfig {
        client_id: "app".into(),
        redirect_uri: "https://app.test/callback".into(),
        ..Default::default()
    };
    let client = OidcClient::new(metadata, &config).unwrap();

    // With a key ID that is not among the keys, no signature is checked, which would hide the
    // mistake: with a single backend, the first check chooses it.
    let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"ES256","typ":"JWT","kid":"other"}"#);
    let token = format!("{header}.e30.AAAA");
    let refused = client.verify_id_token::<Value>(&token, None).await;
    assert!(
        matches!(
            refused,
            Err(OidcError::InvalidIdToken(JwtError::UnknownKey))
        ),
        "{refused:?}"
    );
    assert!(
        aws_lc::DEFAULT_PROVIDER.install_default().is_err(),
        "no backend was chosen"
    );
}

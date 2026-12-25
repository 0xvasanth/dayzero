//! dayzero's client against dayzero's provider, over HTTP on localhost.
#![cfg(feature = "oidc")]

#[path = "support/auth/idp.rs"]
mod idp;
#[path = "support/http/mod.rs"]
mod server;

use dayzero::auth::JwtKeys;
use dayzero::auth::oidc::{
    Login, LoginCallback, OidcClient, OidcConfig, OidcError, ProviderMetadata,
};
use dayzero::runtime::Health;
use idp::{Idp, SECRET, browse, key, query};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Debug, Deserialize)]
struct Profile {
    email: String,
    tenant: String,
    name: Option<String>,
}

async fn setup() -> (Idp, OidcClient) {
    let idp = Idp::start(JwtKeys::new(key("k1"))).await;
    let client = OidcClient::connect(&idp.client_config()).await.unwrap();
    (idp, client)
}

async fn sign_in(client: &OidcClient) -> Result<Login<Profile>, OidcError> {
    let (url, pending) = client.start_login()?;
    let callback = query(&browse(&url).await);
    client.finish_login(pending, &callback).await
}

async fn userinfo(idp: &Idp, token: &str) -> (u16, Value) {
    let response = reqwest::Client::new()
        .get(format!("{}/userinfo", idp.server.url))
        .bearer_auth(token)
        .send()
        .await
        .unwrap();
    (response.status().as_u16(), response.json().await.unwrap())
}

#[tokio::test]
async fn a_user_signs_in_refreshes_and_is_known_to_userinfo() {
    let (idp, client) = setup().await;
    let login = sign_in(&client).await.unwrap();
    assert_eq!(login.claims.sub, "user-42");
    assert_eq!(login.claims.iss.as_deref(), Some(idp.server.url.as_str()));
    assert_eq!(login.claims.custom.email, "ana@example.com");
    assert_eq!(login.claims.custom.tenant, "acme");
    // `profile` was not asked for.
    assert_eq!(login.claims.custom.name, None);

    let (status, info) = userinfo(&idp, &login.tokens.access_token).await;
    assert_eq!(status, 200);
    let expected = json!({
        "sub": "user-42", "email": "ana@example.com", "email_verified": true, "tenant": "acme",
    });
    assert_eq!(info, expected);

    let old = login.tokens.refresh_token.unwrap();
    let tokens = client.refresh(&old, "user-42").await.unwrap();
    let new = tokens.refresh_token.unwrap();
    assert_ne!(new, old);
    assert!(matches!(
        client.refresh(&new, "someone-else").await,
        Err(OidcError::WrongSubject)
    ));
    // An access token is not an ID token, nor the other way round.
    assert!(
        client
            .verify_id_token::<Value>(&tokens.access_token, None)
            .await
            .is_err()
    );
    assert_eq!(userinfo(&idp, &tokens.id_token.unwrap()).await.0, 401);
}

#[tokio::test]
async fn both_ways_of_sending_the_secret_work_and_a_wrong_one_does_not() {
    let (idp, _) = setup().await;
    let url = &idp.server.url;
    let mut metadata = ProviderMetadata::new(
        url,
        format!("{url}/authorize"),
        format!("{url}/token"),
        format!("{url}/jwks"),
    );
    for method in ["client_secret_basic", "client_secret_post"] {
        metadata.token_endpoint_auth_methods_supported = vec![method.into()];
        let client = OidcClient::new(metadata.clone(), &idp.client_config()).unwrap();
        sign_in(&client).await.unwrap();
        let sent = idp.server.requests();
        let token = sent.iter().rfind(|r| r.path() == "/token").unwrap();
        let in_header = token.header("authorization").is_some();
        assert_eq!(in_header, method == "client_secret_basic");
        assert_ne!(in_header, token.text().contains("client_secret"));
    }

    let wrong = OidcConfig {
        client_secret: SECRET.to_uppercase(),
        ..idp.client_config()
    };
    let error = sign_in(&OidcClient::new(metadata, &wrong).unwrap())
        .await
        .unwrap_err();
    assert!(matches!(&error, OidcError::Refused { error, .. } if error == "invalid_client"));
    // Our settings are at fault, not the user.
    assert_eq!(dayzero::Error::from(error).status, 500);
}

#[tokio::test]
async fn a_public_client_signs_in_without_a_secret() {
    let (idp, _) = setup().await;
    let client = OidcClient::connect(&OidcConfig {
        client_id: "mobile".into(),
        client_secret: String::new(),
        redirect_uri: "com.example.app:/callback".into(),
        ..idp.client_config()
    })
    .await
    .unwrap();
    sign_in(&client).await.unwrap();
}

#[tokio::test]
async fn a_callback_from_another_login_is_refused_before_anything_is_sent() {
    let (idp, client) = setup().await;
    let (url, pending) = client.start_login().unwrap();
    let genuine: LoginCallback = query(&browse(&url).await);
    let (_, other_login) = client.start_login().unwrap();

    let mut tampered = genuine.clone();
    tampered.state = tampered.state.map(|state| state.to_lowercase());
    let mut missing = genuine.clone();
    missing.state = None;
    for (pending, callback) in [
        (other_login, &genuine),
        (pending.clone(), &tampered),
        (pending.clone(), &missing),
        (pending.clone(), &LoginCallback::default()),
    ] {
        let result = client.finish_login::<Value>(pending, callback).await;
        assert!(matches!(result, Err(OidcError::WrongState)));
    }
    assert_eq!(idp.count("/token"), 0);
    // The attempts did not harm the real login.
    client
        .finish_login::<Value>(pending, &genuine)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_replayed_callback_is_refused_and_ends_the_session_it_made() {
    let (idp, client) = setup().await;
    let (url, pending) = client.start_login().unwrap();
    let callback = query(&browse(&url).await);
    let login = client
        .finish_login::<Value>(pending.clone(), &callback)
        .await
        .unwrap();
    let again = client.finish_login::<Value>(pending, &callback).await;
    assert!(matches!(again, Err(OidcError::Refused { error, .. }) if error == "invalid_grant"));

    assert_eq!(userinfo(&idp, &login.tokens.access_token).await.0, 401);
    let refresh = login.tokens.refresh_token.unwrap();
    assert!(client.refresh(&refresh, "user-42").await.is_err());
}

/// A user who picked a hostile provider is sent to an honest one. The code must not be
/// taken to the hostile one's token endpoint.
#[tokio::test]
async fn mix_up_between_two_providers_is_noticed() {
    let (honest, honest_client) = setup().await;
    let (hostile, hostile_client) = setup().await;

    // The callback names the honest provider while the login is with the hostile one.
    let (url, pending) = hostile_client.start_login().unwrap();
    let swapped = url.replace(&hostile.server.url, &honest.server.url);
    let callback = query(&browse(&swapped).await);
    let result = hostile_client
        .finish_login::<Value>(pending.clone(), &callback)
        .await;
    assert!(matches!(result, Err(OidcError::WrongProvider)));

    // A provider that promised to name itself must do so.
    let unnamed = LoginCallback {
        iss: None,
        ..callback.clone()
    };
    let result = hostile_client
        .finish_login::<Value>(pending.clone(), &unnamed)
        .await;
    assert!(matches!(result, Err(OidcError::WrongProvider)));

    // The app finishes the login with the wrong client.
    let result = honest_client
        .finish_login::<Value>(pending, &callback)
        .await;
    assert!(matches!(result, Err(OidcError::WrongProvider)));
    assert_eq!(hostile.count("/token") + honest.count("/token"), 0);
}

#[tokio::test]
async fn a_refusal_by_the_provider_is_reported() {
    let (_idp, client) = setup().await;
    let (url, pending) = client.start_login().unwrap();
    let broken = url.replace("scope=openid", "scope=");
    let callback: LoginCallback = query(&browse(&broken).await);
    let result = client.finish_login::<Value>(pending, &callback).await;
    assert!(matches!(result, Err(OidcError::Refused { error, .. }) if error == "invalid_scope"));
}

#[tokio::test]
async fn new_signing_keys_are_picked_up_and_old_ones_dropped() {
    let (idp, client) = setup().await;
    let before = sign_in(&client).await.unwrap().tokens.id_token.unwrap();
    sign_in(&client).await.unwrap();
    assert_eq!(idp.count("/jwks"), 1, "the keys are cached");

    // The old key is gone from the provider at once, as after a leak.
    idp.replace(JwtKeys::new(key("k2")));
    sign_in(&client).await.unwrap();
    assert_eq!(idp.count("/jwks"), 2);
    let result = client.verify_id_token::<Value>(&before, None).await;
    assert!(
        matches!(result, Err(OidcError::InvalidIdToken(_))),
        "{result:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn invented_key_ids_cause_one_request_and_do_not_hold_up_real_tokens() {
    let (idp, client) = setup().await;
    let real = sign_in(&client).await.unwrap().tokens.id_token.unwrap();
    assert_eq!(idp.count("/jwks"), 1);
    let (_, rest) = real.split_once('.').unwrap();
    let checks = (0..200).map(|i| {
        use base64::Engine as _;
        let header = json!({"alg": "ES256", "typ": "JWT", "kid": format!("made-up-{i}")});
        let header = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(header.to_string());
        let (client, forged, real) = (client.clone(), format!("{header}.{rest}"), real.clone());
        tokio::spawn(async move {
            assert!(
                client
                    .verify_id_token::<Value>(&forged, None)
                    .await
                    .is_err()
            );
            client.verify_id_token::<Value>(&real, None).await.unwrap();
        })
    });
    for check in futures::future::join_all(checks).await {
        check.unwrap();
    }
    assert_eq!(idp.count("/jwks"), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn of_many_redemptions_of_one_code_exactly_one_succeeds() {
    let (_idp, client) = setup().await;
    for _ in 0..10 {
        let (url, pending) = client.start_login().unwrap();
        let callback: LoginCallback = query(&browse(&url).await);
        let attempts = (0..8).map(|_| {
            let (client, pending, callback) = (client.clone(), pending.clone(), callback.clone());
            tokio::spawn(async move { client.finish_login::<Value>(pending, &callback).await })
        });
        let results = futures::future::join_all(attempts).await;
        let successes = results
            .iter()
            .filter(|r| r.as_ref().unwrap().is_ok())
            .count();
        assert_eq!(successes, 1);
    }
}

#[tokio::test]
async fn health_follows_the_provider() {
    let (idp, client) = setup().await;
    let health = Health::new().check(client.health());
    assert!(health.run().await.is_healthy());
    drop(idp);
    assert!(!health.run().await.is_healthy());
}

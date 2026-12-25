//! The client against providers that are hostile, broken or unusual.
#![cfg(feature = "oidc")]

#[path = "support/http/mod.rs"]
mod server;

use std::sync::{Arc, Mutex};

use dayzero::auth::JwtError;
use dayzero::auth::oidc::{
    LoginCallback, OidcClient, OidcConfig, OidcError, PendingLogin, ProviderMetadata,
};
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use serde_json::{Value, json};
use server::{Reply, Server};
use url::Url;

const RSA: &str = include_str!("support/auth/rsa.pem");
const RSA_PUBLIC: &str = include_str!("support/auth/rsa.pub.pem");
const P256: &str = include_str!("support/auth/p256.pem");

/// A provider that answers `/token` with an ID token of the test's choosing.
struct Fake {
    server: Server,
    client: OidcClient,
    id_token: Arc<Mutex<String>>,
}

fn config() -> OidcConfig {
    OidcConfig {
        client_id: "app".into(),
        client_secret: "secret".into(),
        redirect_uri: "https://app.test/callback".into(),
        other_client_ids: vec!["app-android".into()],
        ..Default::default()
    }
}

fn metadata(url: &str) -> ProviderMetadata {
    ProviderMetadata::new(
        url,
        format!("{url}/authorize?audience=api"),
        format!("{url}/token"),
        format!("{url}/jwks"),
    )
}

/// The public half of `rsa.pem`, plus keys a client must not trip over.
fn jwks() -> Value {
    let key = dayzero::auth::JwtKey::from_public_pem("k", RSA_PUBLIC).unwrap();
    let mut jwks = dayzero::auth::JwtKeys::new(key).jwks();
    let mut for_encryption = jwks["keys"][0].clone();
    for_encryption["kid"] = "enc".into();
    for_encryption["use"] = "enc".into();
    let keys = jwks["keys"].as_array_mut().unwrap();
    keys[0]["x5c"] = json!(["ignored"]);
    keys.push(for_encryption);
    keys.push(
        json!({"kty": "oct", "kid": "hmac", "k": "c2VjcmV0c2VjcmV0c2VjcmV0c2VjcmV0c2VjcmV0"}),
    );
    keys.push(json!({"kty": "future", "kid": "new"}));
    keys.push(json!("nonsense"));
    jwks
}

async fn fake() -> Fake {
    let id_token = Arc::new(Mutex::new(String::new()));
    let answer = Arc::clone(&id_token);
    let server = Server::start(move |request, _| match request.path() {
        "/jwks" => Reply::json(jwks()),
        "/token" => Reply::json(json!({
            "access_token": "at", "token_type": "Bearer", "id_token": *answer.lock().unwrap(),
        })),
        _ => Reply::status(404),
    })
    .await;
    let client = OidcClient::new(metadata(&server.url), &config()).unwrap();
    Fake {
        server,
        client,
        id_token,
    }
}

impl Fake {
    fn claims(&self, nonce: &str) -> Value {
        let now = jsonwebtoken::get_current_timestamp();
        json!({
            "iss": self.server.url, "aud": "app", "sub": "u",
            "iat": now, "exp": now + 300, "nonce": nonce,
        })
    }

    /// Run a login in which the provider returns the token `make` builds.
    async fn login(&self, make: impl FnOnce(Value) -> String) -> Result<(), OidcError> {
        let (url, pending) = self.client.start_login().unwrap();
        let (callback, nonce) = callback(&url);
        *self.id_token.lock().unwrap() = make(self.claims(&nonce));
        let login = self.client.finish_login::<Value>(pending, &callback).await;
        login.map(|_| ())
    }

    async fn login_with(&self, name: &str, value: Value) -> Result<(), OidcError> {
        self.login(|mut claims| {
            claims[name] = value;
            sign(&claims)
        })
        .await
    }
}

fn param(url: &str, name: &str) -> String {
    let url = Url::parse(url).unwrap();
    let found = url.query_pairs().find(|(key, _)| key == name);
    found.unwrap_or_else(|| panic!("no {name}")).1.into_owned()
}

/// What an honest provider would send back, and the nonce it was given.
fn callback(url: &str) -> (LoginCallback, String) {
    let callback = LoginCallback {
        state: Some(param(url, "state")),
        code: Some("code".into()),
        ..Default::default()
    };
    (callback, param(url, "nonce"))
}

fn sign_as(typ: &str, kid: Option<&str>, claims: &Value) -> String {
    let mut header = Header::new(Algorithm::RS256);
    header.typ = Some(typ.into());
    header.kid = kid.map(Into::into);
    encode(
        &header,
        claims,
        &EncodingKey::from_rsa_pem(RSA.as_bytes()).unwrap(),
    )
    .unwrap()
}

fn sign(claims: &Value) -> String {
    sign_as("JWT", Some("k"), claims)
}

fn token_error(result: Result<(), OidcError>) -> JwtError {
    match result {
        Err(OidcError::InvalidIdToken(error)) => error,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn the_sign_in_url_has_fresh_secrets_and_keeps_the_endpoints_own_query() {
    let fake = fake().await;
    let params = [("prompt", "select_account")];
    let (url, _) = fake.client.start_login_with(&params).unwrap();
    for (name, value) in [
        ("audience", "api"),
        ("response_type", "code"),
        ("client_id", "app"),
        ("redirect_uri", "https://app.test/callback"),
        ("scope", "openid email profile"),
        ("code_challenge_method", "S256"),
        ("prompt", "select_account"),
    ] {
        assert_eq!(param(&url, name), value);
    }
    let (second, _) = fake.client.start_login().unwrap();
    for name in ["state", "nonce", "code_challenge"] {
        assert_eq!(param(&url, name).len(), 43);
        assert_ne!(param(&url, name), param(&second, name));
        assert!(fake.client.start_login_with(&[(name, "fixed")]).is_err());
    }
}

#[tokio::test]
async fn the_verifier_matches_the_challenge_and_survives_storage() {
    let fake = fake().await;
    let (url, pending) = fake.client.start_login().unwrap();
    let stored = serde_json::to_string(&pending).unwrap();
    let pending: PendingLogin = serde_json::from_str(&stored).unwrap();
    let (callback, nonce) = callback(&url);
    *fake.id_token.lock().unwrap() = sign(&fake.claims(&nonce));
    fake.client
        .finish_login::<Value>(pending, &callback)
        .await
        .unwrap();

    use base64::Engine as _;
    use sha2::Digest as _;
    let sent = fake.server.requests();
    let body = &sent.iter().find(|r| r.path() == "/token").unwrap().body;
    let form: std::collections::HashMap<_, _> =
        url::form_urlencoded::parse(body).into_owned().collect();
    let hash = sha2::Sha256::digest(form["code_verifier"].as_bytes());
    assert_eq!(
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(hash),
        param(&url, "code_challenge")
    );
}

#[tokio::test]
async fn every_claim_of_the_id_token_is_checked() {
    let fake = fake().await;
    fake.login(|claims| sign(&claims)).await.unwrap();
    let now = jsonwebtoken::get_current_timestamp();
    for (name, value, expected) in [
        ("iss", json!("https://evil.test"), JwtError::WrongIssuer),
        ("aud", json!("another-app"), JwtError::WrongAudience),
        ("aud", json!("app-android"), JwtError::WrongAudience),
        ("azp", json!("another-app"), JwtError::WrongAudience),
        ("exp", json!(now - 61), JwtError::Expired),
        ("nbf", json!(now + 120), JwtError::NotYetValid),
        ("sub", Value::Null, JwtError::InvalidClaim("sub".into())),
        ("iat", Value::Null, JwtError::InvalidClaim("iat".into())),
        ("exp", Value::Null, JwtError::InvalidClaim("exp".into())),
    ] {
        assert_eq!(
            token_error(fake.login_with(name, value).await),
            expected,
            "{name}"
        );
    }
    // Made for several clients: only `azp` tells for which of them.
    let shared = json!(["app", "another-app"]);
    let result = fake.login_with("aud", shared.clone()).await;
    assert_eq!(token_error(result), JwtError::WrongAudience);
    let for_us = |mut claims: Value| {
        claims["aud"] = shared;
        claims["azp"] = "app".into();
        sign(&claims)
    };
    fake.login(for_us).await.unwrap();
    for nonce in [json!("another"), json!(""), Value::Null, json!(["x"])] {
        let result = fake.login_with("nonce", nonce).await;
        assert!(matches!(result, Err(OidcError::WrongNonce)), "{result:?}");
    }
}

#[tokio::test]
async fn forged_id_tokens_are_refused() {
    let fake = fake().await;
    let hmac = |claims: Value, kid: &str, secret: &[u8]| {
        let mut header = Header::new(Algorithm::HS256);
        header.kid = Some(kid.into());
        encode(&header, &claims, &EncodingKey::from_secret(secret).unwrap()).unwrap()
    };
    // The public key, the client secret and a published shared key as HMAC secrets.
    let result = fake
        .login(|claims| hmac(claims, "k", RSA_PUBLIC.as_bytes()))
        .await;
    assert_eq!(token_error(result), JwtError::WrongAlgorithm);
    let result = fake.login(|claims| hmac(claims, "k", b"secret")).await;
    assert_eq!(token_error(result), JwtError::WrongAlgorithm);
    let published = b"secretsecretsecretsecretsecret";
    let result = fake.login(|claims| hmac(claims, "hmac", published)).await;
    assert_eq!(token_error(result), JwtError::UnknownKey);
    // The provider's encryption key.
    let result = fake
        .login(|claims| sign_as("JWT", Some("enc"), &claims))
        .await;
    assert_eq!(token_error(result), JwtError::UnknownKey);
    // Another key under the right ID.
    let result = fake
        .login(|claims| {
            let mut header = Header::new(Algorithm::ES256);
            header.kid = Some("k".into());
            encode(
                &header,
                &claims,
                &EncodingKey::from_ec_pem(P256.as_bytes()).unwrap(),
            )
            .unwrap()
        })
        .await;
    assert_eq!(token_error(result), JwtError::WrongAlgorithm);
    // Tokens the provider signed for something else.
    for typ in ["at+jwt", "logout+jwt"] {
        let result = fake.login(|claims| sign_as(typ, Some("k"), &claims)).await;
        assert_eq!(token_error(result), JwtError::WrongKind);
    }
    fake.login(|claims| sign_as("JWT", None, &claims))
        .await
        .unwrap();
}

/// A provider with one key at a time may leave its ID out of the tokens (RFC 7515, 4.1.4).
#[tokio::test]
async fn a_changed_key_is_found_with_and_without_a_key_id() {
    let publish = |id: &str, pem: &str| {
        let key = dayzero::auth::JwtKey::from_private_pem(id, pem).unwrap();
        dayzero::auth::JwtKeys::new(key).jwks()
    };
    let published = Arc::new(Mutex::new(publish("old", RSA)));
    let answer = Arc::clone(&published);
    let server = Server::start(move |_, _| {
        Reply::json(answer.lock().unwrap().clone()).header("cache-control", "max-age=86400")
    })
    .await;
    let client = || OidcClient::new(metadata(&server.url), &config()).unwrap();
    let now = jsonwebtoken::get_current_timestamp();
    let claims = json!({
        "iss": server.url, "aud": "app", "sub": "u", "iat": now, "exp": now + 300,
    });
    let old = sign_as("JWT", None, &claims);
    let new = |id: Option<&str>| {
        let mut header = Header::new(Algorithm::ES256);
        header.kid = id.map(Into::into);
        let key = EncodingKey::from_ec_pem(P256.as_bytes()).unwrap();
        encode(&header, &claims, &key).unwrap()
    };
    let verify = async |client: &OidcClient, token: &str| {
        let checked = client.verify_id_token::<Value>(token, None).await;
        checked.map(|_| ())
    };

    let (with_ids, without_ids, under_attack) = (client(), client(), client());
    for client in [&with_ids, &without_ids, &under_attack] {
        verify(client, &old).await.unwrap();
    }
    assert_eq!(server.count(), 3);

    // Anyone can make up such tokens, so they cause one request and then none for a while.
    for _ in 0..3 {
        let forged = format!("{}AAAA", &old[..old.len() - 4]);
        let refused = verify(&under_attack, &forged).await;
        assert_eq!(token_error(refused), JwtError::BadSignature);
    }
    assert_eq!(server.count(), 4);
    verify(&under_attack, &old).await.unwrap();
    // What is wrong with a genuine token does not depend on the key.
    let mut expired = claims.clone();
    expired["exp"] = (now - 100).into();
    let expired = sign_as("JWT", None, &expired);
    let refused = verify(&without_ids, &expired).await;
    assert_eq!(token_error(refused), JwtError::Expired);
    assert_eq!(server.count(), 4);

    *published.lock().unwrap() = publish("new", P256);
    let clients = [(&with_ids, new(Some("new"))), (&without_ids, new(None))];
    for (at, (client, token)) in clients.into_iter().enumerate() {
        // All at once: one of them asks, and the others wait for the answer.
        let sign_ins = (0..5).map(|_| verify(client, &token));
        for signed_in in futures::future::join_all(sign_ins).await {
            signed_in.unwrap();
        }
        let refused = verify(client, &old).await;
        assert_eq!(token_error(refused), JwtError::WrongAlgorithm);
        assert_eq!(server.count(), 5 + at);
    }
}

/// With such a key every sign-in would fail as if the provider's signatures were wrong.
#[tokio::test]
async fn published_keys_that_no_token_can_match_are_left_out() {
    use base64::Engine as _;
    let text = |bytes: &[u8]| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
    let mut one_bit_short = [0xff; 256];
    one_bit_short[0] = 0x7f;
    for key in [
        json!({ "kty": "EC", "crv": "P-256", "x": text(&[1; 32]), "y": text(&[2; 32]) }),
        json!({ "kty": "OKP", "crv": "Ed25519", "x": text(&[1; 31]) }),
        json!({ "kty": "RSA", "n": text(&one_bit_short), "e": "AQAB" }),
        json!({ "kty": "RSA", "n": text(&[0xff; 1025]), "e": "AQAB" }),
        // With this exponent, everyone can sign.
        json!({ "kty": "RSA", "n": text(&[0xff; 256]), "e": "AQ" }),
    ] {
        let published = json!({ "keys": [key] });
        let server = Server::start(move |_, _| Reply::json(published.clone())).await;
        let client = OidcClient::new(metadata(&server.url), &config()).unwrap();
        let token = sign_as("JWT", None, &json!({ "sub": "u" }));
        let result = client.verify_id_token::<Value>(&token, None).await;
        assert!(
            matches!(result, Err(OidcError::NoKeys)),
            "{key}: {result:?}"
        );
    }
}

#[tokio::test]
async fn an_id_token_from_a_mobile_app_is_accepted_only_through_verify() {
    let fake = fake().await;
    let mut claims = fake.claims("n");
    claims["aud"] = "app-android".into();
    let token = sign(&claims);
    let verify = |nonce| fake.client.verify_id_token::<Value>(&token, nonce);
    assert_eq!(verify(None).await.unwrap().sub, "u");
    assert!(verify(Some("n")).await.is_ok());
    assert!(matches!(
        verify(Some("other")).await,
        Err(OidcError::WrongNonce)
    ));
}

/// A client that others share a provider with must not be able to pass on its users' tokens.
#[tokio::test]
async fn a_token_for_a_foreign_audience_as_well_must_be_made_for_one_of_our_clients() {
    let fake = fake().await;
    let verify = async |audience: Value, azp: Option<&str>| {
        let mut claims = fake.claims("n");
        claims["aud"] = audience;
        if let Some(azp) = azp {
            claims["azp"] = azp.into();
        }
        let token = sign(&claims);
        fake.client.verify_id_token::<Value>(&token, None).await
    };
    let shared = json!(["app", "another-app"]);
    for azp in [None, Some("another-app")] {
        let result = verify(shared.clone(), azp).await.map(|_| ());
        assert_eq!(token_error(result), JwtError::WrongAudience, "{azp:?}");
    }
    assert!(verify(shared, Some("app-android")).await.is_ok());
    assert!(verify(json!(["app", "app-android"]), None).await.is_ok());
    // Google names the mobile app in `azp` and us in `aud`.
    assert!(verify(json!("app"), Some("unlisted")).await.is_ok());
}

/// `max_age` goes through the browser, where the user can take it out of the address.
#[tokio::test]
async fn a_recent_sign_in_is_enforced_when_the_app_asked_for_one() {
    let fake = fake().await;
    let now = jsonwebtoken::get_current_timestamp();
    let login = async |auth_time: Value| {
        let params = [("max_age", "300")];
        let (url, pending) = fake.client.start_login_with(&params).unwrap();
        assert_eq!(param(&url, "max_age"), "300");
        let (callback, nonce) = callback(&url);
        let mut claims = fake.claims(&nonce);
        claims["auth_time"] = auth_time;
        *fake.id_token.lock().unwrap() = sign(&claims);
        // It has to survive in the user's session as well.
        let pending = serde_json::to_string(&pending).unwrap();
        let pending: PendingLogin = serde_json::from_str(&pending).unwrap();
        let login = fake.client.finish_login::<Value>(pending, &callback).await;
        login.map(|_| ())
    };
    login(json!(now - 200)).await.unwrap();
    let error = login(json!(now - 400)).await.unwrap_err();
    assert_eq!(dayzero::Error::from(error).status, 401);
    // Missing, or in milliseconds.
    for auth_time in [Value::Null, json!(now * 1000)] {
        assert_eq!(
            token_error(login(auth_time).await),
            JwtError::InvalidClaim("auth_time".into())
        );
    }
    assert!(fake.client.start_login_with(&[("max_age", "5m")]).is_err());
}

/// With `max_age=0` the provider asks for a new sign-in. Whoever then takes some minutes to agree,
/// or for a second factor, must not be sent back to sign in once more, again and again.
#[tokio::test]
async fn a_sign_in_made_for_this_login_is_recent_enough() {
    let fake = fake().await;
    let now = jsonwebtoken::get_current_timestamp();
    let login = async |max_age: &str, started_ago: u64, signed_in_ago: u64| {
        let params = [("max_age", max_age)];
        let (url, pending) = fake.client.start_login_with(&params).unwrap();
        let mut pending = serde_json::to_value(&pending).unwrap();
        pending["started_at"] = (now - started_ago).into();
        let pending: PendingLogin = serde_json::from_value(pending).unwrap();
        let (callback, nonce) = callback(&url);
        let mut claims = fake.claims(&nonce);
        claims["auth_time"] = (now - signed_in_ago).into();
        *fake.id_token.lock().unwrap() = sign(&claims);
        let login = fake.client.finish_login::<Value>(pending, &callback).await;
        login.map(|_| ())
    };
    login("0", 300, 240).await.unwrap();
    for (max_age, started_ago, signed_in_ago) in [
        // Before this login, by more than clocks may differ.
        ("0", 300, 400),
        // For this login, but then the page was left open.
        ("0", 5000, 4900),
        ("60", 5000, 4900),
    ] {
        let result = login(max_age, started_ago, signed_in_ago).await;
        assert!(matches!(result, Err(OidcError::LoginTooOld)), "{result:?}");
    }
    login("6000", 5000, 4900).await.unwrap();
}

/// By then the provider has replaced the old refresh token, so whoever loses the new one has to
/// sign in again.
#[tokio::test]
async fn a_refresh_keeps_the_new_tokens_when_the_keys_cannot_be_fetched() {
    let id_token = Arc::new(Mutex::new(String::new()));
    let keys = Arc::new(Mutex::new(Reply::status(404)));
    let (its_id_token, its_keys) = (Arc::clone(&id_token), Arc::clone(&keys));
    let server = Server::start(move |request, _| match request.path() {
        "/token" => Reply::json(json!({
            "access_token": "at", "refresh_token": "new",
            "id_token": *its_id_token.lock().unwrap(),
        })),
        _ => its_keys.lock().unwrap().clone(),
    })
    .await;
    let now = jsonwebtoken::get_current_timestamp();
    let claims = json!({
        "iss": server.url, "aud": "app", "sub": "u", "iat": now, "exp": now + 300,
    });
    *id_token.lock().unwrap() = sign(&claims);
    let client = || OidcClient::new(metadata(&server.url), &config()).unwrap();

    for no_keys in [
        Reply::status(404),
        Reply::hang_up(),
        Reply::json(json!({ "keys": [] })),
    ] {
        *keys.lock().unwrap() = no_keys;
        let tokens = client().refresh("old", "u").await.unwrap();
        assert_eq!(tokens.refresh_token.as_deref(), Some("new"));
        assert_eq!(tokens.access_token, "at");
        // Nobody has checked it, so nobody may take it for checked.
        assert_eq!(tokens.id_token, None);
    }

    *keys.lock().unwrap() = Reply::json(jwks());
    let tokens = client().refresh("old", "u").await.unwrap();
    assert_eq!(tokens.id_token, Some(sign(&claims)));
    // An ID token that was checked and is wrong still stops everything.
    let error = client().refresh("old", "someone-else").await.unwrap_err();
    assert!(matches!(error, OidcError::WrongSubject), "{error:?}");
    let mut foreign = claims;
    foreign["aud"] = "another-app".into();
    *id_token.lock().unwrap() = sign(&foreign);
    let refused = client().refresh("old", "u").await.map(|_| ());
    assert_eq!(token_error(refused), JwtError::WrongAudience);
}

/// Anyone can make up a key ID, so the client asks for unknown ones only now and then. A provider
/// that changes its key in between must not cost its users their sign-in.
#[tokio::test]
async fn a_refresh_keeps_the_new_tokens_while_the_client_may_not_ask_for_a_new_key() {
    let fake = fake().await;
    let claims = fake.claims("");
    let made_up = sign_as("JWT", Some("made-up"), &claims);
    // Fetches the keys, and then asks once more for the unknown one.
    for _ in 0..2 {
        let refused = fake.client.verify_id_token::<Value>(&made_up, None).await;
        assert_eq!(token_error(refused.map(|_| ())), JwtError::UnknownKey);
    }
    *fake.id_token.lock().unwrap() = sign_as("JWT", Some("changed"), &claims);
    let tokens = fake.client.refresh("old", "u").await.unwrap();
    assert_eq!(tokens.access_token, "at");
    assert_eq!(tokens.id_token, None);
}

/// Without a key ID, a changed key looks like a wrong signature. The client may not ask for the new
/// one while it pauses, so it cannot tell, and must neither accept the ID token nor lose the rest.
#[tokio::test]
async fn a_refresh_keeps_the_new_tokens_when_an_id_token_without_a_key_id_fits_no_key() {
    let fake = fake().await;
    let claims = fake.claims("");
    let tampered = |token: String| format!("{}AAAA", &token[..token.len() - 4]);
    let made_up = tampered(sign_as("JWT", None, &claims));
    let refused = fake.client.verify_id_token::<Value>(&made_up, None).await;
    assert_eq!(token_error(refused.map(|_| ())), JwtError::BadSignature);

    let key = EncodingKey::from_ec_pem(P256.as_bytes()).unwrap();
    let of_another_type = encode(&Header::new(Algorithm::ES256), &claims, &key).unwrap();
    // One that may ask finds the old key again, for example because the new one takes a while to
    // reach every copy of the provider.
    let may_ask = OidcClient::new(metadata(&fake.server.url), &config()).unwrap();
    for (client, changed) in [
        (&fake.client, &made_up),
        (&fake.client, &of_another_type),
        (&may_ask, &made_up),
    ] {
        *fake.id_token.lock().unwrap() = changed.clone();
        let tokens = client.refresh("old", "u").await.unwrap();
        assert_eq!(tokens.access_token, "at");
        assert_eq!(tokens.id_token, None, "nobody could check it");
        let accepted = client.verify_id_token::<Value>(changed, None).await;
        assert!(accepted.is_err());
    }
    let genuine = sign_as("JWT", None, &claims);
    *fake.id_token.lock().unwrap() = genuine.clone();
    let tokens = fake.client.refresh("old", "u").await.unwrap();
    assert_eq!(tokens.id_token, Some(genuine));

    // Here the key is known, so the token is known to be wrong.
    let mut expired = claims.clone();
    expired["exp"] = 1.into();
    for (wrong, expected) in [
        (tampered(sign(&claims)), JwtError::BadSignature),
        (sign_as("JWT", None, &expired), JwtError::Expired),
    ] {
        *fake.id_token.lock().unwrap() = wrong;
        let refused = fake.client.refresh("old", "u").await.map(|_| ());
        assert_eq!(token_error(refused), expected);
    }
}

/// An expected nonce that is empty must not match a token that has none.
#[tokio::test]
async fn a_missing_nonce_never_matches() {
    let fake = fake().await;
    let mut claims = fake.claims("");
    claims.as_object_mut().unwrap().remove("nonce");
    let result = fake
        .client
        .verify_id_token::<Value>(&sign(&claims), Some(""))
        .await;
    assert!(matches!(result, Err(OidcError::WrongNonce)));
}

#[tokio::test]
async fn discovery_accepts_only_the_exact_issuer_and_safe_endpoints() {
    let connect = async |change: fn(&mut Value)| {
        let slot: Arc<Mutex<Value>> = Arc::default();
        let document = Arc::clone(&slot);
        let server = Server::start(move |_, _| Reply::json(document.lock().unwrap().clone())).await;
        let url = &server.url;
        let mut document = json!({
            "issuer": url,
            "authorization_endpoint": format!("{url}/a"),
            "token_endpoint": format!("{url}/t"),
            "jwks_uri": format!("{url}/j"),
        });
        change(&mut document);
        *slot.lock().unwrap() = document;
        let config = OidcConfig {
            issuer: url.clone(),
            ..config()
        };
        OidcClient::connect(&config).await.map(|_| ())
    };
    connect(|_| ()).await.unwrap();
    for change in [
        (|d| d["issuer"] = "https://accounts.google.com".into()) as fn(&mut Value),
        |d| d["issuer"] = format!("{}/", d["issuer"].as_str().unwrap()).into(),
        |d| d["token_endpoint"] = "http://collector.test/t".into(),
        |d| d["jwks_uri"] = "file:///etc/passwd".into(),
    ] {
        let result = connect(change).await;
        assert!(
            matches!(result, Err(OidcError::InvalidMetadata(_))),
            "{result:?}"
        );
    }
    let insecure = OidcConfig {
        issuer: "http://id.example.test".into(),
        ..config()
    };
    let error = OidcClient::connect(&insecure).await.unwrap_err();
    assert!(error.to_string().starts_with("issuer:"), "{error}");
}

#[tokio::test]
async fn an_outage_is_temporary_and_does_not_repeat_the_code() {
    let server = Server::start(|_, _| Reply::status(503)).await;
    let client = OidcClient::new(metadata(&server.url), &config()).unwrap();
    let (url, pending) = client.start_login().unwrap();
    let error = client
        .finish_login::<Value>(pending, &callback(&url).0)
        .await
        .unwrap_err();
    assert!(error.is_temporary());
    assert_eq!(
        server.count(),
        1,
        "a code works once, so the request must not be retried"
    );
}

#[test]
fn google_needs_no_discovery_and_settings_are_checked() {
    let google = OidcClient::new(ProviderMetadata::google(), &config()).unwrap();
    let (url, _) = google.start_login().unwrap();
    assert!(url.starts_with("https://accounts.google.com/o/oauth2/v2/auth?"));
    assert_eq!(google.provider().other_issuers, ["accounts.google.com"]);

    for (setting, change) in [
        (
            "client_id",
            (|c| c.client_id.clear()) as fn(&mut OidcConfig),
        ),
        ("redirect_uri", |c| c.redirect_uri = "/callback".into()),
        // The code and state would cross the network unencrypted.
        ("redirect_uri", |c| {
            c.redirect_uri = "http://app.example.com/callback".into()
        }),
        ("redirect_uri", |c| c.redirect_uri.push_str("#top")),
        ("scopes", |c| c.scopes = "email openid2".into()),
    ] {
        let mut config = config();
        change(&mut config);
        let error = OidcClient::new(ProviderMetadata::google(), &config).unwrap_err();
        assert!(error.to_string().starts_with(setting), "{error}");
    }
}

#[tokio::test]
async fn debug_output_hides_secrets() {
    let fake = fake().await;
    let (url, pending) = fake.client.start_login().unwrap();
    let stored = serde_json::to_value(&pending).unwrap();
    let (callback, _) = callback(&url);
    let text = format!("{:?} {pending:?} {callback:?} {:?}", fake.client, config());
    assert!(!text.contains("\"secret\""), "{text}");
    for name in ["state", "nonce", "pkce_verifier"] {
        assert!(!text.contains(stored[name].as_str().unwrap()), "{name}");
    }
}

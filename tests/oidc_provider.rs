//! The provider's own rules, without a network in between.
#![cfg(feature = "oidc")]

#[path = "support/auth/idp.rs"]
mod idp;
#[path = "support/http/mod.rs"]
mod server;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use dayzero::auth::oidc::{
    AuthorizeError, AuthorizeParams, AuthorizeRequest, BoxError, ClientStore, Denial, Grant,
    GrantStore, InMemoryGrants, OAuthError, Provider, ProviderConfig, ProviderError,
    RegisteredClient, SignedInUser, TokenRequest, TokenResponse, TokenSigner,
};
use dayzero::auth::{JwtKey, JwtKeys};
use idp::{CALLBACK, SECRET, claims_of, clients, key, query, user};
use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};

const ISSUER: &str = "https://id.test";
const VERIFIER: &str = "a-verifier-that-is-long-enough-for-rfc-7636-x";

fn config() -> ProviderConfig {
    ProviderConfig {
        issuer: ISSUER.into(),
        ..Default::default()
    }
}

fn provider() -> Provider {
    Provider::new(&config(), JwtKeys::new(key("k")), clients()).unwrap()
}

fn params() -> AuthorizeParams {
    AuthorizeParams {
        response_type: Some("code".into()),
        client_id: Some("shop".into()),
        redirect_uri: Some(CALLBACK.into()),
        scope: Some("openid email offline_access".into()),
        state: Some("s t&a=te".into()),
        nonce: Some("n".into()),
        code_challenge: Some(URL_SAFE_NO_PAD.encode(Sha256::digest(VERIFIER))),
        code_challenge_method: Some("S256".into()),
        ..Default::default()
    }
}

/// Sign `user()` in and return the token request that redeems the code.
async fn code_request(provider: &Provider) -> TokenRequest {
    let request = provider.authorize(&params()).await.unwrap();
    let url = provider.approve(&request, user()).await.unwrap();
    let answer: HashMap<String, String> = query(&url);
    TokenRequest {
        grant_type: Some("authorization_code".into()),
        code: Some(answer["code"].clone()),
        redirect_uri: Some(CALLBACK.into()),
        code_verifier: Some(VERIFIER.into()),
        ..shop()
    }
}

fn shop() -> TokenRequest {
    TokenRequest {
        client_id: Some("shop".into()),
        client_secret: Some(SECRET.into()),
        ..Default::default()
    }
}

fn mobile() -> TokenRequest {
    TokenRequest {
        client_id: Some("mobile".into()),
        ..Default::default()
    }
}

fn refresh_request(client: TokenRequest, tokens: &TokenResponse) -> TokenRequest {
    TokenRequest {
        grant_type: Some("refresh_token".into()),
        refresh_token: tokens.refresh_token.clone(),
        ..client
    }
}

async fn sign_in(provider: &Provider) -> TokenResponse {
    let request = code_request(provider).await;
    provider.token(&request, None).await.unwrap()
}

fn error_of<T: std::fmt::Debug>(result: Result<T, OAuthError>) -> (&'static str, u16) {
    let error = result.unwrap_err();
    (error.error, error.status)
}

const INVALID_GRANT: (&str, u16) = ("invalid_grant", 400);

#[tokio::test]
async fn an_untrusted_client_or_redirect_uri_never_causes_a_redirect() {
    let provider = provider();
    let refused = async |change: &dyn Fn(&mut AuthorizeParams)| {
        let mut params = params();
        change(&mut params);
        let result = provider.authorize(&params).await;
        assert!(
            matches!(&result, Err(AuthorizeError::Show(e)) if e.status == 400),
            "{result:?}"
        );
    };
    refused(&|p| p.client_id = Some("unknown".into())).await;
    refused(&|p| p.client_id = Some("SHOP".into())).await;
    refused(&|p| p.client_id = None).await;
    refused(&|p| p.redirect_uri = None).await;
    // The registered URI belongs to another client.
    refused(&|p| p.client_id = Some("mobile".into())).await;
    for uri in [
        "https://evil.test/callback",
        "http://localhost:3000/callback",
        "http://localhost:3000/callback?tenant=1&x=1",
        "http://localhost:3000/callback?tenant=1#f",
        "http://localhost:3000/callback/?tenant=1",
        "http://localhost:3000/Callback?tenant=1",
        "http://localhost:3000/a/../callback?tenant=1",
        "http://localhost:3000@evil.test/callback?tenant=1",
    ] {
        refused(&|p| p.redirect_uri = Some(uri.into())).await;
    }
}

#[tokio::test]
async fn other_mistakes_are_reported_to_the_client_by_redirect() {
    let provider = provider();
    let set = |text: &str| Some(text.to_owned());
    type Change<'a> = &'a dyn Fn(&mut AuthorizeParams);
    let cases: [(Change, &str); 14] = [
        (&|p| p.response_type = None, "invalid_request"),
        (
            &|p| p.response_type = set("token"),
            "unsupported_response_type",
        ),
        (
            &|p| p.response_type = set("code id_token"),
            "unsupported_response_type",
        ),
        (&|p| p.response_mode = set("fragment"), "invalid_request"),
        (&|p| p.code_challenge = None, "invalid_request"),
        (&|p| p.code_challenge = set("short"), "invalid_request"),
        (
            &|p| p.code_challenge_method = set("plain"),
            "invalid_request",
        ),
        (&|p| p.code_challenge_method = None, "invalid_request"),
        (&|p| p.scope = None, "invalid_scope"),
        (&|p| p.scope = set("email"), "invalid_scope"),
        (&|p| p.prompt = set("none login"), "invalid_request"),
        (&|p| p.max_age = set("-1"), "invalid_request"),
        (&|p| p.request = set("jwt"), "request_not_supported"),
        (
            &|p| p.request_uri = set("https://x.test"),
            "request_uri_not_supported",
        ),
    ];
    for (change, expected) in cases {
        let mut params = params();
        change(&mut params);
        let Err(AuthorizeError::Redirect(url)) = provider.authorize(&params).await else {
            panic!("{expected} was not a redirect");
        };
        assert!(
            url.starts_with("http://localhost:3000/callback?tenant=1&"),
            "{url}"
        );
        let answer: HashMap<String, String> = query(&url);
        assert_eq!(answer["error"], expected);
        assert_eq!(answer["state"], "s t&a=te");
        assert_eq!(answer["iss"], ISSUER);
        assert!(!answer.contains_key("code"));
    }
}

#[tokio::test]
async fn scopes_are_narrowed_to_the_registration_and_reported() {
    let provider = provider();
    let mut params = params();
    params.scope = Some("openid admin email openid".into());
    let request = provider.authorize(&params).await.unwrap();
    assert_eq!(request.scopes, ["openid", "email"]);
}

/// The request may have been in a cookie while the user signed in.
#[tokio::test]
async fn a_request_changed_before_approval_is_refused() {
    let provider = provider();
    let good = provider.authorize(&params()).await.unwrap();
    let stored = serde_json::to_value(&good).unwrap();
    for (name, value) in [
        ("client_id", json!("mobile")),
        ("redirect_uri", json!("https://evil.test")),
        ("scopes", json!(["openid", "admin"])),
        ("scopes", json!([])),
        ("code_challenge", json!("")),
    ] {
        let mut changed = stored.clone();
        changed[name] = value;
        let request = serde_json::from_value(changed).unwrap();
        let result = provider.approve(&request, user()).await;
        assert!(
            matches!(result, Err(ProviderError::InvalidRequest)),
            "{name}: {result:?}"
        );
    }
    let mut elsewhere = stored;
    elsewhere["redirect_uri"] = "https://evil.test".into();
    let request = serde_json::from_value(elsewhere).unwrap();
    assert!(provider.deny(&request, Denial::AccessDenied).await.is_err());

    let url = provider.deny(&good, Denial::LoginRequired).await.unwrap();
    let answer: HashMap<String, String> = query(&url);
    assert_eq!(
        (answer["error"].as_str(), answer["iss"].as_str()),
        ("login_required", ISSUER)
    );
}

#[tokio::test]
async fn an_app_cannot_set_protocol_claims_or_an_unusable_subject() {
    let provider = provider();
    let request = provider.authorize(&params()).await.unwrap();
    for name in [
        "iss",
        "sub",
        "aud",
        "exp",
        "iat",
        "nbf",
        "jti",
        "nonce",
        "auth_time",
        "azp",
        "at_hash",
        "c_hash",
        "sid",
    ] {
        let user = SignedInUser::new("u")
            .with_claims(&json!({ name: "x" }))
            .unwrap();
        let result = provider.approve(&request, user).await;
        assert!(matches!(result, Err(ProviderError::ReservedClaim(claim)) if claim == name));
    }
    for subject in [String::new(), "é".into(), "x".repeat(256)] {
        let result = provider.approve(&request, SignedInUser::new(subject)).await;
        assert!(matches!(result, Err(ProviderError::InvalidUser(_))));
    }
    assert!(SignedInUser::new("u").with_claims(&"text").is_err());
}

#[tokio::test]
async fn max_age_is_enforced_and_auth_time_reaches_the_id_token() {
    let provider = provider();
    let mut params = params();
    params.max_age = Some("60".into());
    let request = provider.authorize(&params).await.unwrap();
    let now = jsonwebtoken::get_current_timestamp();
    let result = provider.approve(&request, user()).await;
    assert!(matches!(result, Err(ProviderError::InvalidUser(_))));
    let result = provider
        .approve(&request, user().signed_in_at(now - 90))
        .await;
    assert!(matches!(result, Err(ProviderError::LoginTooOld)));
    // Milliseconds by mistake: a time in the future would satisfy every `max_age`.
    let result = provider
        .approve(&request, user().signed_in_at((now - 90) * 1000))
        .await;
    assert!(matches!(result, Err(ProviderError::InvalidUser(_))));

    let url = provider
        .approve(&request, user().signed_in_at(now - 30))
        .await
        .unwrap();
    let answer: HashMap<String, String> = query(&url);
    let redeem = TokenRequest {
        code: Some(answer["code"].clone()),
        ..code_request(&provider).await
    };
    let tokens = provider.token(&redeem, None).await.unwrap();
    let claims = claims_of(&tokens.id_token.unwrap());
    assert_eq!(claims["auth_time"], now - 30);
    assert_eq!(claims["nonce"], "n");
}

/// `max_age=0` asks for a new sign-in (OpenID Connect Core, 3.1.2.1), not for one in the same second.
/// Otherwise whoever reads the consent page has to sign in again, without end.
#[tokio::test]
async fn a_sign_in_made_for_the_request_is_recent_enough() {
    let provider = provider();
    let mut params = params();
    params.max_age = Some("0".into());
    let now = jsonwebtoken::get_current_timestamp;
    let too_old = |result: Result<String, ProviderError>| {
        assert!(
            matches!(result, Err(ProviderError::LoginTooOld)),
            "{result:?}"
        );
    };

    let request = provider.authorize(&params).await.unwrap();
    // A session from before.
    let session = user().signed_in_at(now() - 5);
    too_old(provider.approve(&request, session).await);
    let new_sign_in = user().signed_in_at(now());
    tokio::time::sleep(Duration::from_millis(1100)).await;
    provider.approve(&request, new_sign_in).await.unwrap();

    // The page was left open, and somebody else may sit there now.
    let began = |max_age: u64, ago: u64| {
        let mut stored = serde_json::to_value(&request).unwrap();
        stored["max_age"] = max_age.into();
        stored["began_at"] = (now() - ago).into();
        serde_json::from_value::<AuthorizeRequest>(stored).unwrap()
    };
    let long_ago = began(0, 5000);
    let forgotten = user().signed_in_at(now() - 4900);
    too_old(provider.approve(&long_ago, forgotten.clone()).await);
    // One more sign-in is enough, even for this request.
    let again = user().signed_in_at(now() - 30);
    provider.approve(&long_ago, again).await.unwrap();
    // The ten minutes are no limit for a client that asks for less.
    let lenient = began(6000, 5000);
    provider.approve(&lenient, forgotten).await.unwrap();
}

/// The time is taken by the provider, so nothing that comes through the browser can move it.
#[tokio::test]
async fn the_client_cannot_say_when_its_request_began() {
    let provider = provider();
    let mut fields = json!({});
    for (name, value) in [
        ("response_type", "code"),
        ("client_id", "shop"),
        ("redirect_uri", CALLBACK),
        ("scope", "openid"),
        ("code_challenge_method", "S256"),
        ("max_age", "0"),
        ("began_at", "0"),
    ] {
        fields[name] = value.into();
    }
    fields["code_challenge"] = params().code_challenge.into();
    let sent: AuthorizeParams = serde_json::from_value(fields).unwrap();
    let request = provider.authorize(&sent).await.unwrap();
    let session = user().signed_in_at(jsonwebtoken::get_current_timestamp() - 5);
    let result = provider.approve(&request, session).await;
    assert!(
        matches!(result, Err(ProviderError::LoginTooOld)),
        "{result:?}"
    );
}

#[tokio::test]
async fn a_code_is_bound_to_its_client_redirect_uri_and_verifier() {
    let provider = provider();
    // Another client gets nothing, and the rightful one can still go on.
    let request = code_request(&provider).await;
    let stolen = TokenRequest {
        client_id: Some("mobile".into()),
        client_secret: None,
        ..request.clone()
    };
    assert_eq!(error_of(provider.token(&stolen, None).await), INVALID_GRANT);
    provider.token(&request, None).await.unwrap();

    let wrong: [fn(&mut TokenRequest); 3] = [
        |r| r.redirect_uri = Some("http://localhost:3000/callback".into()),
        |r| r.code_verifier = Some(VERIFIER.to_uppercase()),
        // The challenge travels through the browser and must not work as the verifier.
        |r| r.code_verifier = params().code_challenge,
    ];
    for change in wrong {
        let request = code_request(&provider).await;
        let mut changed = request.clone();
        change(&mut changed);
        assert_eq!(
            error_of(provider.token(&changed, None).await),
            INVALID_GRANT
        );
        // There is no second guess.
        assert_eq!(
            error_of(provider.token(&request, None).await),
            INVALID_GRANT
        );
    }
    let missing: [fn(&mut TokenRequest); 3] = [
        |r| r.code = None,
        |r| r.redirect_uri = None,
        |r| r.code_verifier = None,
    ];
    for change in missing {
        let mut request = code_request(&provider).await;
        change(&mut request);
        assert_eq!(
            error_of(provider.token(&request, None).await),
            ("invalid_request", 400)
        );
    }
}

/// Times are whole seconds, so one second can be over at once. Nothing here may have to live
/// through it: the refresh token comes from a provider whose codes last.
#[tokio::test]
async fn codes_and_refresh_tokens_expire() {
    let start =
        |config: &ProviderConfig| Provider::new(config, JwtKeys::new(key("k")), clients()).unwrap();
    let short_codes = start(&ProviderConfig {
        code_ttl_secs: 1,
        ..config()
    });
    let short_refresh_tokens = start(&ProviderConfig {
        refresh_ttl_secs: 1,
        ..config()
    });
    let request = code_request(&short_codes).await;
    let tokens = sign_in(&short_refresh_tokens).await;
    tokio::time::sleep(Duration::from_millis(2100)).await;
    assert_eq!(
        error_of(short_codes.token(&request, None).await),
        INVALID_GRANT
    );
    let refresh = refresh_request(shop(), &tokens);
    assert_eq!(
        error_of(short_refresh_tokens.token(&refresh, None).await),
        INVALID_GRANT
    );
}

#[tokio::test]
async fn using_a_refresh_token_twice_ends_the_session() {
    let provider = provider();
    let first = sign_in(&provider).await;
    let bystander = sign_in(&provider).await;
    let old = refresh_request(shop(), &first);
    let second = provider.token(&old, None).await.unwrap();
    assert!(provider.userinfo(&second.access_token).await.is_ok());

    // A thief, or the victim after a thief, shows the old token.
    assert_eq!(error_of(provider.token(&old, None).await), INVALID_GRANT);
    let newest = refresh_request(shop(), &second);
    assert_eq!(error_of(provider.token(&newest, None).await), INVALID_GRANT);
    let revoked = error_of(provider.userinfo(&second.access_token).await);
    assert_eq!(revoked, ("invalid_token", 401));

    // The same user's other session goes on.
    let other = refresh_request(shop(), &bystander);
    provider.token(&other, None).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_refreshes_leave_no_usable_token() {
    let provider = provider();
    for _ in 0..20 {
        let request = refresh_request(shop(), &sign_in(&provider).await);
        let attempts = (0..8).map(|_| {
            let (provider, request) = (provider.clone(), request.clone());
            tokio::spawn(async move { provider.token(&request, None).await })
        });
        let results = futures::future::join_all(attempts).await;
        let winners: Vec<_> = results
            .into_iter()
            .filter_map(|r| r.unwrap().ok())
            .collect();
        assert!(winners.len() <= 1);
        // Even if the winner saved its new token after the reuse was noticed.
        for winner in winners {
            let next = refresh_request(shop(), &winner);
            assert_eq!(error_of(provider.token(&next, None).await), INVALID_GRANT);
        }
    }
}

#[tokio::test]
async fn a_refresh_token_is_bound_to_its_client_and_scopes() {
    let provider = provider();
    let request = refresh_request(shop(), &sign_in(&provider).await);
    let stolen = refresh_request(mobile(), &sign_in(&provider).await);
    assert_eq!(error_of(provider.token(&stolen, None).await), INVALID_GRANT);

    // Asking for more is refused without using up the token.
    let wider = TokenRequest {
        scope: Some("openid reports:read".into()),
        ..request.clone()
    };
    assert_eq!(
        error_of(provider.token(&wider, None).await),
        ("invalid_scope", 400)
    );
    let narrower = TokenRequest {
        scope: Some("openid".into()),
        ..request
    };
    let tokens = provider.token(&narrower, None).await.unwrap();
    assert_eq!(tokens.scope, "openid");
    let info = provider.userinfo(&tokens.access_token).await.unwrap();
    assert!(!info.contains_key("email"));
    let id = claims_of(tokens.id_token.as_ref().unwrap());
    assert!(id.get("nonce").is_none());
    // The next refresh may ask for the whole original grant again.
    let next = refresh_request(shop(), &tokens);
    let tokens = provider.token(&next, None).await.unwrap();
    assert_eq!(tokens.scope, "openid email offline_access");

    // A code is not a refresh token.
    let code = code_request(&provider).await.code;
    let confused = TokenRequest {
        refresh_token: code,
        ..next
    };
    assert_eq!(
        error_of(provider.token(&confused, None).await),
        INVALID_GRANT
    );
}

#[tokio::test]
async fn no_refresh_token_without_offline_access() {
    let provider = provider();
    let mut params = params();
    params.scope = Some("openid".into());
    let request = provider.authorize(&params).await.unwrap();
    let url = provider.approve(&request, user()).await.unwrap();
    let answer: HashMap<String, String> = query(&url);
    let redeem = TokenRequest {
        code: Some(answer["code"].clone()),
        ..code_request(&provider).await
    };
    let tokens = provider.token(&redeem, None).await.unwrap();
    assert!(tokens.refresh_token.is_none());
    let body = serde_json::to_value(&tokens).unwrap();
    assert!(body.get("refresh_token").is_none(), "absent, not null");
    assert_eq!(body["token_type"], "Bearer");
}

fn basic(id: &str, secret: &str) -> String {
    let encode =
        |text: &str| -> String { url::form_urlencoded::byte_serialize(text.as_bytes()).collect() };
    let pair = format!("{}:{}", encode(id), encode(secret));
    format!("Basic {}", STANDARD.encode(pair))
}

#[tokio::test]
async fn clients_must_authenticate_in_exactly_one_way() {
    let provider = provider();
    let request = |client: TokenRequest| TokenRequest {
        grant_type: Some("client_credentials".into()),
        ..client
    };
    let ask = async |client: TokenRequest, header: Option<String>| {
        provider.token(&request(client), header.as_deref()).await
    };
    let nothing = TokenRequest::default;
    ask(shop(), None).await.unwrap();
    ask(nothing(), Some(basic("shop", SECRET))).await.unwrap();

    let id_only = TokenRequest {
        client_secret: None,
        ..shop()
    };
    let wrong = TokenRequest {
        client_secret: Some("wrong".into()),
        ..shop()
    };
    let unknown = TokenRequest {
        client_id: Some("nobody".into()),
        ..shop()
    };
    let public_with_secret = TokenRequest {
        client_secret: Some(SECRET.into()),
        ..mobile()
    };
    for (client, header) in [
        (nothing(), None),
        (id_only.clone(), None),
        (wrong, None),
        (unknown, None),
        (public_with_secret, None),
        (nothing(), Some(basic("shop", "wrong"))),
        (nothing(), Some("Basic !!!".into())),
        (nothing(), Some("Bearer abc".into())),
        // A broken header is not skipped in favour of a good body.
        (shop(), Some("Basic !!!".into())),
    ] {
        let error = ask(client, header).await.unwrap_err();
        assert_eq!((error.error, error.status), ("invalid_client", 401));
        assert!(error.www_authenticate.unwrap().starts_with("Basic"));
    }
    for client in [shop(), mobile()] {
        let both = ask(client, Some(basic("shop", SECRET))).await;
        assert_eq!(error_of(both), ("invalid_request", 400));
    }
    ask(id_only, Some(basic("shop", SECRET))).await.unwrap();

    for (grant_type, code) in [
        (None, "invalid_request"),
        (Some("password"), "unsupported_grant_type"),
    ] {
        let request = TokenRequest {
            grant_type: grant_type.map(Into::into),
            ..shop()
        };
        assert_eq!(error_of(provider.token(&request, None).await), (code, 400));
    }
}

/// Many clients leave out the form encoding, such as `curl -u id:secret`.
#[tokio::test]
async fn a_secret_in_the_header_can_be_encoded_or_not() {
    let secrets = [
        "Hx4dHBsaGRgXFhUUExIREA8+DQwLCgkIBwYFBAMCAQA=",
        "a 100%25 random + secret & more = 32 characters",
    ];
    let client = |secret: &str| {
        let client = RegisteredClient::confidential("svc", secret).unwrap();
        client.with_client_credentials().with_scopes(["orders"])
    };
    let request = TokenRequest {
        grant_type: Some("client_credentials".into()),
        ..Default::default()
    };
    let bare = |id: &str, secret: &str| {
        let pair = STANDARD.encode(format!("{id}:{secret}"));
        format!("Basic {pair}")
    };
    for secret in secrets {
        let clients = vec![client(secret), RegisteredClient::public("app")];
        let provider = Provider::new(&config(), JwtKeys::new(key("k")), clients).unwrap();
        let ask = async |header: String| provider.token(&request, Some(&header)).await;
        for header in [basic("svc", secret), bare("svc", secret)] {
            assert_eq!(ask(header).await.unwrap().scope, "orders", "{secret}");
        }
        let wrong = secret.replace('+', "-");
        for header in [
            basic("svc", &wrong),
            bare("svc", &wrong),
            bare("svc", ""),
            bare("app", secret),
        ] {
            assert_eq!(error_of(ask(header).await), ("invalid_client", 401));
        }
        // An empty secret is none, as in the body. The public client is known, but may not do this.
        let public = ask(bare("app", "")).await;
        assert_eq!(error_of(public), ("unauthorized_client", 400));
    }
}

#[tokio::test]
async fn client_credentials_give_a_token_that_is_not_about_a_user() {
    let provider = provider();
    let ask = async |client: TokenRequest, scope: Option<&str>| {
        let request = TokenRequest {
            grant_type: Some("client_credentials".into()),
            scope: scope.map(Into::into),
            ..client
        };
        provider.token(&request, None).await
    };
    for scope in [None, Some("reports:read")] {
        let tokens = ask(shop(), scope).await.unwrap();
        assert_eq!(tokens.scope, "reports:read");
        assert!(tokens.id_token.is_none() && tokens.refresh_token.is_none());
        let claims = claims_of(&tokens.access_token);
        assert_eq!(claims["sub"], "shop");
        let refused = error_of(provider.userinfo(&tokens.access_token).await);
        assert_eq!(refused, ("insufficient_scope", 403));
    }
    for scope in [
        "openid",
        "offline_access",
        "email",
        "admin",
        "reports:read admin",
    ] {
        assert_eq!(
            error_of(ask(shop(), Some(scope)).await),
            ("invalid_scope", 400)
        );
    }
    assert_eq!(
        error_of(ask(mobile(), None).await),
        ("unauthorized_client", 400)
    );
}

#[tokio::test]
async fn userinfo_accepts_only_live_access_tokens_from_this_provider() {
    let keys = JwtKeys::new(key("k"));
    let provider = Provider::new(&config(), keys.clone(), clients()).unwrap();
    let tokens = sign_in(&provider).await;
    let info = provider.userinfo(&tokens.access_token).await.unwrap();
    assert_eq!(info["sub"], "user-42");

    let other_issuer = ProviderConfig {
        issuer: "https://other.test".into(),
        ..config()
    };
    // Same signing key, so only the claims tell them apart.
    let elsewhere = Provider::new(&other_issuer, keys, clients()).unwrap();
    let foreign = sign_in(&elsewhere).await.access_token;
    for token in ["", "x", tokens.id_token.as_ref().unwrap(), &foreign] {
        let error = provider.userinfo(token).await.unwrap_err();
        assert_eq!((error.error, error.status), ("invalid_token", 401));
        assert!(error.www_authenticate.unwrap().starts_with("Bearer"));
    }
}

#[tokio::test]
async fn a_client_secret_can_be_changed_without_an_outage() {
    let new = "another secret that is long enough";
    let client = RegisteredClient::confidential("svc", SECRET)
        .unwrap()
        .with_secret(new)
        .unwrap()
        .with_client_credentials();
    let stored = serde_json::to_string(&client).unwrap();
    assert!(!stored.contains(SECRET) && !stored.contains(new));
    let client: RegisteredClient = serde_json::from_str(&stored).unwrap();
    let provider = Provider::new(&config(), JwtKeys::new(key("k")), vec![client]).unwrap();
    for secret in [SECRET, new] {
        let request = TokenRequest {
            grant_type: Some("client_credentials".into()),
            client_id: Some("svc".into()),
            client_secret: Some(secret.into()),
            ..Default::default()
        };
        provider.token(&request, None).await.unwrap();
    }
}

#[test]
fn unsafe_registrations_and_settings_are_refused() {
    assert!(RegisteredClient::confidential("c", "short").is_err());
    assert!(RegisteredClient::public("c").with_secret(SECRET).is_err());
    for uri in [
        "http://example.com/callback",
        "https://example.com/callback#f",
        "javascript:alert(1)",
        "data:text/html,x",
        "myapp:/callback",
        "/callback",
    ] {
        let result = RegisteredClient::public("c").with_redirect_uri(uri);
        assert!(result.is_err(), "{uri}");
    }

    let secret = JwtKey::from_secret("k", &[7; 32]).unwrap();
    let error = Provider::new(&config(), JwtKeys::new(secret), clients()).unwrap_err();
    assert!(error.to_string().starts_with("signer:"), "{error}");
    type Change = fn(&mut ProviderConfig);
    let cases: [(&str, Change); 7] = [
        ("issuer", |c| c.issuer.clear()),
        ("issuer", |c| c.issuer = "http://id.example.com".into()),
        ("issuer", |c| c.issuer = "https://id.test/".into()),
        ("issuer", |c| c.issuer = "https://id.test?a=b".into()),
        ("code_ttl_secs", |c| c.code_ttl_secs = 601),
        ("access_ttl_secs", |c| c.access_ttl_secs = 0),
        ("refresh_ttl_secs", |c| c.refresh_ttl_secs = u64::MAX),
    ];
    for (setting, change) in cases {
        let mut config = config();
        change(&mut config);
        let error = Provider::new(&config, JwtKeys::new(key("k")), clients()).unwrap_err();
        assert!(error.to_string().starts_with(setting), "{error}");
    }
}

#[tokio::test]
async fn both_documents_describe_what_the_provider_does() {
    let keys = JwtKeys::new(key("new")).with_previous(key("old")).unwrap();
    let provider = Provider::new(&config(), keys, clients()).unwrap();
    let document = provider.discovery();
    assert_eq!(document["issuer"], ISSUER);
    assert_eq!(document["token_endpoint"], "https://id.test/token");
    assert_eq!(
        document["id_token_signing_alg_values_supported"],
        json!(["ES256"])
    );
    assert_eq!(
        document["code_challenge_methods_supported"],
        json!(["S256"])
    );
    // The default is true, so leaving it out would be a false promise.
    assert_eq!(document["request_uri_parameter_supported"], false);

    let jwks = provider.jwks();
    let ids: Vec<_> = jwks["keys"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| &k["kid"])
        .collect();
    assert_eq!(ids, ["new", "old"]);
    assert!(!jwks.to_string().contains("\"d\""));
    let token = sign_in(&provider).await.id_token.unwrap();
    let header = jsonwebtoken::decode_header(&token).unwrap();
    assert_eq!(header.kid.as_deref(), Some("new"));
}

/// Stands in for a KMS: knows the public key and signs elsewhere.
struct Kms {
    public: JwtKey,
    asked: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl TokenSigner for Kms {
    fn keys(&self) -> Vec<JwtKey> {
        vec![self.public.clone()]
    }

    async fn sign(&self, key_id: &str, message: &[u8]) -> Result<Vec<u8>, BoxError> {
        self.asked.lock().unwrap().push(key_id.into());
        let pem = include_str!("support/auth/ed25519.pem");
        let key = jsonwebtoken::EncodingKey::from_ed_pem(pem.as_bytes())?;
        let algorithm = jsonwebtoken::Algorithm::EdDSA;
        let signature = jsonwebtoken::crypto::sign(message, &key, algorithm)?;
        Ok(URL_SAFE_NO_PAD.decode(signature)?)
    }
}

/// Stands in for Redis: everything is text, and `mark` is one step.
#[derive(Clone, Default)]
struct TextStore(Arc<Mutex<Map<String, Value>>>);

#[async_trait]
impl GrantStore for TextStore {
    async fn save(&self, key: &str, grant: &Grant, _: Duration) -> Result<(), BoxError> {
        let text = serde_json::to_string(grant)?;
        self.0.lock().unwrap().insert(key.into(), text.into());
        Ok(())
    }

    async fn load(&self, key: &str) -> Result<Option<Grant>, BoxError> {
        let state = self.0.lock().unwrap();
        let text = state.get(key).and_then(Value::as_str);
        Ok(text.map(serde_json::from_str).transpose()?)
    }

    async fn mark(&self, key: &str, _: Duration) -> Result<bool, BoxError> {
        let before = self
            .0
            .lock()
            .unwrap()
            .insert(format!("mark:{key}"), true.into());
        Ok(before.is_none())
    }

    async fn is_marked(&self, key: &str) -> Result<bool, BoxError> {
        Ok(self.0.lock().unwrap().contains_key(&format!("mark:{key}")))
    }
}

#[tokio::test]
async fn an_apps_own_signer_and_store_work_and_the_store_holds_no_tokens() {
    let pem = include_str!("support/auth/ed25519.pub.pem");
    let asked = Arc::default();
    let signer = Kms {
        public: JwtKey::from_public_pem("projects/x/keys/1", pem).unwrap(),
        asked: Arc::clone(&asked),
    };
    let store = TextStore::default();
    let provider = Provider::new(&config(), signer, clients())
        .unwrap()
        .with_grant_store(store.clone());

    let request = code_request(&provider).await;
    let tokens = provider.token(&request, None).await.unwrap();
    provider.userinfo(&tokens.access_token).await.unwrap();
    assert_eq!(*asked.lock().unwrap(), ["projects/x/keys/1"; 2]);
    assert_eq!(
        error_of(provider.token(&request, None).await),
        INVALID_GRANT
    );
    let refresh = refresh_request(shop(), &tokens);
    assert_eq!(
        error_of(provider.token(&refresh, None).await),
        INVALID_GRANT
    );

    let content = Value::Object(store.0.lock().unwrap().clone()).to_string();
    for secret in [
        &request.code,
        &tokens.refresh_token,
        &Some(tokens.access_token),
    ] {
        assert!(!content.contains(secret.as_ref().unwrap()));
    }
}

/// Codes in memory are lost on a restart, so an app must be able to refuse them.
#[test]
fn only_grants_in_memory_are_a_stand_in() {
    let provider = provider();
    assert_eq!(provider.stand_in(), Some("sign-ins in memory"));
    let provider = provider.with_grant_store(TextStore::default());
    assert_eq!(provider.stand_in(), None);
    let provider = provider.with_grant_store(InMemoryGrants::default());
    assert!(provider.stand_in().is_some());
}

/// A store and a signer that share an outage: one call fails, or nothing can be signed.
#[derive(Clone)]
struct Unsteady {
    keys: JwtKeys,
    store: TextStore,
    /// How many calls go well before the one that fails.
    calls_left: Arc<Mutex<Option<usize>>>,
    /// The failing call does its work, and only its answer is lost.
    works_first: bool,
    can_sign: Arc<Mutex<bool>>,
    signed: Arc<Mutex<usize>>,
}

impl Unsteady {
    fn provider(works_first: bool) -> (Self, Provider) {
        let unsteady = Self {
            keys: JwtKeys::new(key("k")),
            store: TextStore::default(),
            calls_left: Arc::default(),
            works_first,
            can_sign: Arc::new(Mutex::new(true)),
            signed: Arc::default(),
        };
        let provider = Provider::new(&config(), unsteady.clone(), clients())
            .unwrap()
            .with_grant_store(unsteady.clone());
        (unsteady, provider)
    }

    async fn call<T>(
        &self,
        work: impl Future<Output = Result<T, BoxError>>,
    ) -> Result<T, BoxError> {
        // Two requests at once take turns, call by call.
        tokio::task::yield_now().await;
        let fails = {
            let mut left = self.calls_left.lock().unwrap();
            let fails = *left == Some(0);
            *left = left.and_then(|calls| calls.checked_sub(1));
            fails
        };
        if fails && !self.works_first {
            return Err("out of order".into());
        }
        let done = work.await?;
        match fails {
            true => Err("no answer in time".into()),
            false => Ok(done),
        }
    }
}

#[async_trait]
impl TokenSigner for Unsteady {
    fn keys(&self) -> Vec<JwtKey> {
        TokenSigner::keys(&self.keys)
    }

    async fn sign(&self, key_id: &str, message: &[u8]) -> Result<Vec<u8>, BoxError> {
        if !*self.can_sign.lock().unwrap() {
            return Err("out of order".into());
        }
        *self.signed.lock().unwrap() += 1;
        self.call(self.keys.sign(key_id, message)).await
    }
}

#[async_trait]
impl GrantStore for Unsteady {
    async fn save(&self, key: &str, grant: &Grant, ttl: Duration) -> Result<(), BoxError> {
        self.call(self.store.save(key, grant, ttl)).await
    }

    async fn load(&self, key: &str) -> Result<Option<Grant>, BoxError> {
        self.call(self.store.load(key)).await
    }

    async fn mark(&self, key: &str, ttl: Duration) -> Result<bool, BoxError> {
        self.call(self.store.mark(key, ttl)).await
    }

    async fn is_marked(&self, key: &str) -> Result<bool, BoxError> {
        self.call(self.store.is_marked(key)).await
    }
}

/// What can be traded for tokens once: a code, or the refresh token of a new sign-in.
async fn usable_once(provider: &Provider, is_code: bool) -> TokenRequest {
    match is_code {
        true => code_request(provider).await,
        false => refresh_request(shop(), &sign_in(provider).await),
    }
}

/// A client that got a 500 tries again with what it has. That must not count as theft, and it
/// must not make a second use possible either.
#[tokio::test]
async fn a_failure_of_our_own_uses_up_neither_a_code_nor_a_refresh_token() {
    let (unsteady, provider) = Unsteady::provider(false);
    for is_code in [true, false] {
        let mut failed_calls = 0;
        loop {
            let request = usable_once(&provider, is_code).await;
            *unsteady.calls_left.lock().unwrap() = Some(failed_calls);
            let first = provider.token(&request, None).await;
            if first.is_ok() {
                // There was no such call any more.
                *unsteady.calls_left.lock().unwrap() = None;
                break;
            }
            assert_eq!(error_of(first), ("server_error", 500));

            let step = format!("call {failed_calls} failed, with a code: {is_code}");
            let again = provider.token(&request, None).await;
            let tokens = again.unwrap_or_else(|error| panic!("{step}: {error}"));
            assert!(provider.userinfo(&tokens.access_token).await.is_ok());
            // Now it was used, so whoever shows it next ends the sign-in.
            let reused = error_of(provider.token(&request, None).await);
            assert_eq!(reused, INVALID_GRANT, "{step}");
            let next = refresh_request(shop(), &tokens);
            let revoked = error_of(provider.token(&next, None).await);
            assert_eq!(revoked, INVALID_GRANT, "{step}");
            failed_calls += 1;
        }
        assert!(failed_calls >= 7, "only {failed_calls} calls were tried");
    }
}

/// The store may have marked a token although its answer never came. Nobody can tell then
/// whether the next request comes from a thief, so it gets nothing.
#[tokio::test]
async fn a_token_that_may_have_been_used_counts_as_used() {
    let (unsteady, provider) = Unsteady::provider(true);
    for is_code in [true, false] {
        let (mut refused, mut failed_calls) = (0, 0);
        loop {
            let request = usable_once(&provider, is_code).await;
            *unsteady.calls_left.lock().unwrap() = Some(failed_calls);
            let first = provider.token(&request, None).await;
            if first.is_ok() {
                *unsteady.calls_left.lock().unwrap() = None;
                break;
            }
            assert_eq!(error_of(first), ("server_error", 500));
            if let Err(error) = provider.token(&request, None).await {
                assert_eq!((error.error, error.status), INVALID_GRANT);
                refused += 1;
            }
            failed_calls += 1;
        }
        assert_eq!(refused, 1, "only the mark itself leaves a doubt");
    }
}

#[tokio::test]
async fn theft_is_noticed_even_while_nothing_can_be_signed() {
    let (unsteady, provider) = Unsteady::provider(false);
    for is_code in [true, false] {
        let request = usable_once(&provider, is_code).await;
        let tokens = provider.token(&request, None).await.unwrap();
        *unsteady.can_sign.lock().unwrap() = false;
        assert_eq!(
            error_of(provider.token(&request, None).await),
            INVALID_GRANT
        );
        *unsteady.can_sign.lock().unwrap() = true;
        let next = refresh_request(shop(), &tokens);
        assert_eq!(error_of(provider.token(&next, None).await), INVALID_GRANT);
    }
}

/// Both are past every check, and have their tokens ready, before either uses the old one up.
#[tokio::test]
async fn of_two_requests_side_by_side_one_gets_tokens_and_they_are_dead() {
    let (unsteady, provider) = Unsteady::provider(false);
    for is_code in [true, false] {
        let request = usable_once(&provider, is_code).await;
        *unsteady.signed.lock().unwrap() = 0;
        let (one, other) = tokio::join!(
            provider.token(&request, None),
            provider.token(&request, None)
        );
        assert_eq!(*unsteady.signed.lock().unwrap(), 4);
        let (winner, loser) = match one.is_ok() {
            true => (one.unwrap(), other),
            false => (other.unwrap(), one),
        };
        assert_eq!(error_of(loser), INVALID_GRANT);
        let dead = error_of(provider.userinfo(&winner.access_token).await);
        assert_eq!(dead, ("invalid_token", 401));
        let next = refresh_request(shop(), &winner);
        assert_eq!(error_of(provider.token(&next, None).await), INVALID_GRANT);
    }
}

struct Broken;

#[async_trait]
impl ClientStore for Broken {
    async fn find(&self, _: &str) -> Result<Option<RegisteredClient>, BoxError> {
        Err("cannot reach postgres://admin:hunter2@db".into())
    }
}

/// An outage must not look like an unknown client, or clients would drop their tokens.
#[tokio::test]
async fn a_failing_store_is_a_server_error_without_details() {
    let provider = Provider::new(&config(), JwtKeys::new(key("k")), Broken).unwrap();
    let error = provider.token(&shop(), None).await.unwrap_err();
    assert_eq!((error.error, error.status), ("server_error", 500));
    assert!(!serde_json::to_string(&error).unwrap().contains("hunter2"));
    let shown = provider.authorize(&params()).await.unwrap_err();
    assert!(matches!(shown, AuthorizeError::Show(error) if error.status == 500));
}

#[tokio::test]
async fn debug_output_hides_secrets_and_users() {
    let provider = provider();
    let request = code_request(&provider).await;
    let tokens = provider.token(&request, None).await.unwrap();
    let approved = provider.authorize(&params()).await.unwrap();
    let text = format!(
        "{provider:?} {request:?} {tokens:?} {:?} {approved:?} {:?} {:?}",
        clients(),
        params(),
        user()
    );
    for secret in [
        SECRET,
        VERIFIER,
        "s t&a=te",
        "ana@example.com",
        request.code.as_ref().unwrap(),
        &tokens.access_token,
        tokens.refresh_token.as_ref().unwrap(),
    ] {
        assert!(!text.contains(secret), "{secret} in {text}");
    }
}

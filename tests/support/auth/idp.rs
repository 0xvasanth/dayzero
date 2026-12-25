//! dayzero's own provider behind a real HTTP server on localhost.
#![allow(dead_code)]

use std::sync::{Arc, Mutex};

use dayzero::auth::oidc::{
    AuthorizeError, AuthorizeParams, OAuthError, OidcConfig, Provider, ProviderConfig,
    RegisteredClient, SignedInUser, TokenRequest,
};
use dayzero::auth::{JwtKey, JwtKeys, bearer_token};
use futures::executor::block_on;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use url::Url;

use crate::server::{Recorded, Reply, Server};

pub const SECRET: &str = "a client secret with: odd/chars+&=%";
pub const CALLBACK: &str = "http://localhost:3000/callback?tenant=1";

pub struct Idp {
    pub server: Server,
    provider: Arc<Mutex<Option<Provider>>>,
}

impl Idp {
    pub async fn start(keys: JwtKeys) -> Self {
        let slot: Arc<Mutex<Option<Provider>>> = Arc::default();
        let shared = Arc::clone(&slot);
        let server = Server::start(move |request, _| {
            let provider = shared.lock().unwrap().clone().unwrap();
            block_on(answer(&provider, request))
        })
        .await;
        let idp = Self {
            server,
            provider: slot,
        };
        idp.replace(keys);
        idp
    }

    /// Start the provider anew with other keys, as after a deployment.
    pub fn replace(&self, keys: JwtKeys) {
        let config = ProviderConfig {
            issuer: self.server.url.clone(),
            ..Default::default()
        };
        let provider = Provider::new(&config, keys, clients()).unwrap();
        *self.provider.lock().unwrap() = Some(provider);
    }

    pub fn provider(&self) -> Provider {
        self.provider.lock().unwrap().clone().unwrap()
    }

    pub fn client_config(&self) -> OidcConfig {
        OidcConfig {
            issuer: self.server.url.clone(),
            client_id: "shop".into(),
            client_secret: SECRET.into(),
            redirect_uri: CALLBACK.into(),
            scopes: "openid email offline_access".into(),
            ..Default::default()
        }
    }

    pub fn count(&self, path: &str) -> usize {
        let requests = self.server.requests();
        requests.iter().filter(|r| r.path() == path).count()
    }
}

pub fn key(id: &str) -> JwtKey {
    JwtKey::generate(id).unwrap()
}

pub fn clients() -> Vec<RegisteredClient> {
    let scopes = ["openid", "email", "offline_access", "reports:read"];
    vec![
        RegisteredClient::confidential("shop", SECRET)
            .unwrap()
            .with_redirect_uri(CALLBACK)
            .unwrap()
            .with_scopes(scopes)
            .with_client_credentials(),
        RegisteredClient::public("mobile")
            .with_redirect_uri("com.example.app:/callback")
            .unwrap()
            .with_scopes(scopes),
    ]
}

pub fn user() -> SignedInUser {
    SignedInUser::new("user-42")
        .with_claims(&json!({
            "email": "ana@example.com",
            "email_verified": true,
            "name": "Ana",
            "tenant": "acme",
        }))
        .unwrap()
}

/// What the browser does: open the URL, sign in, and come back.
pub async fn browse(url: &str) -> String {
    let response = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
        .get(url)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 302, "{:?}", response.text().await);
    response.headers()["location"].to_str().unwrap().to_owned()
}

/// Read form or query fields into a type, as a web framework would.
pub fn fields<T: DeserializeOwned>(encoded: &[u8]) -> T {
    let map: Map<String, Value> = url::form_urlencoded::parse(encoded)
        .map(|(name, value)| (name.into_owned(), value.into_owned().into()))
        .collect();
    serde_json::from_value(Value::Object(map)).unwrap()
}

pub fn query<T: DeserializeOwned>(url: &str) -> T {
    fields(Url::parse(url).unwrap().query().unwrap().as_bytes())
}

/// What a token says, without checking it.
pub fn claims_of(token: &str) -> Value {
    jsonwebtoken::dangerous::insecure_decode_claims(token).unwrap()
}

async fn answer(provider: &Provider, request: &Recorded) -> Reply {
    match request.path() {
        "/.well-known/openid-configuration" => Reply::json(provider.discovery()),
        "/jwks" => Reply::json(provider.jwks()).header("cache-control", "max-age=3600"),
        "/authorize" => {
            let params: AuthorizeParams = query(&format!("http://x{}", request.target));
            let url = match provider.authorize(&params).await {
                Ok(request) => provider.approve(&request, user()).await.unwrap(),
                Err(AuthorizeError::Redirect(url)) => url,
                Err(AuthorizeError::Show(error)) => return refusal(&error),
            };
            Reply::status(302).header("location", url)
        }
        "/token" => {
            let form: TokenRequest = fields(&request.body);
            match provider.token(&form, request.header("authorization")).await {
                Ok(tokens) => Reply::json(serde_json::to_value(tokens).unwrap()),
                Err(error) => refusal(&error),
            }
        }
        "/userinfo" => {
            let token = request.header("authorization").and_then(bearer_token);
            match provider.userinfo(token.unwrap_or_default()).await {
                Ok(claims) => Reply::json(claims.into()),
                Err(error) => refusal(&error),
            }
        }
        _ => Reply::status(404),
    }
}

fn refusal(error: &OAuthError) -> Reply {
    let mut reply = Reply::json(serde_json::to_value(error).unwrap()).with_status(error.status);
    if let Some(challenge) = error.www_authenticate {
        reply = reply.header("www-authenticate", challenge);
    }
    reply
}

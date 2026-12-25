//! The connection that every client for Google Cloud shares.

use std::{fmt, future::Future, sync::Arc};

use reqwest::{ClientBuilder, Method, Url};
use tokio::sync::OnceCell;

use crate::clients::http::{Http, HttpError, Request};
use crate::clients::providers::gcp::token::{ServiceAccount, Source, Tokens};
use crate::clients::providers::gcp::trusted::{Bearer, check_urls};
use crate::clients::providers::gcp::{AccessToken, GcpError, scopes};
use crate::config::{GcpConfig, HttpConfig};
use crate::runtime::HealthCheck;

/// A client for Google Cloud. Clones share connections and tokens.
#[derive(Clone)]
pub struct Gcp {
    http: Http,
    pub(crate) config: Arc<GcpConfig>,
    trusted: Arc<[Url]>,
    pub(crate) tokens: Arc<Tokens>,
    /// Sorted, so that the order they are given in does not matter.
    scopes: Arc<[String]>,
}

impl Gcp {
    /// Read the credentials. Nothing is sent, so use [`health`](Self::health) to find out
    /// whether they work.
    pub async fn connect(config: &GcpConfig) -> Result<Self, GcpError> {
        // Another crate can turn on automatic unpacking in all of `reqwest`. Unpacked, a file has
        // neither the checksum nor the length that Google names.
        let client = Http::builder(&config.http)
            .no_gzip()
            .no_brotli()
            .no_zstd()
            .no_deflate();
        Self::from_client(build(client, &config.http)?, config).await
    }

    /// Use an HTTP client the app built itself. Its settings replace `config.http`.
    ///
    /// If any crate in the app turns on `gzip`, `brotli`, `zstd` or `deflate` in `reqwest`, build
    /// this client with `no_gzip()` and so on. Otherwise it unpacks compressed files on their way
    /// from Cloud Storage, and reading them fails because their checksum no longer matches.
    pub async fn from_client(http: Http, config: &GcpConfig) -> Result<Self, GcpError> {
        let mut config = GcpConfig {
            http: http.config().clone(),
            ..config.clone()
        };
        let trusted = check_urls(&mut config)?;
        let source = match key_file(&config)? {
            Some((setting, json)) => {
                let account = ServiceAccount::parse(setting, &json)?;
                if config.project.is_empty() {
                    config.project.clone_from(&account.project);
                }
                Source::Key(account)
            }
            None => {
                // The address is on this machine's own network and speaks plain HTTP, so a
                // proxy must not see the tokens.
                let direct = Http::builder(&config.http).no_proxy();
                Source::Metadata {
                    url: config.metadata_url.clone(),
                    http: build(direct, &config.http)?,
                    email: OnceCell::new(),
                }
            }
        };
        Ok(Self {
            tokens: Arc::new(Tokens::new(source, http.clone())),
            http,
            config: Arc::new(config),
            trusted: trusted.into(),
            scopes: [scopes::CLOUD_PLATFORM.to_owned()].into(),
        })
    }

    /// Get tokens from `source` instead, which is given the scopes. Tokens are kept and
    /// replaced like any other. An error from `source` may end up in logs.
    pub fn with_token_source<F, Fut, E>(self, source: F) -> Self
    where
        F: Fn(Vec<String>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<AccessToken, E>> + Send + 'static,
        E: fmt::Display,
    {
        Self {
            tokens: Arc::new(Tokens::new(Source::custom(source), self.http.clone())),
            ..self
        }
    }

    /// The same client with tokens for other [scopes]. The default is
    /// [`CLOUD_PLATFORM`](scopes::CLOUD_PLATFORM).
    pub fn with_scopes(&self, scopes: impl IntoIterator<Item = impl Into<String>>) -> Self {
        let mut scopes: Vec<String> = scopes.into_iter().map(Into::into).collect();
        scopes.sort();
        scopes.dedup();
        Self {
            scopes: scopes.into(),
            ..self.clone()
        }
    }

    /// The HTTP client, which adds no credentials.
    pub fn client(&self) -> &Http {
        &self.http
    }

    /// A valid access token, for other libraries.
    pub async fn access_token(&self) -> Result<String, GcpError> {
        self.tokens
            .get(&self.scopes)
            .await
            .map_err(GcpError::http("get token"))
    }

    /// Start an authorised `GET` request.
    pub fn get(&self, url: impl AsRef<str>) -> Request {
        self.request(Method::GET, url)
    }

    /// Start an authorised `POST` request.
    pub fn post(&self, url: impl AsRef<str>) -> Request {
        self.request(Method::POST, url)
    }

    /// Start an authorised `PUT` request.
    pub fn put(&self, url: impl AsRef<str>) -> Request {
        self.request(Method::PUT, url)
    }

    /// Start an authorised `PATCH` request.
    pub fn patch(&self, url: impl AsRef<str>) -> Request {
        self.request(Method::PATCH, url)
    }

    /// Start an authorised `DELETE` request.
    pub fn delete(&self, url: impl AsRef<str>) -> Request {
        self.request(Method::DELETE, url)
    }

    /// Start an authorised request with any method.
    ///
    /// Sending it fails unless the URL is `https://` on `googleapis.com` or below one of
    /// the URLs in the settings, so a token cannot end up elsewhere. If Google refuses the
    /// token with a 401, the request is sent once more with a new one.
    pub fn request(&self, method: Method, url: impl AsRef<str>) -> Request {
        self.http.request(method, url).authorize(Arc::new(Bearer {
            tokens: Arc::clone(&self.tokens),
            scopes: Arc::clone(&self.scopes),
            trusted: Arc::clone(&self.trusted),
        }))
    }

    /// A check named `gcp` that a token can be obtained.
    pub fn health(&self) -> HealthCheck {
        let client = self.clone();
        HealthCheck::new("gcp", move || {
            let client = client.clone();
            async move { client.access_token().await.map(|_| ()) }
        })
    }
}

fn build(client: ClientBuilder, config: &HttpConfig) -> Result<Http, GcpError> {
    client
        .build()
        .map_err(|error| HttpError::InvalidConfig(error.without_url().to_string()))
        .and_then(|client| Http::from_client(client, config))
        .map_err(|error| GcpError::InvalidConfig(format!("http: {error}")))
}

/// The service account key and the setting that it came from.
fn key_file(config: &GcpConfig) -> Result<Option<(&'static str, String)>, GcpError> {
    if !config.credentials_json.is_empty() {
        return Ok(Some(("credentials_json", config.credentials_json.clone())));
    }
    if config.credentials_file.is_empty() {
        return Ok(None);
    }
    let json = std::fs::read_to_string(&config.credentials_file).map_err(|error| {
        GcpError::InvalidConfig(format!(
            "credentials_file: cannot read {}: {error}",
            config.credentials_file
        ))
    })?;
    Ok(Some(("credentials_file", json)))
}

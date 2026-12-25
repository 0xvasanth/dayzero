//! The client itself.

use std::{sync::Arc, time::Duration};

use futures::future::BoxFuture;
use reqwest::{Method, Url, redirect};

use crate::clients::http::breaker::Breaker;
use crate::clients::http::{HttpError, Request};
use crate::config::HttpConfig;
use crate::config::checks::LONGEST_SECS;
use crate::runtime::HealthCheck;

const MAX_REDIRECTS: usize = 5;

/// Supplies the bearer token of a request, just before it is sent.
pub(crate) trait Authorize: Send + Sync {
    /// The token for a request to `url`, or an error if none may be sent there.
    fn token<'a>(&'a self, url: &'a Url) -> BoxFuture<'a, Result<String, HttpError>>;

    /// Called when the server refused `token`, so that the next one is a new one.
    fn refused<'a>(&'a self, token: &'a str) -> BoxFuture<'a, ()>;
}

pub(super) struct Shared {
    pub(super) http: reqwest::Client,
    pub(super) config: HttpConfig,
    pub(super) breaker: Breaker,
}

/// Calls any API over HTTP. Clones share connections and settings. See the
/// [module](crate::http) for an example.
#[derive(Clone)]
pub struct Http {
    pub(super) shared: Arc<Shared>,
}

impl Http {
    /// Build a client. Nothing is sent.
    pub fn connect(config: &HttpConfig) -> Result<Self, HttpError> {
        check(config)?;
        let http = Self::builder(config)
            .build()
            .map_err(|error| HttpError::InvalidConfig(error.without_url().to_string()))?;
        Self::from_client(http, config)
    }

    /// Use a client the app built itself, for example with its own certificates or proxy.
    /// Its own connect timeout, user agent and redirect policy apply; every other setting
    /// comes from `config`.
    pub fn from_client(client: reqwest::Client, config: &HttpConfig) -> Result<Self, HttpError> {
        check(config)?;
        Ok(Self {
            shared: Arc::new(Shared {
                http: client,
                breaker: Breaker::new(
                    config.circuit_breaker_failures,
                    // Kept small enough to add to the current time.
                    limit(Duration::from_secs(config.circuit_breaker_cooldown_secs)),
                ),
                config: config.clone(),
            }),
        })
    }

    /// The underlying client with our settings, for changes before it is built. It unpacks
    /// compressed answers if the app has that turned on in `reqwest`.
    pub(crate) fn builder(config: &HttpConfig) -> reqwest::ClientBuilder {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(config.connect_timeout_secs))
            .user_agent(&config.user_agent)
            .referer(false)
            .redirect(redirect::Policy::custom(same_host))
    }

    #[cfg(feature = "gcp")]
    pub(crate) fn config(&self) -> &HttpConfig {
        &self.shared.config
    }

    /// The underlying client. Requests sent with it have no total time limit and are not
    /// retried.
    pub fn client(&self) -> &reqwest::Client {
        &self.shared.http
    }

    /// Start a `GET` request.
    pub fn get(&self, url: impl AsRef<str>) -> Request {
        self.request(Method::GET, url)
    }

    /// Start a `POST` request.
    pub fn post(&self, url: impl AsRef<str>) -> Request {
        self.request(Method::POST, url)
    }

    /// Start a `PUT` request.
    pub fn put(&self, url: impl AsRef<str>) -> Request {
        self.request(Method::PUT, url)
    }

    /// Start a `PATCH` request.
    pub fn patch(&self, url: impl AsRef<str>) -> Request {
        self.request(Method::PATCH, url)
    }

    /// Start a `DELETE` request.
    pub fn delete(&self, url: impl AsRef<str>) -> Request {
        self.request(Method::DELETE, url)
    }

    /// Start a request with any method.
    pub fn request(&self, method: Method, url: impl AsRef<str>) -> Request {
        Request::new(self.clone(), method, url.as_ref())
    }

    /// A check that a `GET` of `url` succeeds.
    pub fn health(&self, name: impl Into<String>, url: impl Into<String>) -> HealthCheck {
        let client = self.clone();
        let url = url.into();
        HealthCheck::new(name, move || {
            let request = client.get(&url);
            async move { request.send().await?.error_for_status().map(|_| ()) }
        })
    }
}

/// The checks for settings that were written in code, and so not checked while read.
fn check(config: &HttpConfig) -> Result<(), HttpError> {
    for (name, value) in [
        ("connect_timeout_secs", config.connect_timeout_secs),
        ("timeout_secs", config.timeout_secs),
        ("max_response_bytes", config.max_response_bytes),
        (
            "circuit_breaker_cooldown_secs",
            config.circuit_breaker_cooldown_secs,
        ),
    ] {
        if value == 0 {
            let message = format!("{name} must be at least 1");
            return Err(HttpError::InvalidConfig(message));
        }
    }
    Ok(())
}

/// Follow a redirect only to the host that sent it, and never from HTTPS to HTTP.
fn same_host(attempt: redirect::Attempt<'_>) -> redirect::Action {
    let same = attempt.previous().last().is_some_and(|from| {
        let to = attempt.url();
        let upgrade = from.scheme() == "http"
            && to.scheme() == "https"
            && from.port().is_none()
            && to.port().is_none();
        from.host() == to.host() && (upgrade || from.origin() == to.origin())
    });
    if same && attempt.previous().len() <= MAX_REDIRECTS {
        attempt.follow()
    } else {
        attempt.stop()
    }
}

/// Cap a duration so that it can be added to the current time without overflow.
pub(super) fn limit(duration: Duration) -> Duration {
    duration.min(Duration::from_secs(LONGEST_SECS))
}

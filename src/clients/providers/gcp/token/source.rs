//! Where access tokens come from.

use std::{fmt, future::Future, time::Duration};

use futures::future::{BoxFuture, FutureExt};
use serde::Deserialize;
use tokio::sync::OnceCell;

use crate::clients::http::{Http, HttpError, Response, is_temporary_status};
use crate::clients::providers::gcp::shorten;
use crate::clients::providers::gcp::token::{AccessToken, ServiceAccount};

/// Limit on getting one token, with retries.
pub(super) const FETCH_TIMEOUT: Duration = Duration::from_secs(15);
const ACCOUNT: &str = "computeMetadata/v1/instance/service-accounts/default";

type CustomSource =
    dyn Fn(Vec<String>) -> BoxFuture<'static, Result<AccessToken, String>> + Send + Sync;

/// Where tokens come from.
pub(crate) enum Source {
    Key(ServiceAccount),
    Metadata {
        url: String,
        /// Never goes through a proxy.
        http: Http,
        email: OnceCell<String>,
    },
    Custom(Box<CustomSource>),
}

impl Source {
    pub(crate) fn custom<F, Fut, E>(source: F) -> Self
    where
        F: Fn(Vec<String>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<AccessToken, E>> + Send + 'static,
        E: fmt::Display,
    {
        Self::Custom(Box::new(move |scopes| {
            let token = source(scopes);
            async move { token.await.map_err(|error| error.to_string()) }.boxed()
        }))
    }

    /// Ask for a new token.
    pub(super) async fn fetch(
        &self,
        http: &Http,
        scopes: &[String],
    ) -> Result<AccessToken, HttpError> {
        let response = match self {
            Self::Key(account) => {
                let assertion = account
                    .assertion(scopes)
                    .ok_or_else(|| credentials("the key could not sign", false))?;
                http.post(&account.token_url)
                    .form(&[
                        ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
                        ("assertion", &assertion),
                    ])
                    // Asking twice only gives two tokens.
                    .repeatable()
                    .timeout(FETCH_TIMEOUT)
                    .send()
                    .await
            }
            Self::Metadata { url, http, .. } => {
                let mut request = http
                    .get(format!("{url}/{ACCOUNT}/token"))
                    .header("metadata-flavor", "Google")
                    .timeout(FETCH_TIMEOUT);
                if !scopes.is_empty() {
                    // Cloud Run and GKE follow this. Compute Engine uses the VM's scopes.
                    request = request.query(&[("scopes", scopes.join(","))]);
                }
                request.send().await
            }
            Self::Custom(source) => {
                return source(scopes.to_vec())
                    .await
                    .map_err(|message| unavailable(&message));
            }
        }
        .map_err(|error| credentials(&error.to_string(), error.is_temporary()))?;
        read_token(response).await
    }

    /// The service account's email address, from the metadata server.
    pub(super) async fn metadata_email(&self) -> Result<&str, HttpError> {
        let Self::Metadata { url, http, email } = self else {
            return Err(credentials("signer_email is not set", false));
        };
        let email = email
            .get_or_try_init(|| async {
                http.get(format!("{url}/{ACCOUNT}/email"))
                    .header("metadata-flavor", "Google")
                    .timeout(FETCH_TIMEOUT)
                    .send()
                    .await?
                    .error_for_status()?
                    .text()
                    .await
                    .map(|email| email.trim().to_owned())
            })
            .await?;
        Ok(email)
    }
}

async fn read_token(response: Response) -> Result<AccessToken, HttpError> {
    #[derive(Deserialize)]
    struct Granted {
        access_token: String,
        expires_in: u64,
    }
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Refused {
        error: String,
        error_description: String,
    }

    let status = response.status();
    let body = response
        .bytes()
        .await
        .map_err(|error| credentials(&error.to_string(), error.is_temporary()))?;
    if status.is_success() {
        let granted: Granted = serde_json::from_slice(&body)
            .ok()
            .filter(|granted: &Granted| !granted.access_token.is_empty())
            .ok_or_else(|| credentials("the reply holds no token", false))?;
        return Ok(AccessToken::new(
            granted.access_token,
            Duration::from_secs(granted.expires_in),
        ));
    }
    let refused: Refused = serde_json::from_slice(&body).unwrap_or_default();
    let message = format!(
        "HTTP {} {} {}",
        status.as_u16(),
        refused.error,
        refused.error_description
    );
    Err(credentials(
        shorten(&message).trim_end(),
        is_temporary_status(status.as_u16()),
    ))
}

pub(super) fn unavailable(message: &str) -> HttpError {
    credentials(message, true)
}

fn credentials(message: &str, temporary: bool) -> HttpError {
    HttpError::Credentials {
        target: "google".into(),
        message: message.into(),
        temporary,
    }
}

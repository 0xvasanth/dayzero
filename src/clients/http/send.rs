//! Sending a request, with a time limit over all attempts.

use std::time::Duration;

use reqwest::{
    StatusCode,
    header::{AUTHORIZATION, HeaderValue},
};
use tokio::time::{Instant, sleep, timeout_at};

use crate::clients::http::client::{Authorize, Shared, limit};
use crate::clients::http::retry::retry_delay;
use crate::clients::http::{HttpError, Response};
use crate::runtime::add;

/// How one request is sent.
pub(super) struct Call<'a> {
    pub(super) shared: &'a Shared,
    pub(super) auth: Option<&'a dyn Authorize>,
    pub(super) timeout: Duration,
    /// Whether sending it twice does no harm.
    pub(super) repeatable: bool,
    /// Whether the time limit covers reading the body too.
    pub(super) limit_body: bool,
}

impl Call<'_> {
    pub(super) async fn run(self, mut request: reqwest::Request) -> Result<Response, HttpError> {
        let deadline = add(Instant::now(), self.timeout);
        let host = host(&request)?;
        let target = format!("{} {}://{host}", request.method(), request.url().scheme());
        let retries = match self.repeatable {
            true => self.shared.config.retries,
            false => 0,
        };
        let mut retry = 0;
        let mut token_replaced = false;
        loop {
            // `None` for a streamed body, which can only be sent once.
            let spare = request.try_clone();
            let token = self.add_token(&mut request, &target, deadline).await?;
            if !self.shared.breaker.admit(&host) {
                return Err(HttpError::CircuitOpen { target });
            }
            let outcome = self.attempt(request, &target, deadline).await;
            let failed = match &outcome {
                Ok(response) => response.status().is_server_error(),
                Err(_) => true,
            };
            let host_refused = self.shared.breaker.record(&host, failed);

            if let (Ok(response), Some(auth), Some(token)) = (&outcome, self.auth, &token)
                && response.status() == StatusCode::UNAUTHORIZED
                && !token_replaced
            {
                // It waits while another caller gets a new token, but not beyond the deadline.
                let _ = timeout_at(deadline, auth.refused(token)).await;
                if let Some(spare) = spare {
                    token_replaced = true;
                    request = spare;
                    continue;
                }
            } else if let (Some(spare), false) = (spare, host_refused || retry >= retries)
                && let Some(delay) = retry_delay(&outcome, retry)
                && Instant::now() + delay < deadline
            {
                let reason = match &outcome {
                    Ok(response) => format!("HTTP {}", response.status().as_u16()),
                    Err(error) => error.to_string(),
                };
                tracing::warn!(target_host = target, reason, "http call failed, retrying");
                // Closes the connection or gives it back before the wait.
                drop(outcome);
                sleep(delay).await;
                retry += 1;
                request = spare;
                continue;
            }

            let max_bytes = self.shared.config.max_response_bytes;
            return outcome.map(|inner| Response::new(inner, target, max_bytes, self.timeout));
        }
    }

    /// Put the bearer token on the request, and return it.
    async fn add_token(
        &self,
        request: &mut reqwest::Request,
        target: &str,
        deadline: Instant,
    ) -> Result<Option<String>, HttpError> {
        let Some(auth) = self.auth else {
            return Ok(None);
        };
        let token = timeout_at(deadline, auth.token(request.url()))
            .await
            .map_err(|_| timed_out(target))??;
        let mut header = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| HttpError::InvalidRequest("the token is malformed".into()))?;
        header.set_sensitive(true);
        request.headers_mut().insert(AUTHORIZATION, header);
        Ok(Some(token))
    }

    async fn attempt(
        &self,
        mut request: reqwest::Request,
        target: &str,
        deadline: Instant,
    ) -> Result<reqwest::Response, HttpError> {
        // Always set, so that a limit set on the builder does not apply as well.
        *request.timeout_mut() = Some(match self.limit_body {
            true => deadline.saturating_duration_since(Instant::now()),
            false => limit(Duration::MAX),
        });
        timeout_at(deadline, self.shared.http.execute(request))
            .await
            .map_err(|_| timed_out(target))?
            .map_err(|error| HttpError::transport(target, error))
    }
}

fn timed_out(target: &str) -> HttpError {
    HttpError::Timeout {
        target: target.to_owned(),
    }
}

/// The host, with its port if the URL names one.
fn host(request: &reqwest::Request) -> Result<String, HttpError> {
    let Some(host) = request.url().host_str() else {
        return Err(HttpError::InvalidRequest("the URL has no host".into()));
    };
    Ok(match request.url().port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    })
}

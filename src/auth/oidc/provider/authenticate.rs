//! Finding out which client is asking.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use url::form_urlencoded;

use super::clients::RegisteredClient;
use super::error::{OAuthError, ProviderError};
use super::types::TokenRequest;
use crate::auth::oidc::Provider;

impl Provider {
    pub(super) async fn authenticate(
        &self,
        request: &TokenRequest,
        authorization: Option<&str>,
    ) -> Result<RegisteredClient, OAuthError> {
        let basic = authorization
            .map(|header| parse_basic(header).ok_or(OAuthError::invalid_client()))
            .transpose()?;
        // An empty secret is the same as none (RFC 6749, 2.3.1).
        let body_secret = request.client_secret.clone().filter(|s| !s.is_empty());
        let (client_id, secrets) = match basic {
            Some((id, secrets)) => {
                if body_secret.is_some()
                    || request.client_id.as_ref().is_some_and(|other| *other != id)
                {
                    return Err(OAuthError::new(
                        "invalid_request",
                        "authenticate in the header or in the body, not both",
                    ));
                }
                (id, secrets)
            }
            None => (
                request
                    .client_id
                    .clone()
                    .ok_or(OAuthError::invalid_client())?,
                body_secret.into_iter().collect(),
            ),
        };
        self.find_client(&client_id)
            .await?
            .filter(|client| client.accepts(&secrets))
            .ok_or(OAuthError::invalid_client())
    }

    pub(super) async fn find_client(
        &self,
        client_id: &str,
    ) -> Result<Option<RegisteredClient>, ProviderError> {
        let found = self.inner.clients.find(client_id).await;
        Ok(found
            .map_err(|error| ProviderError::Store("client store", error))?
            // A database may ignore case, and IDs are compared exactly from here on.
            .filter(|client| client.client_id == client_id && !client_id.is_empty()))
    }
}

/// Read `Basic` credentials: the ID, and what the secret can be. Both parts are form-encoded inside
/// (RFC 6749, 2.3.1), but many clients send the secret as it is. A `+` in it is then no space.
fn parse_basic(header: &str) -> Option<(String, Vec<String>)> {
    let (scheme, encoded) = header.trim().split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("basic") {
        return None;
    }
    let text = String::from_utf8(STANDARD.decode(encoded.trim()).ok()?).ok()?;
    let (id, secret) = text.split_once(':')?;
    let decode = |text: &str| {
        // `&` and `=` separate form fields, so a client that left them bare gets them back.
        let text = text.replace('&', "%26").replace('=', "%3D");
        form_urlencoded::parse(text.as_bytes())
            .map(|(name, _)| name.into_owned())
            .next()
            .unwrap_or_default()
    };
    let secrets = match secret.is_empty() {
        true => Vec::new(),
        false => vec![decode(secret), secret.to_owned()],
    };
    Some((decode(id), secrets))
}

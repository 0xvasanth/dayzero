//! Checking what a client asks for when it sends a user.

use super::clients::RegisteredClient;
use super::error::OAuthError;
use super::pkce::is_pkce_text;
use super::scopes::OPENID;
use super::types::{AuthorizeParams, AuthorizeRequest};
use crate::auth::jwt::unix_now;

pub(super) fn check_authorize(
    params: &AuthorizeParams,
    client: &RegisteredClient,
) -> Result<AuthorizeRequest, OAuthError> {
    let invalid = |description| OAuthError::new("invalid_request", description);
    if params.request.is_some() {
        return Err(OAuthError::new(
            "request_not_supported",
            "the request parameter is not supported",
        ));
    }
    if params.request_uri.is_some() {
        return Err(OAuthError::new(
            "request_uri_not_supported",
            "the request_uri parameter is not supported",
        ));
    }
    match params.response_type.as_deref() {
        Some("code") => {}
        Some(_) => {
            return Err(OAuthError::new(
                "unsupported_response_type",
                "only response_type=code is supported",
            ));
        }
        None => return Err(invalid("response_type is missing")),
    }
    if params
        .response_mode
        .as_deref()
        .is_some_and(|mode| mode != "query")
    {
        return Err(invalid("only response_mode=query is supported"));
    }
    let code_challenge = params
        .code_challenge
        .clone()
        .ok_or(invalid("PKCE is required: code_challenge is missing"))?;
    // The default is `plain`, which protects nothing.
    if params.code_challenge_method.as_deref() != Some("S256") {
        return Err(invalid("code_challenge_method must be S256"));
    }
    if !is_pkce_text(&code_challenge) {
        return Err(invalid("code_challenge is malformed"));
    }
    let mut scopes: Vec<String> = Vec::new();
    for scope in params.scope.as_deref().unwrap_or_default().split(' ') {
        // Leaving out what the client may not have is allowed, and the token response
        // says what was granted.
        if client.allows_scope(scope) && !scopes.iter().any(|known| known == scope) {
            scopes.push(scope.into());
        }
    }
    if !scopes.iter().any(|scope| scope == OPENID) {
        return Err(OAuthError::new(
            "invalid_scope",
            "the scope must include openid, and the client must be allowed to use it",
        ));
    }
    let mut prompts = params.prompt.as_deref().unwrap_or_default().split(' ');
    if prompts.clone().count() > 1 && prompts.any(|prompt| prompt == "none") {
        return Err(invalid("prompt=none cannot be combined with other values"));
    }
    let max_age = params
        .max_age
        .as_deref()
        .map(|age| age.parse().map_err(|_| invalid("max_age is not a number")))
        .transpose()?;
    Ok(AuthorizeRequest {
        client_id: client.client_id.clone(),
        redirect_uri: params.redirect_uri.clone().unwrap_or_default(),
        scopes,
        state: params.state.clone(),
        nonce: params.nonce.clone(),
        code_challenge,
        prompt: params.prompt.clone(),
        max_age,
        login_hint: params.login_hint.clone(),
        id_token_hint: params.id_token_hint.clone(),
        acr_values: params.acr_values.clone(),
        display: params.display.clone(),
        ui_locales: params.ui_locales.clone(),
        began_at: unix_now(),
    })
}

//! What comes in from clients and what goes back to them.

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::error::ProviderError;
use crate::auth::jwt::claims_object;

/// The query parameters of an authorization request, as they came in.
#[derive(Clone, Default, Deserialize)]
#[serde(default)]
#[allow(missing_docs)]
pub struct AuthorizeParams {
    pub response_type: Option<String>,
    pub client_id: Option<String>,
    pub redirect_uri: Option<String>,
    pub scope: Option<String>,
    pub state: Option<String>,
    pub nonce: Option<String>,
    pub code_challenge: Option<String>,
    pub code_challenge_method: Option<String>,
    pub response_mode: Option<String>,
    pub prompt: Option<String>,
    pub max_age: Option<String>,
    pub login_hint: Option<String>,
    pub id_token_hint: Option<String>,
    pub acr_values: Option<String>,
    pub display: Option<String>,
    pub ui_locales: Option<String>,
    pub request: Option<String>,
    pub request_uri: Option<String>,
}

impl fmt::Debug for AuthorizeParams {
    /// Shows only what helps to find a mistake and holds no secret.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthorizeParams")
            .field("client_id", &self.client_id)
            .field("redirect_uri", &self.redirect_uri)
            .field("scope", &self.scope)
            .finish_non_exhaustive()
    }
}

/// A checked authorization request, waiting for the user to sign in and agree.
///
/// Keep it in the user's session while they do: on the server, or in a cookie that is encrypted
/// or signed. It also remembers when it began, so pass this one on. A second call of
/// [`authorize`](crate::auth::oidc::Provider::authorize) after the sign-in begins a new request,
/// for which that sign-in may be too old again. The hints are the client's wishes and have not
/// been acted on.
#[derive(Clone, Serialize, Deserialize)]
#[non_exhaustive]
pub struct AuthorizeRequest {
    /// The client that sent the user.
    pub client_id: String,
    /// Where the user goes back to.
    pub redirect_uri: String,
    /// The scopes the client asked for and may have. Ask the user about these.
    pub scopes: Vec<String>,
    /// The client's own value, returned unchanged.
    pub state: Option<String>,
    /// Copied into the ID token.
    pub nonce: Option<String>,
    /// The PKCE challenge.
    pub code_challenge: String,
    /// `none`, `login`, `consent` or `select_account`, separated by spaces. With `none`,
    /// nothing may be shown: approve at once or
    /// [`deny`](crate::auth::oidc::Provider::deny).
    pub prompt: Option<String>,
    /// How many seconds ago the user may have signed in at most.
    pub max_age: Option<u64>,
    /// Who the client thinks the user is.
    pub login_hint: Option<String>,
    /// An ID token about who the client thinks the user is. Not checked.
    pub id_token_hint: Option<String>,
    /// How the user should be authenticated.
    pub acr_values: Option<String>,
    /// How the client wants the page shown.
    pub display: Option<String>,
    /// The languages the user prefers.
    pub ui_locales: Option<String>,
    /// When the provider got the request, by its own clock, in seconds since 1970.
    pub(super) began_at: u64,
}

impl fmt::Debug for AuthorizeRequest {
    /// Leaves out the user's hints and one-time values.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthorizeRequest")
            .field("client_id", &self.client_id)
            .field("redirect_uri", &self.redirect_uri)
            .field("scopes", &self.scopes)
            .field("prompt", &self.prompt)
            .field("max_age", &self.max_age)
            .finish_non_exhaustive()
    }
}

/// The user who signed in and agreed.
#[derive(Clone)]
pub struct SignedInUser {
    pub(super) subject: String,
    pub(super) claims: Map<String, Value>,
    pub(super) auth_time: Option<u64>,
}

impl SignedInUser {
    /// A user known by `subject`: 1 to 255 ASCII characters that never change and are
    /// never given to anyone else, such as a database ID.
    pub fn new(subject: impl Into<String>) -> Self {
        Self {
            subject: subject.into(),
            claims: Map::new(),
            auth_time: None,
        }
    }

    /// What to tell clients about the user, from a struct or map. The standard claims
    /// about email, phone, address and profile are passed on only if the matching scope
    /// was granted; all others always are.
    pub fn with_claims(mut self, claims: &impl Serialize) -> Result<Self, ProviderError> {
        self.claims = claims_object(claims)
            .map_err(|_| ProviderError::InvalidUser("the claims must be a JSON object"))?;
        Ok(self)
    }

    /// When the user signed in, in seconds since 1970: the time of the sign-in itself, not of
    /// their consent. Needed if the client sets `max_age`.
    pub fn signed_in_at(mut self, unix_seconds: u64) -> Self {
        self.auth_time = Some(unix_seconds);
        self
    }
}

impl fmt::Debug for SignedInUser {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignedInUser").finish_non_exhaustive()
    }
}

/// Why a user goes back to the client without a code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Denial {
    /// The user, or the app, said no.
    AccessDenied,
    /// The user has to sign in, but `prompt=none` forbids asking.
    LoginRequired,
    /// The user has to agree, but `prompt=none` forbids asking.
    ConsentRequired,
    /// The user has to do something else, but `prompt=none` forbids asking.
    InteractionRequired,
}

/// The form fields of a token request.
#[derive(Clone, Default, Deserialize)]
#[serde(default)]
#[allow(missing_docs)]
pub struct TokenRequest {
    pub grant_type: Option<String>,
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub code: Option<String>,
    pub redirect_uri: Option<String>,
    pub code_verifier: Option<String>,
    pub refresh_token: Option<String>,
    pub scope: Option<String>,
}

impl fmt::Debug for TokenRequest {
    /// Hides everything secret.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenRequest")
            .field("grant_type", &self.grant_type)
            .field("client_id", &self.client_id)
            .field("scope", &self.scope)
            .finish_non_exhaustive()
    }
}

/// A successful answer to a token request. Send it as JSON with
/// `Cache-Control: no-store`.
#[derive(Clone, Serialize)]
#[non_exhaustive]
pub struct TokenResponse {
    /// A JWT for the API.
    pub access_token: String,
    /// Always `Bearer`.
    pub token_type: &'static str,
    /// Seconds until the access token expires.
    pub expires_in: u64,
    /// What was granted, separated by spaces.
    pub scope: String,
    /// Who the user is, if there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id_token: Option<String>,
    /// Works once. Only with the scope `offline_access`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
}

impl fmt::Debug for TokenResponse {
    /// Hides the tokens.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenResponse")
            .field("expires_in", &self.expires_in)
            .field("scope", &self.scope)
            .finish_non_exhaustive()
    }
}

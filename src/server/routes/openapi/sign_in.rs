//! The ways to sign in that the description of an API can name.

use serde_json::{Value, json};

/// A way to sign in, for [`OpenApi::sign_in`](super::OpenApi::sign_in).
///
/// It only tells callers what to send. The function that the app hands to `App::caller` is what
/// reads it.
#[derive(Debug, Clone)]
pub struct SignIn(Value);

impl SignIn {
    /// A token in the header `authorization`, after `Bearer`.
    pub fn bearer() -> Self {
        Self(json!({ "type": "http", "scheme": "bearer" }))
    }

    /// A JWT in the header `authorization`, after `Bearer`.
    pub fn jwt() -> Self {
        Self(json!({ "type": "http", "scheme": "bearer", "bearerFormat": "JWT" }))
    }

    /// A name and a password in the header `authorization`, after `Basic`.
    pub fn basic() -> Self {
        Self(json!({ "type": "http", "scheme": "basic" }))
    }

    /// A key in the header `name`.
    pub fn header(name: &str) -> Self {
        Self::key("header", name)
    }

    /// A key or a session in the cookie `name`.
    pub fn cookie(name: &str) -> Self {
        Self::key("cookie", name)
    }

    /// A key in the address, after the `?`.
    pub fn query(name: &str) -> Self {
        Self::key("query", name)
    }

    fn key(place: &str, name: &str) -> Self {
        Self(json!({ "type": "apiKey", "in": place, "name": name }))
    }

    /// OpenID Connect, with the address of its `.well-known/openid-configuration`.
    pub fn openid(url: &str) -> Self {
        Self(json!({ "type": "openIdConnect", "openIdConnectUrl": url }))
    }

    /// OAuth 2 for people: they sign in on the page `authorize`, and the app gets its token from
    /// `token`.
    pub fn oauth2(authorize: &str, token: &str) -> Self {
        let flow = json!({ "authorizationUrl": authorize, "tokenUrl": token, "scopes": {} });
        Self(json!({ "type": "oauth2", "flows": { "authorizationCode": flow } }))
    }

    /// OAuth 2 for programs, which get their token from `token` with their own secret.
    pub fn oauth2_for_programs(token: &str) -> Self {
        let flow = json!({ "tokenUrl": token, "scopes": {} });
        Self(json!({ "type": "oauth2", "flows": { "clientCredentials": flow } }))
    }

    /// A scope that OAuth 2 can give, which is the permission that
    /// [`Access::needs`](crate::Access::needs) names. The other ways have none, and ignore it.
    pub fn scope(mut self, name: &str, description: &str) -> Self {
        let flows = self.0.get_mut("flows").and_then(Value::as_object_mut);
        for flow in flows.into_iter().flat_map(|flows| flows.values_mut()) {
            flow["scopes"][name] = json!(description);
        }
        self
    }

    /// Say it in the words of OpenAPI, for anything else.
    pub fn other(scheme: Value) -> Self {
        Self(scheme)
    }

    /// Say more about it.
    pub fn description(mut self, text: &str) -> Self {
        self.0["description"] = json!(text);
        self
    }

    pub(super) fn into_value(self) -> Value {
        self.0
    }
}

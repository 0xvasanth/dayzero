//! What the provider publishes about itself.

use serde_json::{Value, json};

use crate::auth::jwt::jwks;
use crate::auth::oidc::Provider;

impl Provider {
    /// The discovery document. If the app serves an endpoint elsewhere, change it here.
    pub fn discovery(&self) -> Value {
        let config = &self.inner.config;
        let issuer = &config.issuer;
        let mut algorithms: Vec<_> = self
            .inner
            .signer
            .keys()
            .iter()
            .map(|key| key.algorithm())
            .collect();
        algorithms.sort_unstable();
        algorithms.dedup();
        json!({
            "issuer": issuer,
            "authorization_endpoint": format!("{issuer}/authorize"),
            "token_endpoint": format!("{issuer}/token"),
            "userinfo_endpoint": format!("{issuer}/userinfo"),
            "jwks_uri": format!("{issuer}/jwks"),
            "scopes_supported": config.scopes,
            "response_types_supported": ["code"],
            "response_modes_supported": ["query"],
            "grant_types_supported": ["authorization_code", "refresh_token", "client_credentials"],
            "subject_types_supported": ["public"],
            "id_token_signing_alg_values_supported": algorithms,
            "token_endpoint_auth_methods_supported":
                ["client_secret_basic", "client_secret_post", "none"],
            "code_challenge_methods_supported": ["S256"],
            "claims_supported": ["iss", "sub", "aud", "exp", "iat", "auth_time", "nonce"],
            "authorization_response_iss_parameter_supported": true,
            "request_parameter_supported": false,
            "request_uri_parameter_supported": false,
        })
    }

    /// The public keys as a JWKS document. Let clients cache it, for example with
    /// `Cache-Control: public, max-age=3600`.
    pub fn jwks(&self) -> Value {
        jwks(&self.inner.signer.keys())
    }
}

//! Scopes that mean something to the provider itself, and the claims behind them.

use serde_json::{Map, Value};

use super::grants::Grant;

pub(super) const OPENID: &str = "openid";
pub(super) const OFFLINE_ACCESS: &str = "offline_access";

/// Standard claims and the scope that asks for them (OpenID Connect Core, 5.4).
const SCOPED_CLAIMS: [(&str, &[&str]); 4] = [
    ("email", &["email", "email_verified"]),
    ("phone", &["phone_number", "phone_number_verified"]),
    ("address", &["address"]),
    (
        "profile",
        &[
            "name",
            "family_name",
            "given_name",
            "middle_name",
            "nickname",
            "preferred_username",
            "profile",
            "picture",
            "website",
            "gender",
            "birthdate",
            "zoneinfo",
            "locale",
            "updated_at",
        ],
    ),
];

/// Whether a scope is about a user, so that a client cannot have it for itself.
pub(super) fn is_about_user(scope: &str) -> bool {
    scope == OPENID
        || scope == OFFLINE_ACCESS
        || SCOPED_CLAIMS.iter().any(|(name, _)| *name == scope)
}

/// The app's claims, without those whose scope was not granted.
pub(super) fn granted_claims(grant: &Grant) -> Map<String, Value> {
    let mut claims = grant.claims.clone();
    for (scope, names) in SCOPED_CLAIMS {
        if !grant.scopes.iter().any(|granted| granted == scope) {
            for name in names {
                claims.remove(*name);
            }
        }
    }
    claims
}

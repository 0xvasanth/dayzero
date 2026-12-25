//! A stand-in for the servers that hand out Google's tokens.
#![allow(dead_code, unreachable_pub)]

use dayzero::config::GcpConfig;
use dayzero::gcp::Gcp;
use serde_json::json;

use crate::gcp::{config, key_json};
use crate::server::{Recorded, Reply, Server};

pub fn token(value: impl Into<String>) -> Reply {
    Reply::json(json!({ "access_token": value.into(), "expires_in": 3600, "token_type": "Bearer" }))
}

pub fn is_token(request: &Recorded) -> bool {
    request.path().ends_with("/token")
}

/// A client that signs in with a key at `server`.
pub async fn with_key(server: &Server) -> Gcp {
    Gcp::connect(&GcpConfig {
        credentials_json: key_json(&format!("{}/token", server.url)),
        ..config(&server.url)
    })
    .await
    .unwrap()
}

//! A service account key: reading it, and signing with it.

use aws_lc_rs::{
    rand::SystemRandom,
    signature::{RSA_PKCS1_SHA256, RsaKeyPair},
};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use serde::Deserialize;
use serde_json::json;

use crate::clients::providers::gcp::GcpError;

/// A service account key.
pub(crate) struct ServiceAccount {
    pub(crate) email: String,
    pub(crate) project: String,
    key_id: String,
    pub(super) token_url: String,
    pair: RsaKeyPair,
}

#[derive(Deserialize)]
struct KeyFile {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    project_id: String,
    #[serde(default)]
    private_key_id: String,
    #[serde(default)]
    private_key: String,
    #[serde(default)]
    client_email: String,
    #[serde(default = "default_token_url")]
    token_uri: String,
}

fn default_token_url() -> String {
    "https://oauth2.googleapis.com/token".into()
}

impl ServiceAccount {
    /// Read a key. Errors never quote it. `setting` is where it came from.
    pub(crate) fn parse(setting: &str, json: &str) -> Result<Self, GcpError> {
        let invalid = |problem: &str| GcpError::InvalidConfig(format!("{setting}: {problem}"));
        let file: KeyFile = serde_json::from_str(json).map_err(|error| {
            let (line, column) = (error.line(), error.column());
            invalid(&format!(
                "not a service account key: problem at line {line} column {column}"
            ))
        })?;
        if file.kind != "service_account" {
            return Err(invalid(
                "only keys of type service_account are supported; for others use with_token_source",
            ));
        }
        if file.client_email.is_empty() {
            return Err(invalid("client_email is missing"));
        }
        let pair = parse_pem(&file.private_key)
            .ok_or_else(|| invalid("private_key is not an RSA key in PEM format"))?;
        Ok(Self {
            email: file.client_email,
            project: file.project_id,
            key_id: file.private_key_id,
            token_url: file.token_uri,
            pair,
        })
    }

    /// Sign with RSA and SHA-256.
    pub(crate) fn sign(&self, data: &[u8]) -> Option<Vec<u8>> {
        let mut signature = vec![0; self.pair.public_modulus_len()];
        self.pair
            .sign(
                &RSA_PKCS1_SHA256,
                &SystemRandom::new(),
                data,
                &mut signature,
            )
            .ok()?;
        Some(signature)
    }

    /// The signed statement that Google exchanges for a token.
    pub(super) fn assertion(&self, scopes: &[String]) -> Option<String> {
        let now = jiff::Timestamp::now().as_second();
        let mut header = json!({ "alg": "RS256", "typ": "JWT" });
        if !self.key_id.is_empty() {
            header["kid"] = json!(self.key_id);
        }
        let claims = json!({
            "iss": self.email,
            "scope": scopes.join(" "),
            "aud": self.token_url,
            "iat": now,
            "exp": now + 3600,
        });
        let encode = |value: serde_json::Value| URL_SAFE_NO_PAD.encode(value.to_string());
        let unsigned = format!("{}.{}", encode(header), encode(claims));
        let signature = self.sign(unsigned.as_bytes())?;
        Some(format!("{unsigned}.{}", URL_SAFE_NO_PAD.encode(signature)))
    }
}

/// Read a PKCS#8 or PKCS#1 private key.
fn parse_pem(pem: &str) -> Option<RsaKeyPair> {
    // Environment files often hold `\n` as two characters.
    let pem = pem.replace("\\n", "\n");
    let (_, rest) = pem.split_once("-----BEGIN ")?;
    let (label, rest) = rest.split_once("-----")?;
    let (body, _) = rest.split_once("-----END ")?;
    let body: String = body.split_whitespace().collect();
    let der = STANDARD.decode(body).ok()?;
    match label {
        "PRIVATE KEY" => RsaKeyPair::from_pkcs8(&der).ok(),
        "RSA PRIVATE KEY" => RsaKeyPair::from_der(&der).ok(),
        _ => None,
    }
}

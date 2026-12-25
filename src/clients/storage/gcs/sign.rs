//! Version 4 signed URLs, as described at
//! <https://cloud.google.com/storage/docs/authentication/canonical-requests>.

use aws_lc_rs::digest::{SHA256, digest};
use base64::{Engine, engine::general_purpose::STANDARD};
use jiff::Timestamp;
use serde::Deserialize;
use serde_json::json;

use crate::clients::providers::gcp::error::read;
use crate::clients::providers::gcp::token::Source;
use crate::clients::providers::gcp::{Gcp, GcpError, encode, scopes};
use crate::types::hex::to_hex;

/// The longest a signed URL may live.
const MAX_EXPIRY_SECS: u64 = 7 * 24 * 60 * 60;
/// The same for URLs signed by the IAM API. Google may retire the key it used after this.
const MAX_IAM_EXPIRY_SECS: u64 = 12 * 60 * 60;

/// What a signed URL allows.
pub(super) struct ToSign<'a> {
    pub(super) method: &'a str,
    /// Scheme and host, and any path before the bucket.
    pub(super) base: &'a str,
    /// `bucket/key`, not encoded.
    pub(super) target: &'a str,
    /// Headers the request must carry, besides `host`.
    pub(super) headers: &'a [(&'a str, &'a str)],
    pub(super) expires_secs: u64,
    pub(super) now: Timestamp,
}

/// A URL that lacks only its signature, and the text to sign for it.
struct Unsigned {
    url: String,
    text: String,
}

impl ToSign<'_> {
    fn prepare(&self, email: &str) -> Unsigned {
        let time = self.now.strftime("%Y%m%dT%H%M%SZ").to_string();
        let scope = format!("{}/auto/storage/goog4_request", self.now.strftime("%Y%m%d"));

        let after_scheme = self
            .base
            .split_once("://")
            .map_or(self.base, |(_, rest)| rest);
        let host_end = after_scheme.find('/').unwrap_or(after_scheme.len());
        let (host, base_path) = after_scheme.split_at(host_end);
        // Google leaves the port out of the signed host.
        let host = match host.rsplit_once(':') {
            Some((name, port)) if port.bytes().all(|byte| byte.is_ascii_digit()) => name,
            _ => host,
        };
        let path = format!("{base_path}/{}", encode(self.target, "/"));

        // Names in lower case, runs of white space as one space, ordered by name.
        let mut headers: Vec<(String, String)> = self
            .headers
            .iter()
            .chain([&("host", host)])
            .map(|(name, value)| {
                let words: Vec<_> = value.split_whitespace().collect();
                (name.to_ascii_lowercase(), words.join(" "))
            })
            .collect();
        headers.sort();
        let names: Vec<_> = headers.iter().map(|(name, _)| name.as_str()).collect();
        let names = names.join(";");
        let lines: String = headers
            .iter()
            .map(|(name, value)| format!("{name}:{value}\n"))
            .collect();

        // These names are already in order.
        let query = format!(
            "X-Goog-Algorithm=GOOG4-RSA-SHA256&X-Goog-Credential={}&X-Goog-Date={time}\
             &X-Goog-Expires={}&X-Goog-SignedHeaders={}",
            encode(&format!("{email}/{scope}"), ""),
            self.expires_secs,
            encode(&names, ""),
        );
        let request = format!(
            "{}\n{path}\n{query}\n{lines}\n{names}\nUNSIGNED-PAYLOAD",
            self.method
        );
        let hash = to_hex(digest(&SHA256, request.as_bytes()).as_ref());
        Unsigned {
            url: format!("{}/{}?{query}", self.base, encode(self.target, "/")),
            text: format!("GOOG4-RSA-SHA256\n{time}\n{scope}\n{hash}"),
        }
    }
}

impl Unsigned {
    fn sign(self, signature: &[u8]) -> String {
        format!("{}&X-Goog-Signature={}", self.url, to_hex(signature))
    }
}

/// Sign a URL with the client's key or, without one, with the IAM API.
pub(super) async fn signed_url(
    gcp: &Gcp,
    operation: &str,
    request: ToSign<'_>,
) -> Result<String, GcpError> {
    let key = match &gcp.tokens.source {
        Source::Key(account) => Some(account),
        _ => None,
    };
    let max = if key.is_some() {
        MAX_EXPIRY_SECS
    } else {
        MAX_IAM_EXPIRY_SECS
    };
    if !(1..=max).contains(&request.expires_secs) {
        return Err(GcpError::InvalidInput(format!(
            "a signed URL may live from 1 second to {} hours here",
            max / 3600
        )));
    }
    if let Some(account) = key {
        let unsigned = request.prepare(&account.email);
        let signature = account
            .sign(unsigned.text.as_bytes())
            .ok_or_else(|| GcpError::InvalidConfig("the key could not sign".into()))?;
        return Ok(unsigned.sign(&signature));
    }

    let email = match gcp.config.signer_email.as_str() {
        "" => gcp
            .tokens
            .metadata_email()
            .await
            .map_err(GcpError::http(operation))?,
        email => email,
    };
    let unsigned = request.prepare(email);
    let signature = sign_with_iam(gcp, operation, email, unsigned.text.as_bytes()).await?;
    Ok(unsigned.sign(&signature))
}

async fn sign_with_iam(
    gcp: &Gcp,
    operation: &str,
    email: &str,
    data: &[u8],
) -> Result<Vec<u8>, GcpError> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Signed {
        signed_blob: String,
    }

    let url = format!(
        "{}/v1/projects/-/serviceAccounts/{}:signBlob",
        gcp.config.iam_url,
        encode(email, "@")
    );
    let response = gcp
        .with_scopes([scopes::CLOUD_PLATFORM])
        .post(url)
        .json(&json!({ "payload": STANDARD.encode(data) }))
        .repeatable()
        .send()
        .await
        .map_err(GcpError::http(operation))?;
    let signed: Signed = read(operation, response).await.map_err(|error| {
        if !error.is_not_found() {
            return error;
        }
        // Otherwise it would look as if the bucket or the file is missing.
        GcpError::InvalidConfig(format!(
            "signer_email: the IAM API does not know the service account '{email}' (HTTP 404)"
        ))
    })?;
    STANDARD
        .decode(signed.signed_blob)
        .map_err(|_| GcpError::corrupt(operation, "the signature is not valid base64"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Google's published test cases for the features used here, with the request and the
    /// text to sign that they expect. From `storage/v1/v4_signatures.json` in
    /// <https://github.com/googleapis/conformance-tests>.
    const VECTORS: &str = include_str!("../../../../tests/support/gcp/v4_signatures.json");
    const EMAIL: &str = "test-iam-credentials@dummy-project-id.iam.gserviceaccount.com";

    #[test]
    fn matches_the_published_test_cases() {
        let cases: Vec<serde_json::Value> = serde_json::from_str(VECTORS).unwrap();
        assert!(cases.len() >= 15);
        for case in cases {
            let text = |name: &str| case[name].as_str().unwrap_or_default();
            let name = text("description");
            let headers: Vec<(&str, &str)> = case["headers"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(name, value)| (name.as_str(), value.as_str().unwrap()))
                .collect();
            let target = format!("{}/{}", text("bucket"), text("object"));
            let expected = text("expectedUrl");
            let base_end = expected.find("/test-bucket").unwrap();
            let unsigned = ToSign {
                method: text("method"),
                base: &expected[..base_end],
                target: &target,
                headers: &headers,
                expires_secs: case["expiration"].as_u64().unwrap(),
                now: text("timestamp").parse().unwrap(),
            }
            .prepare(EMAIL);
            assert_eq!(unsigned.text, text("expectedStringToSign"), "{name}");

            let (url, signature) = expected.split_once("&X-Goog-Signature=").unwrap();
            assert_eq!(unsigned.url, url, "{name}");
            let bytes: Vec<u8> = (0..signature.len())
                .step_by(2)
                .map(|at| u8::from_str_radix(&signature[at..at + 2], 16).unwrap())
                .collect();
            assert_eq!(unsigned.sign(&bytes), expected, "{name}");
        }
    }
}

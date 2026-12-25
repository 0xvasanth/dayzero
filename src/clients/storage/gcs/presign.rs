//! Signed URLs for single objects.

use std::time::Duration;

use jiff::Timestamp;

use crate::clients::providers::gcp::GcpError;
use crate::clients::storage::gcs::Gcs;
use crate::clients::storage::gcs::client::operation;
use crate::clients::storage::gcs::sign::{ToSign, signed_url};

impl Gcs {
    /// A signed URL that lets its holder download an object until `expires_in` passes. The
    /// URL grants access, so do not log it.
    ///
    /// With a service account key it is signed here and may live for 7 days. Without one
    /// the IAM API signs it, for at most 12 hours; see
    /// [`signer_email`](crate::config::GcpConfig::signer_email).
    pub async fn presigned_get(
        &self,
        bucket: &str,
        key: &str,
        expires_in: Duration,
    ) -> Result<String, GcpError> {
        self.presign("GET", bucket, key, &[], expires_in).await
    }

    /// A signed URL that lets its holder upload one object with an HTTP `PUT`, under the
    /// same rules as [`presigned_get`](Self::presigned_get). The request must send exactly
    /// this `Content-Type`. The size of the upload is not limited.
    pub async fn presigned_put(
        &self,
        bucket: &str,
        key: &str,
        content_type: &str,
        expires_in: Duration,
    ) -> Result<String, GcpError> {
        let headers = [("content-type", content_type)];
        self.presign("PUT", bucket, key, &headers, expires_in).await
    }

    async fn presign(
        &self,
        method: &str,
        bucket: &str,
        key: &str,
        headers: &[(&str, &str)],
        expires_in: Duration,
    ) -> Result<String, GcpError> {
        let operation = operation("presign", bucket, key)?;
        self.no_conditions()?;
        if key.split('/').any(|part| matches!(part, "." | "..")) {
            // HTTP clients resolve these before sending, which breaks the signature.
            return Err(GcpError::InvalidInput(
                "a key with . or .. between slashes cannot be used in a signed URL".into(),
            ));
        }
        let request = ToSign {
            method,
            base: &self.gcp.config.storage_url,
            target: &format!("{bucket}/{key}"),
            headers,
            expires_secs: expires_in.as_secs(),
            now: Timestamp::now(),
        };
        signed_url(&self.gcp, &operation, request).await
    }
}

//! Addresses of files: signed ones for a while, and lasting ones for everybody.

use std::time::Duration;

use aws_sdk_s3::presigning::PresigningConfig;

use crate::clients::storage::s3::S3;
use crate::clients::storage::s3::error::failed;
use crate::clients::storage::{StorageError, input};

impl S3 {
    pub(super) async fn sign_download(
        &self,
        key: &str,
        valid_for: Duration,
    ) -> Result<String, StorageError> {
        let request = self
            .client
            .get_object()
            .bucket(&self.bucket)
            .key(key)
            .presigned(presigning(valid_for)?)
            .await
            .map_err(|error| failed("sign", &self.bucket, key, &error))?;
        Ok(request.uri().to_string())
    }

    pub(super) async fn sign_upload(
        &self,
        key: &str,
        content_type: &str,
        valid_for: Duration,
    ) -> Result<String, StorageError> {
        let request = self
            .client
            .put_object()
            .bucket(&self.bucket)
            .key(key)
            .content_type(content_type)
            .presigned(presigning(valid_for)?)
            .await
            .map_err(|error| failed("sign", &self.bucket, key, &error))?;
        Ok(request.uri().to_string())
    }

    /// Below `public_base_url` the bucket is left out, because such an address serves a single
    /// one.
    pub(super) fn lasting_address(&self, key: &str) -> String {
        if !self.public_base_url.is_empty() {
            return input::address(&self.public_base_url, key);
        }
        let (endpoint, bucket) = (&self.endpoint, &self.bucket);
        if self.path_style {
            return input::address(&format!("{endpoint}/{bucket}"), key);
        }
        let (scheme, host) = endpoint.split_once("://").unwrap_or(("https", endpoint));
        input::address(&format!("{scheme}://{bucket}.{host}"), key)
    }
}

/// Where Amazon's own S3 answers in this region.
pub(super) fn own_address(region: &str) -> String {
    format!("https://s3.{region}.{}", partition(region).1)
}

/// The name that AWS uses in resource names, and the domain, of a region's partition.
pub(super) fn partition(region: &str) -> (&'static str, &'static str) {
    if region.starts_with("cn-") {
        ("aws-cn", "amazonaws.com.cn")
    } else if region.starts_with("us-gov-") {
        ("aws-us-gov", "amazonaws.com")
    } else {
        ("aws", "amazonaws.com")
    }
}

fn presigning(valid_for: Duration) -> Result<PresigningConfig, StorageError> {
    PresigningConfig::expires_in(valid_for)
        .map_err(|error| StorageError::InvalidInput(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_region_belongs_to_its_partition() {
        assert_eq!(partition("eu-west-1"), ("aws", "amazonaws.com"));
        assert_eq!(partition("cn-north-1"), ("aws-cn", "amazonaws.com.cn"));
        assert_eq!(partition("us-gov-west-1"), ("aws-us-gov", "amazonaws.com"));
    }
}

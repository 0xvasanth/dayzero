//! Addresses of files: signed ones for a while, and lasting ones for everybody.

use std::time::Duration;

use aws_sdk_s3::presigning::PresigningConfig;

use crate::clients::storage::s3::S3;
use crate::clients::storage::s3::error::failed;
use crate::clients::storage::{StorageError, input};

/// How the regions of a partition of AWS begin, what resource names call it, and its domain, as
/// the SDK has them. All other regions belong to `aws`.
const PARTITIONS: [(&str, &str, &str); 7] = [
    ("cn-", "aws-cn", "amazonaws.com.cn"),
    ("eusc-", "aws-eusc", "amazonaws.eu"),
    ("us-gov-", "aws-us-gov", "amazonaws.com"),
    ("us-iso-", "aws-iso", "c2s.ic.gov"),
    ("us-isob-", "aws-iso-b", "sc2s.sgov.gov"),
    ("eu-isoe-", "aws-iso-e", "cloud.adc-e.uk"),
    ("us-isof-", "aws-iso-f", "csp.hci.ic.gov"),
];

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
    for (start, name, domain) in PARTITIONS {
        if region.starts_with(start) {
            return (name, domain);
        }
    }
    ("aws", "amazonaws.com")
}

fn presigning(valid_for: Duration) -> Result<PresigningConfig, StorageError> {
    PresigningConfig::expires_in(valid_for)
        .map_err(|error| StorageError::InvalidInput(error.to_string()))
}

#[cfg(test)]
mod tests {
    use aws_sdk_s3::config::endpoint::{DefaultResolver, Params, ResolveEndpoint};
    use futures::FutureExt;

    use super::*;

    #[test]
    fn each_region_belongs_to_its_partition() {
        for (region, name) in [
            ("eu-west-1", "aws"),
            ("cn-north-1", "aws-cn"),
            ("eusc-de-east-1", "aws-eusc"),
            ("us-gov-west-1", "aws-us-gov"),
            ("us-iso-east-1", "aws-iso"),
            ("us-isob-east-1", "aws-iso-b"),
            ("eu-isoe-west-1", "aws-iso-e"),
            ("us-isof-south-1", "aws-iso-f"),
        ] {
            assert_eq!(partition(region).0, name);
            // The SDK keeps its list to itself, but not the addresses that it makes from it.
            let params = Params::builder().region(region).build().unwrap();
            let sdk = DefaultResolver::new();
            let endpoint = ResolveEndpoint::resolve_endpoint(&sdk, &params);
            let endpoint = endpoint.now_or_never().unwrap().unwrap();
            assert_eq!(own_address(region), endpoint.url());
        }
    }
}

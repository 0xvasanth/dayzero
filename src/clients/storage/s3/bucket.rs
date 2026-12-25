//! The bucket itself.

use aws_sdk_s3::operation::create_bucket::CreateBucketError;
use aws_sdk_s3::types::{BucketLocationConstraint, CreateBucketConfiguration};

use crate::clients::storage::StorageError;
use crate::clients::storage::s3::S3;
use crate::clients::storage::s3::address::partition;
use crate::clients::storage::s3::error::failed;

impl S3 {
    /// Create the bucket unless it already exists. Fails if it belongs to another account or
    /// cannot be accessed. dayzero never does this on its own.
    pub async fn ensure_bucket(&self) -> Result<(), StorageError> {
        match self.find_bucket().await {
            Err(StorageError::MissingBucket(_)) => self.create_bucket().await,
            found => found,
        }
    }

    /// Let anyone read every file in the bucket. Replaces the bucket's current policy.
    pub async fn allow_public_read(&self) -> Result<(), StorageError> {
        let (bucket, partition) = (&self.bucket, partition(self.region()).0);
        let policy = serde_json::json!({
            "Version": "2012-10-17",
            "Statement": [{
                "Sid": "PublicReadGetObject",
                "Effect": "Allow",
                "Principal": "*",
                "Action": ["s3:GetObject"],
                "Resource": [format!("arn:{partition}:s3:::{bucket}/*")]
            }]
        });
        self.client
            .put_bucket_policy()
            .bucket(bucket)
            .policy(policy.to_string())
            .send()
            .await
            .map_err(|error| failed("set bucket policy", bucket, "", &error))?;
        tracing::info!(bucket, "applied public-read bucket policy");
        Ok(())
    }

    pub(super) async fn find_bucket(&self) -> Result<(), StorageError> {
        let request = self.client.head_bucket().bucket(&self.bucket);
        let found = request.send().await;
        found.map_err(|error| failed("find bucket", &self.bucket, "", &error))?;
        Ok(())
    }

    async fn create_bucket(&self) -> Result<(), StorageError> {
        let bucket = &self.bucket;
        let mut request = self.client.create_bucket().bucket(bucket);
        // S3 requires the region here everywhere except us-east-1, which rejects it.
        // `auto` is not an S3 region; some compatible stores use it.
        let region = self.region();
        if region != "us-east-1" && region != "auto" {
            request = request.create_bucket_configuration(
                CreateBucketConfiguration::builder()
                    .location_constraint(BucketLocationConstraint::from(region))
                    .build(),
            );
        }
        match request.send().await {
            Ok(_) => {
                tracing::info!(bucket, "created bucket");
                Ok(())
            }
            // Another instance created it after the check above.
            Err(error)
                if error
                    .as_service_error()
                    .is_some_and(CreateBucketError::is_bucket_already_owned_by_you) =>
            {
                Ok(())
            }
            Err(error) => Err(failed("create bucket", bucket, "", &error)),
        }
    }
}

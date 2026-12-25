//! Listing the objects of a bucket.

use serde::Deserialize;

use crate::clients::providers::gcp::GcpError;
use crate::clients::providers::gcp::error::read;
use crate::clients::storage::gcs::client::check_bucket;
use crate::clients::storage::gcs::resource::Resource;
use crate::clients::storage::gcs::{Gcs, ObjectPage};

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Listing {
    items: Vec<Resource>,
    next_page_token: Option<String>,
}

impl Gcs {
    /// List up to `limit` objects whose key starts with `prefix`, at most 1000 at a time.
    /// Start with no `cursor`, then pass the last page's `next`. A page can hold fewer
    /// objects, or none, and still not be the last.
    pub async fn list_objects(
        &self,
        bucket: &str,
        prefix: &str,
        cursor: Option<&str>,
        limit: u16,
    ) -> Result<ObjectPage, GcpError> {
        self.list(bucket, prefix, cursor, limit, false).await
    }

    /// Like [`list_objects`](Self::list_objects), with every version of each object that a
    /// bucket with versioning has kept.
    pub async fn list_versions(
        &self,
        bucket: &str,
        prefix: &str,
        cursor: Option<&str>,
        limit: u16,
    ) -> Result<ObjectPage, GcpError> {
        self.list(bucket, prefix, cursor, limit, true).await
    }

    async fn list(
        &self,
        bucket: &str,
        prefix: &str,
        cursor: Option<&str>,
        limit: u16,
        versions: bool,
    ) -> Result<ObjectPage, GcpError> {
        check_bucket(bucket)?;
        self.no_conditions()?;
        let operation = format!("list '{bucket}'");
        let limit = limit.clamp(1, 1000).to_string();
        let versions = versions.to_string();
        let mut query = vec![
            ("prefix", prefix),
            ("maxResults", &limit),
            ("versions", &versions),
        ];
        query.extend(cursor.map(|cursor| ("pageToken", cursor)));
        let response = self
            .gcp
            .get(self.bucket_url("storage", bucket))
            .query(&query)
            .send()
            .await
            .map_err(GcpError::http(&operation))?;
        let listing: Listing = read(&operation, response).await?;
        Ok(ObjectPage {
            objects: listing
                .items
                .into_iter()
                .map(|item| item.into_info(&operation))
                .collect::<Result<_, _>>()?,
            next: listing.next_page_token.filter(|next| !next.is_empty()),
        })
    }
}

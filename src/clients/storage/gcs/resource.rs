//! An object as the JSON API describes it.

use std::collections::BTreeMap;

use jiff::Timestamp;
use serde::Deserialize;

use crate::clients::providers::gcp::GcpError;
use crate::clients::storage::gcs::ObjectInfo;
use crate::clients::storage::gcs::checksum::parse_crc32c;

/// An object in the JSON API, which writes 64-bit numbers as text.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct Resource {
    name: String,
    size: String,
    content_type: Option<String>,
    cache_control: Option<String>,
    content_disposition: Option<String>,
    metadata: BTreeMap<String, String>,
    etag: Option<String>,
    generation: String,
    metageneration: String,
    md5_hash: Option<String>,
    crc32c: Option<String>,
    updated: Option<Timestamp>,
}

impl Resource {
    pub(super) fn into_info(self, operation: &str) -> Result<ObjectInfo, GcpError> {
        let (Ok(size), Ok(generation)) = (self.size.parse(), self.generation.parse()) else {
            return Err(GcpError::corrupt(
                operation,
                "the reply lacks the size or generation",
            ));
        };
        Ok(ObjectInfo {
            key: self.name,
            size,
            content_type: self.content_type,
            cache_control: self.cache_control,
            content_disposition: self.content_disposition,
            metadata: self.metadata,
            etag: self.etag,
            generation,
            metageneration: self.metageneration.parse().ok(),
            md5: self.md5_hash,
            last_modified: self.updated,
            crc32c: self.crc32c.as_deref().and_then(parse_crc32c),
        })
    }
}

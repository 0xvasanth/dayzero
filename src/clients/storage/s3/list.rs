//! Listing the files of a bucket.

use aws_sdk_s3::types::Object;

use crate::clients::storage::s3::S3;
use crate::clients::storage::s3::error::failed;
use crate::clients::storage::s3::object::{size, timestamp};
use crate::clients::storage::{FileInfo, FilePage, StorageError};

impl S3 {
    pub(super) async fn list_page(
        &self,
        prefix: &str,
        cursor: Option<&str>,
        limit: u16,
    ) -> Result<FilePage, StorageError> {
        let page = self
            .client
            .list_objects_v2()
            .bucket(&self.bucket)
            .prefix(prefix)
            .set_continuation_token(cursor.map(Into::into))
            .max_keys(i32::from(limit))
            .send()
            .await
            .map_err(|error| failed("list", &self.bucket, "", &error))?;
        let files = page.contents.unwrap_or_default().into_iter().map(info);
        Ok(FilePage::new(files.collect(), page.next_continuation_token))
    }
}

fn info(object: Object) -> FileInfo {
    FileInfo {
        last_modified: object.last_modified.as_ref().and_then(timestamp),
        ..FileInfo::new(object.key.unwrap_or_default(), size(object.size))
    }
}

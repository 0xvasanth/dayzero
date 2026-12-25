//! S3 as the storage of an app.

use std::time::Duration;

use async_trait::async_trait;

use crate::clients::storage::s3::S3;
use crate::clients::storage::{Content, FileInfo, FilePage, StorageError, StorageProvider};

#[async_trait]
impl StorageProvider for S3 {
    async fn put(&self, key: &str, content: Content) -> Result<(), StorageError> {
        self.upload(key, content).await
    }

    async fn read(&self, key: &str) -> Result<Content, StorageError> {
        self.open(key).await
    }

    async fn info(&self, key: &str) -> Result<FileInfo, StorageError> {
        self.look_up(key).await
    }

    async fn delete(&self, key: &str) -> Result<(), StorageError> {
        self.remove(key).await
    }

    async fn list(
        &self,
        prefix: &str,
        cursor: Option<&str>,
        limit: u16,
    ) -> Result<FilePage, StorageError> {
        self.list_page(prefix, cursor, limit).await
    }

    async fn download_url(&self, key: &str, valid_for: Duration) -> Result<String, StorageError> {
        self.sign_download(key, valid_for).await
    }

    async fn upload_url(
        &self,
        key: &str,
        content_type: &str,
        valid_for: Duration,
    ) -> Result<String, StorageError> {
        self.sign_upload(key, content_type, valid_for).await
    }

    fn public_url(&self, key: &str) -> Result<String, StorageError> {
        Ok(self.lasting_address(key))
    }

    async fn check(&self) -> Result<(), StorageError> {
        self.find_bucket().await
    }
}

//! A new, empty place for files at each provider, for the storage tests.
#![allow(dead_code, unreachable_pub)]

use dayzero::storage::Storage;

/// The settings for a bucket at the test server that stands in for S3.
#[cfg(feature = "s3")]
pub fn s3_section(endpoint: &str, bucket: &str) -> dayzero::config::StorageConfig {
    use dayzero::config::{AwsOverride, StorageConfig, StorageKind};
    StorageConfig {
        bucket: bucket.into(),
        path_style: true,
        aws: AwsOverride {
            endpoint: endpoint.into(),
            access_key: "test-key-id".into(),
            secret_key: "hunter2".into(),
            ..AwsOverride::default()
        },
        ..StorageConfig::new(StorageKind::S3)
    }
}

/// A client for this bucket, which need not exist. `None` if the test server is not running.
#[cfg(feature = "s3")]
pub async fn s3(bucket: &str) -> Option<dayzero::storage::S3> {
    let endpoint = crate::support::aws_endpoint();
    if !crate::support::available("S3", &endpoint).await {
        return None;
    }
    let section = s3_section(&endpoint, bucket);
    let shared = dayzero::config::Config::default();
    Some(
        dayzero::storage::S3::connect(&section, &shared)
            .await
            .unwrap(),
    )
}

/// Send bytes to an address without credentials. Returns the whole response.
pub async fn http(url: &str, method: &str, headers: &str, body: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let address = crate::support::host_port(url);
    let path = url.split_once(address).unwrap().1;
    let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
    let request = format!(
        "{method} {path} HTTP/1.0\r\nHost: {address}\r\nContent-Length: {}\r\n{headers}\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    response
}

/// Every key from `prefix` on, and how many files each page had.
pub async fn all_keys(files: &Storage, prefix: &str, limit: u16) -> (Vec<String>, Vec<usize>) {
    let (mut keys, mut sizes, mut cursor) = (Vec::new(), Vec::new(), None);
    loop {
        let page = files.list(prefix, cursor.as_deref(), limit).await.unwrap();
        sizes.push(page.files.len());
        keys.extend(page.files.into_iter().map(|file| file.key));
        cursor = page.next;
        if cursor.is_none() {
            return (keys, sizes);
        }
    }
}

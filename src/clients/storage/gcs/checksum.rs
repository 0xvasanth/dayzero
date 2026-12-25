//! Every upload and download is compared with its CRC32C checksum.

use base64::{Engine, engine::general_purpose::STANDARD};
use bytes::Bytes;
use crc32c::crc32c_append;
use futures::{Stream, TryStreamExt, stream};
use reqwest::header::HeaderMap;

use crate::clients::http::Response;
use crate::clients::providers::gcp::GcpError;

/// The body of a download, which ends in an error if the checksum does not match.
pub(super) fn verified(
    operation: String,
    response: Response,
) -> impl Stream<Item = Result<Bytes, GcpError>> + Send + use<> {
    let expected = checksum_header(response.headers());
    let body = Box::pin(response.stream());
    stream::try_unfold(
        (body, 0, operation),
        move |(mut body, checksum, operation)| async move {
            match body.try_next().await {
                Ok(Some(chunk)) => {
                    let checksum = crc32c_append(checksum, &chunk);
                    Ok(Some((chunk, (body, checksum, operation))))
                }
                Ok(None) if expected.is_some_and(|expected| expected != checksum) => Err(
                    GcpError::corrupt(&operation, "the contents do not match their checksum"),
                ),
                Ok(None) => Ok(None),
                Err(error) => Err(GcpError::Http { operation, error }),
            }
        },
    )
}

/// The value in `x-goog-hash: crc32c=...,md5=...`, which may also be two headers.
fn checksum_header(headers: &HeaderMap) -> Option<u32> {
    headers
        .get_all("x-goog-hash")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .find_map(|part| parse_crc32c(part.trim().strip_prefix("crc32c=")?))
}

/// Google writes the checksum as base64 of its four bytes, the highest first.
pub(super) fn parse_crc32c(text: &str) -> Option<u32> {
    let bytes = STANDARD.decode(text).ok()?;
    Some(u32::from_be_bytes(bytes.try_into().ok()?))
}

pub(super) fn write_crc32c(checksum: u32) -> String {
    STANDARD.encode(checksum.to_be_bytes())
}

//! What Google Cloud KMS answers.

use base64::{Engine, engine::general_purpose::STANDARD};
use crc32c::crc32c;
use serde::Deserialize;

use crate::clients::providers::gcp::GcpError;

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct EncryptReply {
    pub(super) name: String,
    pub(super) ciphertext: String,
    pub(super) ciphertext_crc32c: String,
    pub(super) verified_plaintext_crc32c: bool,
    pub(super) verified_additional_authenticated_data_crc32c: bool,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct DecryptReply {
    // Left out when the plaintext is empty.
    pub(super) plaintext: String,
    pub(super) plaintext_crc32c: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct KeyReply {
    pub(super) primary: KeyVersion,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct KeyVersion {
    pub(super) state: String,
}

/// Decode base64 and compare the checksum.
pub(super) fn decode(operation: &str, text: &str, checksum: &str) -> Result<Vec<u8>, GcpError> {
    let bytes = STANDARD
        .decode(text)
        .map_err(|_| GcpError::corrupt(operation, "the reply is not valid base64"))?;
    if checksum.parse() != Ok(crc32c(&bytes)) {
        return Err(GcpError::corrupt(
            operation,
            "the reply does not match its checksum",
        ));
    }
    Ok(bytes)
}

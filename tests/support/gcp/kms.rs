//! A stand-in for Google Cloud KMS. Its "encryption" reverses the bytes, and it keeps a
//! checksum of the associated data and of the key's name beside them.

use base64::{Engine, engine::general_purpose::STANDARD};
use crc32c::crc32c;
use serde_json::{Value, json};

use crate::server::{Recorded, Reply};

pub const KEY: &str = "projects/p1/locations/global/keyRings/r/cryptoKeys/k";
pub const OTHER: &str = "projects/p1/locations/global/keyRings/r/cryptoKeys/other";
pub const DISABLED: &str = "projects/p1/locations/global/keyRings/r/cryptoKeys/off";

pub fn answer(request: &Recorded) -> Reply {
    let path = request.path().trim_start_matches("/v1/");
    let (key, action) = path.split_once(':').unwrap_or((path, ""));
    let state = match key {
        KEY | OTHER => "ENABLED",
        DISABLED => "DISABLED",
        _ => return refusal(404, "NOT_FOUND"),
    };
    if action.is_empty() {
        return Reply::json(json!({ "name": key, "primary": { "state": state } }));
    }
    let body = request.json();
    let associated_data = checked(&body, "additionalAuthenticatedData");
    let bound_to = [associated_data, key.into()].concat();
    let seal = crc32c(&bound_to).to_be_bytes();
    if action == "encrypt" {
        let mut sealed = seal.to_vec();
        sealed.extend(checked(&body, "plaintext").iter().rev());
        return Reply::json(json!({
            "name": format!("{key}/cryptoKeyVersions/3"),
            "ciphertext": STANDARD.encode(&sealed),
            "ciphertextCrc32c": crc32c(&sealed).to_string(),
            "verifiedPlaintextCrc32c": true,
            "verifiedAdditionalAuthenticatedDataCrc32c": true,
        }));
    }
    let sealed = checked(&body, "ciphertext");
    let Some(reversed) = sealed.strip_prefix(&seal) else {
        return refusal(400, "INVALID_ARGUMENT");
    };
    let plaintext: Vec<u8> = reversed.iter().rev().copied().collect();
    let mut reply = json!({ "plaintextCrc32c": crc32c(&plaintext).to_string() });
    if !plaintext.is_empty() {
        reply["plaintext"] = json!(STANDARD.encode(&plaintext));
    }
    Reply::json(reply)
}

/// The bytes of a field, which must match the checksum beside it.
fn checked(body: &Value, field: &str) -> Vec<u8> {
    let bytes = STANDARD.decode(body[field].as_str().unwrap()).unwrap();
    let sum = body[format!("{field}Crc32c")].as_str().unwrap();
    assert_eq!(sum.parse(), Ok(crc32c(&bytes)), "{field}");
    bytes
}

fn refusal(status: u16, code: &str) -> Reply {
    let error = json!({ "code": status, "status": code, "message": "Refused" });
    Reply::json(json!({ "error": error })).with_status(status)
}

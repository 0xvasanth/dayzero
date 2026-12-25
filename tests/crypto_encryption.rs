//! Encryption, key rotation and HMAC, against vectors made with OpenSSL.
#![cfg(feature = "crypto")]

use dayzero::config::Loader;
use dayzero::security::{
    CryptoConfig, CryptoError, Key, KeyRing, constant_time_eq, hmac_sha256, hmac_sha256_hex,
    verify_hmac_sha256, verify_hmac_sha256_hex,
};

const OLD: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";
const NEW: &str = "Hx4dHBsaGRgXFhUUExIREA8ODQwLCgkIBwYFBAMCAQA=";

fn ring(id: &str, key: &str) -> KeyRing {
    KeyRing::from_key(Key::from_base64(id, key).unwrap())
}

#[test]
fn round_trips_empty_and_binary_data() {
    let keys = ring("a", OLD);
    for plaintext in [&b""[..], b"x", &[0, 255, 128, 7], &[9; 100_000]] {
        let sealed = keys.encrypt(plaintext, b"ctx").unwrap();
        assert_eq!(keys.decrypt(&sealed, b"ctx").unwrap(), plaintext);
    }
}

#[test]
fn equal_plaintexts_do_not_look_equal() {
    let keys = ring("a", OLD);
    let first = keys.encrypt(b"same", b"").unwrap();
    assert_ne!(first, keys.encrypt(b"same", b"").unwrap());
}

#[test]
fn a_change_to_any_byte_or_a_cut_at_any_point_is_refused() {
    let keys = ring("a", OLD);
    let sealed = keys.encrypt(b"pay 10", b"ctx").unwrap();
    for i in 0..sealed.len() {
        let mut changed = sealed.clone();
        changed[i] ^= 1;
        assert!(keys.decrypt(&changed, b"ctx").is_err(), "byte {i}");
        assert!(keys.decrypt(&sealed[..i], b"ctx").is_err(), "cut at {i}");
    }
}

#[test]
fn another_context_is_refused() {
    let keys = ring("a", OLD);
    let sealed = keys.encrypt(b"secret", b"users/1").unwrap();
    for context in [&b"users/2"[..], b"", b"users/11"] {
        assert_eq!(
            keys.decrypt(&sealed, context),
            Err(CryptoError::Authentication)
        );
    }
}

/// The key ID is authenticated, so relabelling a ciphertext fails even when both IDs
/// hold the same key bytes.
#[test]
fn the_key_id_cannot_be_swapped() {
    let keys = ring("a", OLD)
        .with_previous(Key::from_base64("b", OLD).unwrap())
        .unwrap();
    let mut sealed = keys.encrypt(b"secret", b"").unwrap();
    assert_eq!(sealed[2], b'a');
    sealed[2] = b'b';
    assert_eq!(keys.decrypt(&sealed, b""), Err(CryptoError::Authentication));
}

#[test]
fn rotation_keeps_old_data_readable_until_the_key_is_dropped() {
    let stored = ring("old", OLD).encrypt_to_string(b"secret", b"").unwrap();
    let rotated = KeyRing::new(&CryptoConfig {
        key_id: "new".into(),
        key: NEW.into(),
        previous_keys: vec![format!("old:{OLD}")],
    })
    .unwrap();
    assert_eq!(
        rotated.decrypt_from_string(&stored, b"").unwrap(),
        b"secret"
    );

    let fresh = rotated.encrypt_to_string(b"secret", b"").unwrap();
    assert!(ring("new", NEW).decrypt_from_string(&fresh, b"").is_ok());
    assert_eq!(
        ring("new", NEW).decrypt_from_string(&stored, b""),
        Err(CryptoError::UnknownKey("old".into()))
    );
}

#[test]
fn an_unknown_version_and_foreign_text_are_reported_as_such() {
    let keys = ring("a", OLD);
    let mut sealed = keys.encrypt(b"x", b"").unwrap();
    sealed[0] = 2;
    assert_eq!(
        keys.decrypt(&sealed, b""),
        Err(CryptoError::UnsupportedVersion(2))
    );
    assert_eq!(
        keys.decrypt_from_string("not base64!", b""),
        Err(CryptoError::Malformed)
    );
}

#[test]
fn weak_or_malformed_keys_are_refused() {
    assert_eq!(
        Key::from_bytes("a", &[1; 16]).unwrap_err(),
        CryptoError::KeyLength { actual: 16 }
    );
    assert_eq!(
        Key::from_base64("a", "%%%").unwrap_err(),
        CryptoError::KeyEncoding
    );
    for id in ["", "has space", "ünicode", &"x".repeat(65)] {
        assert_eq!(
            Key::from_bytes(id, &[1; 32]).unwrap_err(),
            CryptoError::InvalidKeyId
        );
    }
    assert!(Key::from_passphrase("a", "short", &[1; 16]).is_err());
    assert!(Key::from_passphrase("a", "long enough passphrase", &[1; 15]).is_err());
    assert_eq!(
        ring("a", OLD)
            .with_previous(Key::from_base64("a", NEW).unwrap())
            .unwrap_err(),
        CryptoError::DuplicateKeyId("a".into())
    );
}

#[test]
fn settings_load_from_the_environment_and_errors_name_them_without_the_key() {
    #[derive(serde::Deserialize)]
    struct App {
        crypto: CryptoConfig,
    }
    let app: App = Loader::new("MYAPP")
        .vars([
            ("MYAPP_CRYPTO_KEY_ID", "new"),
            ("MYAPP_CRYPTO_KEY", NEW),
            (
                "MYAPP_CRYPTO_PREVIOUS_KEYS",
                &format!("old:{OLD},older:{OLD}"),
            ),
        ])
        .load()
        .unwrap();
    KeyRing::new(&app.crypto).unwrap();

    let missing = KeyRing::new(&CryptoConfig::default()).unwrap_err();
    assert!(missing.to_string().starts_with("key:"), "{missing}");
    let bare = KeyRing::new(&CryptoConfig {
        key: NEW.into(),
        previous_keys: vec![OLD.into()],
        ..Default::default()
    })
    .unwrap_err()
    .to_string();
    assert!(
        bare.starts_with("previous_keys:") && !bare.contains(OLD),
        "{bare}"
    );
}

#[test]
fn debug_output_hides_keys() {
    let config = CryptoConfig {
        key: NEW.into(),
        previous_keys: vec![format!("old:{OLD}")],
        ..Default::default()
    };
    let text = format!("{config:?} {:?}", KeyRing::new(&config).unwrap());
    assert!(!text.contains(NEW) && !text.contains(OLD), "{text}");
    assert!(
        !text.contains("31, 30, 29") && !text.contains("0, 1, 2"),
        "{text}"
    );
}

#[test]
fn hmac_matches_openssl_and_rejects_everything_else() {
    let (key, body) = (b"webhook secret", b"{\"event\":\"paid\"}");
    let hex = "045bcf6e72f6c800db13e1056828f5c1e9ae8cab27d673f3376243082985a35a";
    assert_eq!(hmac_sha256_hex(key, body).unwrap(), hex);
    assert!(verify_hmac_sha256_hex(key, body, hex));
    assert!(verify_hmac_sha256_hex(key, body, &hex.to_uppercase()));

    let signature = hmac_sha256(key, body).unwrap();
    assert!(verify_hmac_sha256(key, body, &signature));
    assert!(!verify_hmac_sha256(b"other secret", body, &signature));
    assert!(!verify_hmac_sha256(key, b"{}", &signature));
    assert!(!verify_hmac_sha256(key, body, &signature[..31]));
    assert!(!verify_hmac_sha256(key, body, &[]));
    assert!(!verify_hmac_sha256_hex(key, body, "zz"));
}

/// An unset secret must not turn into a signature anyone can make.
#[test]
fn an_empty_hmac_key_never_verifies() {
    assert_eq!(hmac_sha256(b"", b"x"), Err(CryptoError::EmptyHmacKey));
    assert!(!verify_hmac_sha256(b"", b"x", &[0; 32]));
}

#[test]
fn constant_time_eq_compares_content_and_length() {
    assert!(constant_time_eq(b"abc", b"abc"));
    assert!(!constant_time_eq(b"abc", b"abd"));
    assert!(!constant_time_eq(b"abc", b"ab"));
}

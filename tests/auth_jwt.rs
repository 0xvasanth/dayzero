//! Issuing and checking tokens, including the ways an attacker would forge one.
#![cfg(feature = "auth")]

#[path = "support/auth/node_tokens.rs"]
mod node_tokens;

use aws_lc_rs::encoding::AsDer as _;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{self, EcdsaKeyPair, KeyPair as _, RsaPublicKeyComponents};
use base64::Engine as _;
use dayzero::Error;
use dayzero::auth::{Claims, Jwt, JwtConfig, JwtError, JwtKey, JwtKeys};
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

const RSA: &str = include_str!("support/auth/rsa.pem");
const RSA_PUBLIC: &str = include_str!("support/auth/rsa.pub.pem");
const P256: &str = include_str!("support/auth/p256.pem");
const P256_PUBLIC: &str = include_str!("support/auth/p256.pub.pem");
const ED25519: &str = include_str!("support/auth/ed25519.pem");
const ED25519_PUBLIC: &str = include_str!("support/auth/ed25519.pub.pem");
const SECRET: &str = "0123456789abcdef0123456789abcdef";
const FAR: u64 = 4_102_444_800;

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Role {
    role: String,
}

fn admin() -> Role {
    Role {
        role: "admin".into(),
    }
}

fn config(key: &str) -> JwtConfig {
    JwtConfig {
        key_id: "k".into(),
        key: key.into(),
        issuer: "https://issuer.test".into(),
        audience: "app".into(),
        ..Default::default()
    }
}

fn jwt(key: &str) -> Jwt {
    Jwt::new(&config(key)).unwrap()
}

fn check(jwt: &Jwt, token: &str) -> Result<Claims, JwtError> {
    jwt.verify_access(token)
}

fn good_claims() -> Value {
    json!({"iss": "https://issuer.test", "aud": "app", "sub": "u", "exp": FAR})
}

/// A token made outside the library, so that it can break every rule.
fn forge(algorithm: Algorithm, typ: &str, kid: Option<&str>, claims: &Value, key: &[u8]) -> String {
    let mut header = Header::new(algorithm);
    header.typ = Some(typ.into());
    header.kid = kid.map(Into::into);
    encode(&header, claims, &EncodingKey::from_secret(key).unwrap()).unwrap()
}

fn forge_hs(claims: &Value) -> String {
    forge(
        Algorithm::HS256,
        "at+jwt",
        Some("k"),
        claims,
        SECRET.as_bytes(),
    )
}

#[test]
fn every_algorithm_round_trips_and_accepts_tokens_from_another_implementation() {
    for (private, public, algorithm, foreign) in [
        (RSA, RSA_PUBLIC, "RS256", node_tokens::RS256),
        (P256, P256_PUBLIC, "ES256", node_tokens::ES256),
        (ED25519, ED25519_PUBLIC, "EdDSA", node_tokens::EDDSA),
        (SECRET, SECRET, "HS256", node_tokens::HS256),
    ] {
        let issuer = jwt(private);
        // A service that has only the public key can verify but not issue.
        let verifier = jwt(public);
        let token = issuer.issue_access("user-1", &admin()).unwrap();
        for token in [token.as_str(), foreign] {
            let claims = verifier.verify_access::<Role>(token).unwrap();
            assert_eq!(claims.sub, "user-1", "{algorithm}");
            assert_eq!(claims.custom, admin());
        }
        if public != SECRET {
            assert_eq!(verifier.issue_access("u", &()), Err(JwtError::CannotSign));
        }
        let header = jsonwebtoken::decode_header(&token).unwrap();
        assert_eq!(header.alg, algorithm.parse().unwrap());
        assert_eq!(header.kid.as_deref(), Some("k"));
    }
}

#[test]
fn access_and_refresh_tokens_are_not_interchangeable() {
    let jwt = jwt(SECRET);
    let pair = jwt.issue_pair("u", &admin()).unwrap();
    assert_eq!(pair.expires_in, 900);
    assert!(jwt.verify_access::<Role>(&pair.access_token).is_ok());
    assert_eq!(check(&jwt, &pair.refresh_token), Err(JwtError::WrongKind));
    assert_eq!(
        jwt.verify_refresh::<Value>(&pair.access_token),
        Err(JwtError::WrongKind)
    );
    let refresh = jwt
        .verify_refresh::<Map<String, Value>>(&pair.refresh_token)
        .unwrap();
    assert!(!refresh.custom.contains_key("role"));
    // An ID token or a bare JWT signed with the same key is neither.
    let other = forge(
        Algorithm::HS256,
        "JWT",
        Some("k"),
        &good_claims(),
        SECRET.as_bytes(),
    );
    assert_eq!(check(&jwt, &other), Err(JwtError::WrongKind));
}

/// The classic attack: sign with HS256, using the RSA public key as the secret.
#[test]
fn a_public_key_cannot_be_used_as_an_hmac_secret() {
    for (private, public) in [
        (RSA, RSA_PUBLIC),
        (P256, P256_PUBLIC),
        (ED25519, ED25519_PUBLIC),
    ] {
        for secret in [public, public.trim()] {
            for kid in [Some("k"), None] {
                let token = forge(
                    Algorithm::HS256,
                    "at+jwt",
                    kid,
                    &good_claims(),
                    secret.as_bytes(),
                );
                assert_eq!(check(&jwt(private), &token), Err(JwtError::WrongAlgorithm));
            }
        }
    }
}

#[test]
fn a_ring_with_a_secret_and_a_public_key_keeps_their_algorithms_apart() {
    let keys = JwtKeys::new(JwtKey::from_private_pem("rsa", RSA).unwrap())
        .with_previous(JwtKey::from_secret("hs", SECRET.as_bytes()).unwrap())
        .unwrap();
    let jwt = Jwt::with_keys(keys, &config("")).unwrap();
    let token = forge(
        Algorithm::HS256,
        "at+jwt",
        Some("rsa"),
        &good_claims(),
        SECRET.as_bytes(),
    );
    assert_eq!(check(&jwt, &token), Err(JwtError::WrongAlgorithm));
    let token = forge(
        Algorithm::HS512,
        "at+jwt",
        Some("hs"),
        &good_claims(),
        SECRET.as_bytes(),
    );
    assert_eq!(check(&jwt, &token), Err(JwtError::WrongAlgorithm));
}

#[test]
fn unsigned_tampered_and_malformed_tokens_are_refused() {
    let b64 =
        |value: &Value| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(value.to_string());
    let jwt = jwt(SECRET);
    for alg in ["none", "None", ""] {
        let header = b64(&json!({"alg": alg, "typ": "at+jwt", "kid": "k"}));
        let token = format!("{header}.{}.", b64(&good_claims()));
        assert_eq!(check(&jwt, &token), Err(JwtError::Malformed), "{alg}");
    }

    let token = jwt.issue_access("u", &admin()).unwrap();
    let parts: Vec<_> = token.split('.').collect();
    let mut claims = good_claims();
    claims["role"] = "root".into();
    let changed = format!("{}.{}.{}", parts[0], b64(&claims), parts[2]);
    assert_eq!(check(&jwt, &changed), Err(JwtError::BadSignature));
    let unsigned = format!("{}.{}.", parts[0], parts[1]);
    assert_eq!(check(&jwt, &unsigned), Err(JwtError::BadSignature));

    for text in ["", "a", "a.b", "a.b.c", "....", &"a".repeat(100_000)] {
        assert_eq!(check(&jwt, text), Err(JwtError::Malformed));
    }
}

#[test]
fn time_claims_are_enforced_with_the_configured_leeway() {
    let now = jsonwebtoken::get_current_timestamp();
    let jwt = jwt(SECRET);
    let with = |name: &str, value: Value| {
        let mut claims = good_claims();
        claims[name] = value;
        check(&jwt, &forge_hs(&claims)).map(|_| ())
    };
    assert_eq!(with("exp", json!(now - 20)), Ok(()));
    assert_eq!(with("exp", json!(now - 40)), Err(JwtError::Expired));
    assert_eq!(with("nbf", json!(now + 20)), Ok(()));
    assert_eq!(with("nbf", json!(now + 60)), Err(JwtError::NotYetValid));
    // A claim of the wrong type must not count as absent.
    for name in ["exp", "nbf"] {
        assert_eq!(
            with(name, json!("9999999999")),
            Err(JwtError::InvalidClaim(name.into()))
        );
    }
    assert_eq!(
        with("exp", Value::Null),
        Err(JwtError::InvalidClaim("exp".into()))
    );
}

#[test]
fn issuer_audience_and_subject_must_be_present_and_right() {
    let jwt = jwt(SECRET);
    let with = |name: &str, value: Value| {
        let mut claims = good_claims();
        claims[name] = value;
        check(&jwt, &forge_hs(&claims)).map(|_| ())
    };
    assert_eq!(
        with("iss", json!("https://evil.test")),
        Err(JwtError::WrongIssuer)
    );
    assert_eq!(with("aud", json!("other")), Err(JwtError::WrongAudience));
    assert_eq!(with("aud", json!(["other", "app"])), Ok(()));
    for name in ["iss", "aud", "sub"] {
        assert_eq!(
            with(name, Value::Null),
            Err(JwtError::InvalidClaim(name.into()))
        );
    }
    assert_eq!(
        with("sub", json!("")),
        Err(JwtError::InvalidClaim("sub".into()))
    );
}

#[test]
fn accepting_any_audience_must_be_asked_for() {
    let setting = |config: &JwtConfig| match Jwt::new(config) {
        Err(JwtError::InvalidConfig { setting, .. }) => setting,
        other => panic!("{other:?}"),
    };
    let mut settings = config(SECRET);
    settings.audience = String::new();
    assert_eq!(setting(&settings), "audience");
    settings.skip_audience = true;
    let jwt = Jwt::new(&settings).unwrap();
    assert!(check(&jwt, &forge_hs(&good_claims())).is_ok());
    // Both at once is a contradiction, not a silent skip.
    settings.audience = "app".into();
    assert_eq!(setting(&settings), "skip_audience");
}

#[test]
fn rotation_accepts_old_tokens_until_the_key_is_dropped() {
    let old_token = jwt(SECRET).issue_access("u", &()).unwrap();
    let mut settings = config(P256);
    settings.key_id = "new".into();
    settings.previous_keys = vec![format!("k:{SECRET}")];
    let rotated = Jwt::new(&settings).unwrap();
    assert!(check(&rotated, &old_token).is_ok());

    let new_token = rotated.issue_access("u", &()).unwrap();
    settings.previous_keys.clear();
    let finished = Jwt::new(&settings).unwrap();
    assert!(check(&finished, &new_token).is_ok());
    assert_eq!(check(&finished, &old_token), Err(JwtError::UnknownKey));
}

/// Tokens made before key IDs were introduced.
#[test]
fn a_token_without_a_key_id_is_tried_against_every_key() {
    let mut settings = config(P256);
    settings.key_id = "new".into();
    settings.previous_keys = vec![
        "a:ffffffffffffffffffffffffffffffff".into(),
        format!("b:{SECRET}"),
    ];
    let jwt = Jwt::new(&settings).unwrap();
    let token = |key: &[u8]| forge(Algorithm::HS256, "at+jwt", None, &good_claims(), key);
    assert!(check(&jwt, &token(SECRET.as_bytes())).is_ok());
    assert_eq!(check(&jwt, &token(&[7; 32])), Err(JwtError::BadSignature));
}

#[test]
fn the_jwks_holds_public_keys_only() {
    let keys = JwtKeys::new(JwtKey::from_private_pem("rsa", RSA).unwrap())
        .with_previous(JwtKey::from_private_pem("ec", P256).unwrap())
        .unwrap()
        .with_previous(JwtKey::from_public_pem("ed", ED25519_PUBLIC).unwrap())
        .unwrap()
        .with_previous(JwtKey::from_secret("hs", SECRET.as_bytes()).unwrap())
        .unwrap();
    let jwks = keys.jwks();
    let summary: Vec<_> = jwks["keys"]
        .as_array()
        .unwrap()
        .iter()
        .map(|key| {
            assert_eq!(key["use"], "sig");
            for private in ["d", "p", "q", "dp", "dq", "qi", "k"] {
                assert!(key.get(private).is_none(), "{private} was published");
            }
            (key["kid"].as_str().unwrap(), key["alg"].as_str().unwrap())
        })
        .collect();
    assert_eq!(
        summary,
        [("rsa", "RS256"), ("ec", "ES256"), ("ed", "EdDSA")]
    );
}

#[test]
fn weak_and_unsupported_keys_are_refused_by_name() {
    let refused = |key: Result<JwtKey, JwtError>| {
        assert!(matches!(key, Err(JwtError::InvalidKey { .. })), "{key:?}");
    };
    refused(JwtKey::from_secret("k", &[7; 31]));
    refused(JwtKey::from_private_pem(
        "k",
        include_str!("support/auth/rsa1024.pem"),
    ));
    refused(JwtKey::from_private_pem(
        "k",
        include_str!("support/auth/p384.pem"),
    ));
    refused(JwtKey::from_private_pem("k", RSA_PUBLIC));
    refused(JwtKey::from_public_pem("k", RSA));
    refused(JwtKey::from_public_pem(
        "k",
        include_str!("support/auth/rsa1024.pub.pem"),
    ));
    refused(JwtKey::from_public_pem("k", "nonsense"));
    refused(JwtKey::from_secret("", SECRET.as_bytes()));

    for (key, previous, setting) in [
        ("", vec![], "key"),
        ("short", vec![], "key"),
        (SECRET, vec![SECRET.to_owned()], "previous_keys"),
        (SECRET, vec![format!("k:{SECRET}")], "previous_keys"),
        (SECRET, vec!["old:short".to_owned()], "previous_keys"),
    ] {
        let mut settings = config(key);
        settings.previous_keys = previous;
        let error = Jwt::new(&settings).unwrap_err().to_string();
        assert!(error.starts_with(&format!("{setting}:")), "{error}");
        assert!(!error.contains(SECRET), "{error}");
    }
}

fn pem(kind: &str, der: &[u8]) -> String {
    let text = base64::engine::general_purpose::STANDARD.encode(der);
    format!("-----BEGIN {kind}-----\n{text}\n-----END {kind}-----\n")
}

/// The public key with this modulus. Nobody can sign for it, which does not matter here.
fn rsa_public(modulus: &[u8]) -> String {
    let key = RsaPublicKeyComponents {
        n: modulus,
        e: [1, 0, 1].as_slice(),
    };
    pem("PUBLIC KEY", key.as_der().unwrap().as_ref())
}

/// Such a key would start the app and then refuse every token, as if their signatures were wrong.
#[test]
fn a_key_that_no_token_can_match_stops_the_start() {
    let mut unusable = Vec::new();
    // secp256k1 has keys of the same length as P-256.
    for curve in [
        &signature::ECDSA_P256K1_SHA256_FIXED_SIGNING,
        &signature::ECDSA_P384_SHA384_FIXED_SIGNING,
        &signature::ECDSA_P521_SHA512_FIXED_SIGNING,
    ] {
        let private = EcdsaKeyPair::generate_pkcs8(curve, &SystemRandom::new()).unwrap();
        let pair = EcdsaKeyPair::from_pkcs8(curve, private.as_ref()).unwrap();
        unusable.push(pem("PRIVATE KEY", private.as_ref()));
        let public = pair.public_key().as_der().unwrap();
        unusable.push(pem("PUBLIC KEY", public.as_ref()));
    }
    // X25519, which agrees on secrets and signs nothing.
    let x25519 = [
        b"\x30\x2a\x30\x05\x06\x03\x2b\x65\x6e\x03\x21\0",
        [9; 32].as_slice(),
    ];
    unusable.push(pem("PUBLIC KEY", &x25519.concat()));
    // RSA of 2047 and of 8200 bits: one too few, and more than signatures are checked with.
    let mut one_bit_short = [0xff; 256];
    one_bit_short[0] = 0x7f;
    unusable.push(rsa_public(&one_bit_short));
    unusable.push(rsa_public(&[0xff; 1025]));

    for key in unusable {
        for (setting, settings) in [
            ("key", config(&key)),
            (
                "previous_keys",
                JwtConfig {
                    previous_keys: vec![format!("old:{key}")],
                    ..config(SECRET)
                },
            ),
        ] {
            let error = match Jwt::new(&settings) {
                Err(error) => error.to_string(),
                Ok(_) => panic!("{setting} takes {key}"),
            };
            assert!(error.starts_with(&format!("{setting}: ")), "{error}");
            assert!(error.contains("P-256"), "says what is supported: {error}");
        }
    }
    // The limits themselves are fine.
    for bytes in [256, 1024] {
        JwtKey::from_public_pem("k", &rsa_public(&vec![0xff; bytes])).unwrap();
    }
}

/// As a shared secret, a public key would let everyone who knows it sign tokens.
#[test]
fn a_pem_is_never_taken_for_a_shared_secret() {
    for pem in [RSA, RSA_PUBLIC, P256_PUBLIC, ED25519_PUBLIC] {
        let result = JwtKey::from_secret("k", pem.as_bytes());
        assert!(matches!(result, Err(JwtError::InvalidKey { .. })));
    }
    // The same key in JSON, as a provider publishes it.
    let jwks = JwtKeys::new(JwtKey::from_public_pem("k", P256_PUBLIC).unwrap()).jwks();
    let jwk = jwks["keys"][0].to_string();
    let escaped = jwk.replace('"', "\\\"");
    for json in [jwk, escaped, format!("{jwks:#}")] {
        let error = Jwt::new(&config(&json)).unwrap_err().to_string();
        assert!(error.starts_with("key: "), "{error}");
    }
    // Quoted, as some tools pass on the values of an environment file.
    let quoted = format!("\"{}\"", P256_PUBLIC.replace('\n', "\\n"));
    let verifier = jwt(&quoted);
    assert!(check(&verifier, node_tokens::ES256).is_ok());
    let forged = forge(
        Algorithm::HS256,
        "at+jwt",
        Some("k"),
        &good_claims(),
        quoted.as_bytes(),
    );
    assert_eq!(check(&verifier, &forged), Err(JwtError::WrongAlgorithm));
}

/// `from_private_pem` takes two texts, and it is easy to swap them.
#[test]
fn a_key_passed_as_the_id_is_not_quoted_in_the_error() {
    for pem in [RSA, P256, ED25519] {
        let error = JwtKey::from_private_pem(pem, "k").unwrap_err();
        let body = pem.lines().nth(1).unwrap();
        assert!(!format!("{error} {error:?}").contains(body), "{error}");
    }
}

#[test]
fn a_pem_from_an_environment_variable_may_escape_its_line_breaks() {
    let jwt = jwt(&P256.replace('\n', "\\n"));
    assert!(check(&jwt, node_tokens::ES256).is_ok());
}

#[test]
fn standard_claims_cannot_be_overridden() {
    let jwt = jwt(SECRET);
    for name in ["sub", "exp", "iss", "aud", "iat", "nbf", "jti"] {
        assert_eq!(
            jwt.issue_access("u", &json!({ name: "x" })),
            Err(JwtError::ReservedClaim(name.into()))
        );
    }
    assert_eq!(
        jwt.issue_access("u", &[1]),
        Err(JwtError::ClaimsNotAnObject)
    );
    assert!(jwt.issue_access("", &()).is_err());
}

#[test]
fn error_responses_are_401_for_bad_tokens_and_500_for_our_mistakes() {
    let status = |error: JwtError| Error::from(error).status;
    assert_eq!(status(JwtError::Expired), 401);
    assert_eq!(status(JwtError::BadSignature), 401);
    assert_eq!(status(JwtError::CannotSign), 500);
    // The caller does not learn which check failed.
    assert_eq!(
        Error::from(JwtError::BadSignature).message,
        Error::from(JwtError::WrongIssuer).message
    );
}

#[test]
fn debug_output_hides_keys_and_tokens() {
    let mut settings = config(SECRET);
    settings.previous_keys = vec![format!("old:{}", SECRET.to_uppercase())];
    let jwt = Jwt::new(&settings).unwrap();
    let pair = jwt.issue_pair("u", &()).unwrap();
    let text = format!("{settings:?} {jwt:?} {pair:?}");
    for secret in [
        SECRET,
        &SECRET.to_uppercase(),
        &pair.access_token,
        &pair.refresh_token,
    ] {
        assert!(!text.contains(secret), "{text}");
    }
}

//! Password hashing, old hashes and behaviour under load.
#![cfg(feature = "auth")]

use std::time::Duration;

use dayzero::auth::{PasswordConfig, PasswordError, Passwords};

/// `argon2id`, 64 MiB, 3 passes, 4 lanes, made with OpenSSL.
const FOREIGN: &str = "$argon2id$v=19$m=65536,t=3,p=4$MDEyMzQ1Njc4OWFiY2RlZg$UiBIPUuhY3xdXfQ7N3p/au05phWWk9ACmj5PdtUGaas";

#[tokio::test]
async fn hashes_verify_and_are_salted() {
    let passwords = Passwords::default();
    let hash = passwords.hash("correct horse").await.unwrap();
    assert!(
        hash.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"),
        "{hash}"
    );
    assert_ne!(hash, passwords.hash("correct horse").await.unwrap());
    assert!(passwords.verify("correct horse", &hash).await.unwrap());
    for wrong in ["", "correct hors", "Correct horse", "correct horse "] {
        assert!(!passwords.verify(wrong, &hash).await.unwrap(), "{wrong:?}");
    }
    assert!(!passwords.is_outdated(&hash));
}

#[tokio::test]
async fn hashes_with_other_settings_verify_and_are_reported_as_outdated() {
    let passwords = Passwords::default();
    assert!(
        passwords
            .verify("correct horse battery", FOREIGN)
            .await
            .unwrap()
    );
    assert!(!passwords.verify("other", FOREIGN).await.unwrap());
    assert!(passwords.is_outdated(FOREIGN));

    let stronger = Passwords::new(&PasswordConfig {
        iterations: 3,
        ..Default::default()
    })
    .unwrap();
    let hash = passwords.hash("x").await.unwrap();
    assert!(stronger.verify("x", &hash).await.unwrap());
    assert!(stronger.is_outdated(&hash));
}

#[tokio::test]
async fn unreadable_hashes_are_an_error_and_not_a_wrong_password() {
    let passwords = Passwords::default();
    for hash in [
        "",
        "plaintext",
        "$2b$12$abcdefghijklmnopqrstuv",
        "$argon2id$v=19$m=1",
    ] {
        assert_eq!(
            passwords.verify("x", hash).await,
            Err(PasswordError::InvalidHash),
            "{hash:?}"
        );
        assert!(passwords.is_outdated(hash));
    }
    let long = "x".repeat(4097);
    assert_eq!(passwords.hash(&long).await, Err(PasswordError::TooLong));
    // The caller chose that password, but nobody chose a hash that cannot be read.
    let status = |error: PasswordError| dayzero::Error::from(error).status;
    assert_eq!(status(PasswordError::TooLong), 422);
    assert_eq!(status(PasswordError::InvalidHash), 500);
}

#[test]
fn settings_weaker_than_owasp_recommends_are_refused() {
    let new = |memory_kib, iterations, max_concurrent| {
        Passwords::new(&PasswordConfig {
            memory_kib,
            iterations,
            max_concurrent,
        })
    };
    for (memory, iterations) in [
        (47_104, 1),
        (19_456, 2),
        (12_288, 3),
        (9_216, 4),
        (7_168, 5),
    ] {
        assert!(new(memory, iterations, 1).is_ok(), "{memory}");
        assert!(new(memory, iterations - 1, 1).is_err(), "{memory}");
        assert!(new(memory - 1, iterations, 1).is_err(), "{memory}");
    }
    assert!(new(19_456, 2, 0).is_err());
}

/// On a runtime with one thread, a blocking hash would stop the timer.
#[tokio::test(flavor = "current_thread")]
async fn hashing_leaves_the_runtime_free() {
    let passwords = Passwords::default();
    let work = tokio::spawn(async move {
        futures::future::join_all((0..8).map(|_| passwords.hash("x"))).await
    });
    let mut ticks = 0;
    while !work.is_finished() {
        tokio::time::sleep(Duration::from_millis(1)).await;
        ticks += 1;
    }
    assert!(work.await.unwrap().iter().all(Result::is_ok));
    assert!(ticks > 5, "the runtime only ran {ticks} times");
}

//! Nothing secret reaches logs through `Debug` or `redact_url`.

use dayzero::config::{
    AwsOverride, DatabaseConfig, Loader, RedisConfig, StorageConfig, StorageKind, redact_url,
};

#[test]
fn passwords_are_hidden_whatever_they_contain() {
    for password in [
        "secret",
        "se@cret",
        "se:cret",
        "se/cret",
        "s@e:c/r@et",
        "a?b#c",
        "pa://ss",
    ] {
        assert_eq!(
            redact_url(&format!(
                "postgres://user:{password}@db.host:5432/app?sslmode=require"
            )),
            "postgres://user:***@db.host:5432/app?sslmode=require",
            "{password}"
        );
    }
    assert_eq!(
        redact_url("redis://:secret@cache:6379/0"),
        "redis://:***@cache:6379/0"
    );
}

#[test]
fn urls_without_credentials_are_unchanged() {
    for url in [
        "postgres://localhost/app",
        "redis://localhost:6379",
        "redis://[::1]:6379/0",
        "redis://[::1]",
        "postgres://a:5432,b:5433/app?target_session_attrs=any",
        "https://cdn.example.com/path:with/colon",
        "localhost:6379",
        "",
    ] {
        assert_eq!(redact_url(url), url);
    }
}

#[test]
fn secrets_outside_the_usual_place_are_hidden() {
    for (url, expected) in [
        ("https://token@host/x", "https://***@host/x"),
        (
            "postgres://host/db?user=u&password=secret&sslmode=require",
            "postgres://host/db?user=u&password=***&sslmode=require",
        ),
        (
            "https://host/x?X-Amz-Signature=secret",
            "https://host/x?X-Amz-Signature=***",
        ),
        (
            "https://host/x?%70assword=secret",
            "https://host/x?%70assword=***",
        ),
        // An unescaped `&` in a password, and one between two parameters.
        (
            "postgres://host/db?password=sec&ret&s&sslmode=require&flag",
            "postgres://host/db?password=***&***&***&sslmode=require&flag",
        ),
        // An unescaped `@` in the query, not one that ends the credentials.
        (
            "postgres://host/db?user=a@b&password=secret",
            "postgres://***",
        ),
        ("postgres://host/db?password=pa@secret", "postgres://***"),
        (
            "postgres://user:secret@host/db?options=a@b",
            "postgres://***",
        ),
        // Malformed: no scheme, or no host.
        ("user:secret@host/db", "***"),
        ("user:pa://ss@host/db", "***"),
        ("host=db user=u password=secret", "***"),
        ("postgres://user:secret", "postgres://user:***"),
        ("postgres://user:sec/ret", "postgres://user:***"),
        // A blank or a new line around it.
        ("\npostgres://user:secret", "postgres://user:***"),
        (
            " postgres://user:secret@host/db\n",
            "postgres://user:***@host/db",
        ),
    ] {
        assert_eq!(redact_url(url), expected);
    }
}

#[test]
fn debug_hides_secrets_and_keeps_the_rest() {
    let vars = [
        ("MYAPP_URL", "postgres://user:hunter2@host/db"),
        ("MYAPP_POOL_SIZE", "7"),
    ];
    let loader = Loader::new("MYAPP").config_dir("does-not-exist").vars(vars);
    let database: DatabaseConfig = loader.load().unwrap();
    let redis = RedisConfig {
        url: "redis://:hunter2@host".into(),
        ..Default::default()
    };
    let storage = StorageConfig {
        public_base_url: "http://user:hunter2@cdn".into(),
        aws: AwsOverride {
            region: "us-east-1".into(),
            endpoint: "http://user:hunter2@minio:9000".into(),
            access_key: "hunter2-id".into(),
            secret_key: "hunter2".into(),
        },
        ..StorageConfig::new(StorageKind::S3)
    };
    let text = format!("{loader:?} {database:?} {redis:?} {storage:#?}");
    assert!(!text.contains("hunter2"), "{text}");
    for kept in [
        "postgres://user:***@host/db",
        "pool_size: 7",
        "redis://:***@host",
        "us-east-1",
    ] {
        assert!(text.contains(kept), "{kept} missing from {text}");
    }
    // Whether a key is configured stays visible.
    assert!(format!("{storage:?}").contains(r#"secret_key: "***""#));
    assert!(format!("{:?}", AwsOverride::default()).contains(r#"secret_key: """#));
}

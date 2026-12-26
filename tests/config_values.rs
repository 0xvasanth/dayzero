//! How values are converted, refused and reported.

#[path = "support/config/mod.rs"]
mod common;

use common::{App, DB, DISK, FOLDER, env, files, only};
use dayzero::config::{Loader, Mistake, StorageConfig};
use serde::Deserialize;

/// Text that a type-guessing loader would change.
const TRICKY: &[&str] = &[
    "123",
    "007",
    "0042",
    "1e5",
    "1.10",
    "+5",
    "-0",
    "0x1F",
    "true",
    "True",
    "null",
    "~",
    "no",
    "inf",
    "1_000",
    "18446744073709551616",
    " padded ",
    "a,b",
    "[1]",
    "{a: b}",
];

#[test]
fn string_settings_keep_a_variable_exactly() {
    for text in TRICKY {
        let config: App = env([
            DB,
            ("MYAPP_AWS_SECRET_KEY", text),
            ("MYAPP__JWT__SIGNING_KEY", text),
            ("MYAPP_SIGNING_SECRET", text),
        ])
        .load()
        .unwrap();
        assert_eq!(config.aws.secret_key, *text);
        assert_eq!(config.jwt.signing_key, *text);
        assert_eq!(config.signing_secret.as_deref(), Some(*text));
    }
}

#[test]
fn string_settings_keep_a_yaml_value_exactly() {
    // The rest are not plain strings in YAML: null, spaces, a list and a mapping.
    for text in TRICKY
        .iter()
        .filter(|t| !["null", "~", " padded ", "[1]", "{a: b}"].contains(t))
    {
        let yaml =
            format!("log:\n  level: &k {text}\nsigning_secret: *k\njwt:\n  signing_key: {text}\n");
        let dir = files([("base.yaml", &yaml)]);
        let config: App = env([DB])
            .config_dir(dir.path())
            // Production allows no key in a file.
            .environment("test")
            .load()
            .unwrap_or_else(|e| panic!("{text}: {e}"));
        assert_eq!(config.jwt.signing_key, *text);
        assert_eq!(config.signing_secret.as_deref(), Some(*text));
    }
}

#[test]
fn yaml_scalars_convert_to_the_field_type() {
    let dir = files([(
        "base.yaml",
        "server:\n  port: '9000'\n  hsts: \"true\"\ndatabase:\n  pool_size: 0x10\n\
         signing_secret: |\n  line one\n  line two\n",
    )]);
    let config: App = env([DB])
        .config_dir(dir.path())
        .environment("test")
        .load()
        .unwrap();
    assert_eq!(config.server.port, 9000);
    assert!(config.server.hsts);
    assert_eq!(config.database.pool_size, 16);
    assert_eq!(
        config.signing_secret.as_deref(),
        Some("line one\nline two\n")
    );
}

#[test]
fn numbers_floats_and_tagged_types_convert() {
    #[derive(Debug, PartialEq, Deserialize)]
    struct Root {
        ratio: f64,
        offset: i8,
        limits: Vec<u16>,
        auth: Auth,
    }
    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(rename_all = "lowercase")]
    enum Auth {
        Basic { user: String },
    }
    let dir = files([(
        "base.yaml",
        "auth:\n  basic:\n    user: 007\nlimits: [1, 2]\n",
    )]);
    let config: Root = env([
        ("MYAPP_RATIO", " 0.5 "),
        ("MYAPP_OFFSET", "-3"),
        ("MYAPP_LIMITS", "10, 20"),
    ])
    .config_dir(dir.path())
    .load()
    .unwrap();
    let auth = Auth::Basic { user: "007".into() };
    assert_eq!(
        config,
        Root {
            ratio: 0.5,
            offset: -3,
            limits: vec![10, 20],
            auth
        }
    );
}

// Blank variables

#[test]
fn blank_variables_count_as_unset() {
    let dir = files([("base.yaml", "server: {host: file}\n")]);
    for blank in ["", "   "] {
        let config: App = env([
            DB,
            ("MYAPP__SERVER__PORT", blank),
            ("MYAPP_SERVER_PORT", "90"),
            ("MYAPP_SERVER_HOST", blank),
            ("MYAPP_LOG_FORMAT", blank),
            ("GOOGLE_CLOUD_PROJECT", blank),
            ("MYAPP_SIGNING_SECRET", blank),
        ])
        .config_dir(dir.path())
        .load()
        .unwrap();
        assert_eq!(config.server.port, 90, "falls through to the weaker name");
        assert_eq!(config.server.host, "file", "falls through to the file");
        assert_eq!(config.log.format, None);
        assert_eq!(config.log.gcp_project, None);
        assert_eq!(config.signing_secret, None, "absent, not an empty secret");
    }
}

#[test]
fn an_empty_string_in_a_file_is_a_value() {
    let dir = files([("base.yaml", "signing_secret: ''\n")]);
    let config: App = env([DB]).config_dir(dir.path()).load().unwrap();
    assert_eq!(config.signing_secret.as_deref(), Some(""));
}

#[test]
fn null_restores_the_default() {
    let dir = files([
        ("base.yaml", "database: {pool_size: 3}\nsigning_secret: s\n"),
        (
            "development.yaml",
            "database: {pool_size: null}\nsigning_secret: ~\n",
        ),
    ]);
    let config: App = env([DB])
        .config_dir(dir.path())
        .environment("development")
        .load()
        .unwrap();
    assert_eq!(config.database.pool_size, 10);
    assert_eq!(config.signing_secret, None);
}

// Missing values

#[test]
fn a_missing_setting_names_the_variables_that_supply_it() {
    for (vars, blank) in [
        (vec![], ""),
        (
            vec![("DATABASE_URL", "")],
            "; blank, so counted as unset: DATABASE_URL",
        ),
        (
            vec![("MYAPP_DATABASE_URL", "")],
            "; blank, so counted as unset: MYAPP_DATABASE_URL",
        ),
    ] {
        let err = env([]).vars(vars).load::<App>().unwrap_err();
        assert_eq!(
            err.to_string(),
            format!(
                "missing setting `database.url`: set MYAPP_DATABASE_URL or DATABASE_URL \
                 or add it to a settings file{blank}"
            )
        );
    }

    let err = env([("MYAPP_DATABASE_POOL_SIZE", "5")])
        .load::<App>()
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "missing setting `database.url`: set MYAPP_DATABASE_URL or DATABASE_URL \
         or add it to a settings file"
    );
}

#[test]
fn a_blank_required_secret_is_an_error_that_names_it() {
    #[derive(Debug, Deserialize)]
    struct Root {
        #[allow(dead_code)]
        encryption_secret: String,
    }
    for blank in ["", "   "] {
        let err = env([("MYAPP_ENCRYPTION_SECRET", blank)])
            .load::<Root>()
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("; blank, so counted as unset: MYAPP_ENCRYPTION_SECRET"),
            "{err}"
        );
    }
}

// Errors

/// Asserts that neither rendering of the error shows the value.
fn refused(loader: Loader, value: &str) -> String {
    let err = loader.load::<App>().unwrap_err();
    for text in [err.to_string(), format!("{err:?}")] {
        assert!(!text.contains(value), "leaked {value:?}: {text}");
    }
    err.to_string()
}

#[test]
fn a_wrong_variable_is_named_without_its_value() {
    for (name, key, expected) in [
        (
            "MYAPP_SERVER_PORT",
            "server.port",
            "expected a whole number from 0 to 65535",
        ),
        (
            "MYAPP__DATABASE__POOL_SIZE",
            "database.pool_size",
            "expected a whole number from 0",
        ),
        ("MYAPP_SERVER_HSTS", "server.hsts", "expected true or false"),
        (
            "MYAPP_LOG_FORMAT",
            "log.format",
            "expected one of: pretty, json",
        ),
        ("PORT", "server.port", "expected a whole number"),
        (
            "MYAPP_STORAGE_AWS_ENDPOINT",
            "storage.aws.endpoint",
            "expected a URL starting with http://",
        ),
    ] {
        let message = refused(env([DB, DISK, FOLDER, (name, "hunter2")]), "hunter2");
        let start = format!("invalid setting `{key}` (from {name}): {expected}");
        assert!(message.starts_with(&start), "{message}");
    }
}

#[test]
fn numbers_out_of_range_are_refused() {
    let message = refused(env([DB, ("MYAPP_SERVER_PORT", "70001")]), "70001");
    assert!(message.contains("from 0 to 65535"), "{message}");
    let dir = files([("base.yaml", "server: {port: 70001}")]);
    let message = refused(env([DB]).config_dir(dir.path()), "70001");
    assert!(
        message.contains("from 0 to 65535") && message.contains("base.yaml"),
        "{message}"
    );
}

#[test]
fn a_wrong_yaml_value_names_the_file_and_key_without_the_value() {
    for (yaml, key) in [
        ("server: hunter2", "server"),
        ("server: {port: hunter2}", "server.port"),
        ("jwt: {audiences: hunter2}", "jwt.audiences"),
        ("jwt: {audiences: [a, {b: hunter2}]}", "jwt.audiences.1"),
        ("signing_secret: {a: hunter2}", "signing_secret"),
        ("signing_secret: [hunter2]", "signing_secret"),
        ("database: {pool_size: hunter2}", "database.pool_size"),
    ] {
        let dir = files([("base.yaml", yaml)]);
        let loader = env([DB]).config_dir(dir.path()).environment("test");
        let message = refused(loader, "hunter2");
        assert!(message.contains(&format!("`{key}`")), "{message}");
        assert!(message.contains("base.yaml:1)"), "{message}");
    }
}

#[test]
fn unusable_yaml_names_the_file_without_quoting_it() {
    for (yaml, problem) in [
        (
            "signing_secret: \"hunter2\nserver: x",
            "base.yaml:2: this is not valid YAML",
        ),
        (
            "signing_secret: hunter2: x",
            "base.yaml:1: this is not valid YAML",
        ),
        ("hunter2", "the top level must be a mapping"),
        ("- hunter2", "the top level must be a mapping"),
        (
            "signing_secret: a\nsigning_secret: hunter2",
            "base.yaml:2: the key `signing_secret` is repeated",
        ),
        ("a: 1\n---\nsigning_secret: hunter2", "not valid YAML"),
        (
            "signing_secret: !hunter2 x",
            "base.yaml:1: YAML tags are not supported",
        ),
        (
            "a: &a {x: hunter2}\nserver: {<<: *a}",
            "base.yaml:2: YAML merge keys (<<) are not supported",
        ),
    ] {
        let dir = files([("base.yaml", yaml)]);
        let message = refused(env([DB]).config_dir(dir.path()), "hunter2");
        assert!(
            message.contains("base.yaml") && message.contains(problem),
            "{message}"
        );
    }
}

#[test]
fn an_unreadable_file_is_an_error_not_a_missing_one() {
    let dir = files([]);
    std::fs::create_dir(dir.path().join("base.yaml")).unwrap();
    let err = env([DB]).config_dir(dir.path()).load::<App>().unwrap_err();
    assert!(matches!(only(&err), Mistake::File { .. }), "{err}");
}

#[test]
fn a_bad_dotenv_line_is_located_without_quoting_it() {
    let dir = files([(
        ".env",
        "MYAPP_SERVER_PORT=1\nMYAPP_SIGNING_SECRET='hunter2\n",
    )]);
    let message = refused(env([DB]).dotenv_path(dir.path().join(".env")), "hunter2");
    assert!(
        message.contains(".env: cannot parse the line after MYAPP_SERVER_PORT"),
        "{message}"
    );
}

/// PowerShell writes the mark with `-Encoding utf8`, and UTF-16 without it. Docker makes a folder
/// of a file that it was told to mount and that is not there.
#[test]
fn a_dotenv_file_may_begin_with_a_mark_and_one_that_is_no_text_is_told_apart() {
    let dir = files([(".env", "\u{feff}MYAPP_SERVER_PORT=1\n")]);
    let loader = |name: &str| env([DB]).dotenv_path(dir.path().join(name));
    assert_eq!(loader(".env").load::<App>().unwrap().server.port, 1);

    std::fs::write(
        dir.path().join("utf-16"),
        b"\xff\xfeh\0u\0n\0t\0e\0r\x002\0",
    )
    .unwrap();
    std::fs::create_dir(dir.path().join("folder")).unwrap();
    for name in ["utf-16", "folder"] {
        let message = refused(loader(name), "hunter2");
        assert!(
            message.contains(&format!("{name}: it could not be read: ")),
            "{message}"
        );
    }
}

/// A type's own messages often quote their input, which the loader cannot vet.
#[test]
fn messages_from_custom_types_are_withheld() {
    #[derive(Debug, Deserialize)]
    #[serde(try_from = "String")]
    struct Key;
    impl TryFrom<String> for Key {
        type Error = String;
        fn try_from(text: String) -> Result<Self, String> {
            Err(format!("bad key {text}"))
        }
    }
    #[derive(Debug, Deserialize)]
    struct Root {
        #[allow(dead_code)]
        key: Key,
    }
    let err = env([("MYAPP_KEY", "hunter2")]).load::<Root>().unwrap_err();
    assert!(!format!("{err} {err:?}").contains("hunter2"));
    assert!(
        err.to_string()
            .starts_with("invalid setting `key` (from MYAPP_KEY)"),
        "{err}"
    );
}

/// The exact key is lost inside a flattened struct, so the sources are listed.
#[test]
fn a_flattened_fault_lists_its_sources() {
    #[derive(Debug, Deserialize)]
    struct Root {
        #[allow(dead_code)]
        storage: Extended,
    }
    #[derive(Debug, Deserialize)]
    struct Extended {
        #[serde(flatten)]
        #[allow(dead_code)]
        shared: StorageConfig,
    }
    let err = env([DISK, FOLDER, ("MYAPP_STORAGE_REQUIRED", "hunter2")])
        .load::<Root>()
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "invalid setting `storage.required` (from MYAPP_STORAGE_REQUIRED): \
         expected true or false"
    );
}

#[cfg(unix)]
#[test]
fn a_variable_that_is_not_utf8_is_named() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let bad = || OsString::from_vec(vec![b'x', 0xff]);
    let load = |name: &str| {
        Loader::new("MYAPP")
            .config_dir("does-not-exist")
            .vars([("DATABASE_URL", "postgres://h/d".into()), (name, bad())])
            .load::<App>()
    };
    let expected = Mistake::NotUnicode {
        name: "MYAPP_SIGNING_SECRET".into(),
    };
    let error = load("MYAPP_SIGNING_SECRET").unwrap_err();
    assert_eq!(only(&error), &expected);
    assert!(load("SOMEONE_ELSES").is_ok());
}

// Values that cannot work

#[test]
fn settings_that_cannot_work_are_refused() {
    for (name, value) in [
        ("MYAPP_DATABASE_POOL_SIZE", "0"),
        ("MYAPP_DATABASE_CONNECT_TIMEOUT_SECS", "0"),
        ("MYAPP_JOBS_LEASE_SECS", "0"),
        ("MYAPP_JOBS_TRIES", "0"),
        ("MYAPP_STORAGE_PUBLIC_BASE_URL", "cdn.example.com"),
        ("MYAPP_STORAGE_PUBLIC_BASE_URL", "ftp://cdn.example.com"),
        ("MYAPP_STORAGE_PUBLIC_BASE_URL", "https://"),
        ("MYAPP_STORAGE_AWS_ENDPOINT", "localhost:9000"),
    ] {
        let vars = env([DB, DISK, FOLDER, (name, value)]);
        let err = vars.load::<App>().unwrap_err();
        assert!(
            matches!(only(&err), Mistake::Invalid { sources, .. } if sources == &[name]),
            "{err}"
        );
    }
    for yaml in ["database: {url: ''}", "redis: {url: ' '}"] {
        let dir = files([("base.yaml", yaml)]);
        let vars = if yaml.starts_with("redis") {
            vec![DB]
        } else {
            vec![]
        };
        let err = Loader::new("MYAPP")
            .config_dir(dir.path())
            .vars(vars)
            .load::<App>()
            .unwrap_err();
        assert!(
            err.to_string().contains("expected a connection URL"),
            "{err}"
        );
    }
}

/// The database's driver adds this to the clock, which cannot hold every number.
#[test]
fn a_wait_for_the_database_of_more_than_a_year_counts_as_a_year() {
    let year = 365 * 24 * 60 * 60;
    for (given, expected) in [(year - 1, year - 1), (year, year), (u64::MAX, year)] {
        let given = given.to_string();
        let name = "MYAPP_DATABASE_CONNECT_TIMEOUT_SECS";
        let config: App = env([DB, (name, &given)]).load().unwrap();
        assert_eq!(config.database.connect_timeout_secs, expected);
    }
}

/// Zero is meaningful for these.
#[test]
fn zero_is_kept_where_it_works() {
    let config: App = env([
        DB,
        ("PORT", "0"),
        ("MYAPP_DATABASE_IDLE_TIMEOUT_SECS", "0"),
        ("MYAPP_DATABASE_QUERY_TIMEOUT_SECS", "0"),
    ])
    .load()
    .unwrap();
    let database = &config.database;
    assert_eq!(
        (
            config.server.port,
            database.idle_timeout_secs,
            database.query_timeout_secs
        ),
        (0, 0, 0)
    );
}

/// The checks belong to the sections, so another deserializer runs them too.
#[test]
fn sections_validate_without_the_loader() {
    let err = serde_json::from_str::<StorageConfig>(r#"{"public_base_url": "hunter2"}"#)
        .unwrap_err()
        .to_string();
    assert!(err.contains("http://") && !err.contains("hunter2"), "{err}");
}

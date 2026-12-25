//! Every mistake is reported at once, with its place and what would be right.

#[path = "support/config/mod.rs"]
mod common;

use common::{App, DB, env, files, only};
use dayzero::config::{Error, Mistake};
use serde::Deserialize;
use tempfile::TempDir;

/// The settings of the section `server`, in the order of the alphabet.
const SERVER: [&str; 13] = [
    "body_limit_bytes",
    "cleanup_secs",
    "drain_secs",
    "grace_secs",
    "header_timeout_secs",
    "headers",
    "host",
    "hsts",
    "key_prefix",
    "log_query",
    "port",
    "time_limit_secs",
    "trusted_proxies",
];

fn server_variable(key: impl AsRef<str>) -> String {
    let key = key.as_ref().to_uppercase();
    // Any name can follow this one.
    let more = if key == "HEADERS" { "_*" } else { "" };
    format!("MYAPP_SERVER_{key}{more}")
}

/// The error's lines, without the name of the temporary folder.
fn lines(error: &Error, dir: &TempDir) -> Vec<String> {
    let folder = format!("{}/", dir.path().display());
    let text = error.to_string().replace(&folder, "");
    text.lines().map(str::to_string).collect()
}

#[test]
fn every_kind_of_mistake_is_in_one_message() {
    let dir = files([
        (
            "base.yaml",
            "server:\n  prot: 80\n  hsts: maybe\nstorage:\n  aws:\n    secret_key: hunter2\n",
        ),
        ("staging.yaml", "quue: {}\njobs:\n  tries: 0\n"),
    ]);
    let error = env([
        ("MYAPP_LOG_FORMAT", "xml"),
        ("MYAPP_SERVER_PROT", "1"),
        ("MYAPP_JWT_AUDIENCES", "a"),
    ])
    .config_dir(dir.path())
    .environment("staging")
    .load::<App>()
    .unwrap_err();

    // The most similar one is first.
    let others = SERVER.into_iter().filter(|key| *key != "port");
    let keys: Vec<_> = std::iter::once("port").chain(others).collect();
    let variables = keys.iter().map(server_variable);
    let variables: Vec<_> = variables.collect();
    let ignore = "a variable that is no setting can be passed to `App::ignore_variable`, or to \
                  `Loader::ignore`";
    assert_eq!(
        lines(&error, &dir),
        [
            "the settings have 9 mistakes:",
            &format!(
                "- unknown key `server.prot` (base.yaml:2); allowed here: {}",
                keys.join(", ")
            ),
            "- `storage.aws.secret_key` (base.yaml:6) holds a password or key; set \
             MYAPP_STORAGE_AWS_SECRET_KEY instead. Only `development` and `test` may keep one in \
             a settings file",
            "- unknown key `quue` (staging.yaml:1); allowed here: queue, aws, database, jobs, \
             jwt, log, redis, server, signing_secret, storage",
            &format!(
                "- no setting matches MYAPP_SERVER_PROT; allowed here: {}; {ignore}",
                variables.join(", ")
            ),
            "- invalid setting `jobs.tries` (from staging.yaml:3): expected at least 1",
            "- invalid setting `log.format` (from MYAPP_LOG_FORMAT): expected one of: pretty, json",
            "- invalid setting `server.hsts` (from base.yaml:3): expected true or false",
            // Not what the section needs besides, because that depends on the provider.
            "- missing setting `storage.provider`: set MYAPP_STORAGE_PROVIDER or add it to a \
             settings file",
            "- missing setting `database.url`: set MYAPP_DATABASE_URL or DATABASE_URL or add it \
             to a settings file",
        ]
    );
    assert!(!format!("{error:?}").contains("hunter2"));
}

/// Types without defaults, so that one missing value could hide the next.
#[test]
fn several_missing_and_wrong_values_of_one_section_are_all_named() {
    #[derive(Debug, Deserialize)]
    #[allow(dead_code)]
    struct Root {
        mail: Mail,
        limits: Vec<u8>,
        after: String,
    }
    #[derive(Debug, Deserialize)]
    #[allow(dead_code)]
    struct Mail {
        host: String,
        port: u16,
        mode: Mode,
        tls: bool,
        login: Login,
    }
    #[derive(Debug, Deserialize)]
    #[allow(dead_code)]
    struct Login {
        user: String,
        password: String,
    }
    #[derive(Debug, Deserialize)]
    #[serde(rename_all = "lowercase")]
    enum Mode {
        Fast,
    }
    let keys = |vars: Vec<(&'static str, &'static str)>| -> Vec<String> {
        let error = env([]).vars(vars).load::<Root>().unwrap_err();
        let key = |mistake: &Mistake| match mistake {
            Mistake::Missing { key, .. } => format!("missing {key}"),
            Mistake::Invalid { key, .. } => format!("invalid {key}"),
            other => panic!("{other}"),
        };
        let mut keys: Vec<String> = error.mistakes().iter().map(key).collect();
        keys.sort();
        keys
    };
    assert_eq!(
        keys(vec![]),
        [
            "missing after",
            "missing limits",
            "missing mail.host",
            "missing mail.login.password",
            "missing mail.login.user",
            "missing mail.mode",
            "missing mail.port",
            "missing mail.tls",
        ]
    );
    assert_eq!(
        keys(vec![
            ("MYAPP_MAIL_PORT", "x"),
            ("MYAPP_MAIL_MODE", "x"),
            ("MYAPP_LIMITS", "1,x,300"),
            ("MYAPP_MAIL_HOST", "h"),
            ("MYAPP_MAIL_TLS", "x"),
            ("MYAPP_AFTER", "a"),
            ("MYAPP_MAIL_LOGIN_USER", "u"),
        ]),
        [
            // The first wrong item stands for a list that comes from one variable.
            "invalid limits.1",
            "invalid mail.mode",
            "invalid mail.port",
            "invalid mail.tls",
            "missing mail.login.password",
        ]
    );
}

/// A value that no placeholder can stand in for ends the search only in its own section.
#[test]
fn a_type_that_refuses_every_placeholder_does_not_hide_other_sections() {
    #[derive(Debug, Deserialize)]
    #[serde(try_from = "String")]
    struct Never;
    impl TryFrom<String> for Never {
        type Error = String;
        fn try_from(_: String) -> Result<Self, String> {
            Err("never".into())
        }
    }
    #[derive(Debug, Deserialize)]
    #[allow(dead_code)]
    struct Root {
        first: Option<First>,
        second: u8,
    }
    #[derive(Debug, Deserialize)]
    #[allow(dead_code)]
    struct First {
        never: Never,
    }
    let error = env([("MYAPP_FIRST_NEVER", "a"), ("MYAPP_SECOND", "b")])
        .load::<Root>()
        .unwrap_err();
    let text = error.to_string();
    assert_eq!(error.mistakes().len(), 2, "{text}");
    assert!(
        text.contains("`first.never`") && text.contains("`second`"),
        "{text}"
    );
}

#[test]
fn a_wrong_item_in_a_file_is_located_and_the_next_one_too() {
    #[derive(Debug, Deserialize)]
    #[allow(dead_code)]
    struct Root {
        partners: Vec<Partner>,
        ports: Vec<u16>,
    }
    #[derive(Debug, Deserialize)]
    #[allow(dead_code)]
    struct Partner {
        name: String,
        retries: u8,
    }
    let dir = files([(
        "base.yaml",
        "partners:\n  - name: a\n    retries: 1\n  - nmae: b\n    retries: x\n\
         ports: [1, y,\n  z]\n",
    )]);
    let error = env([]).config_dir(dir.path()).load::<Root>().unwrap_err();
    let lines = lines(&error, &dir).join("\n");
    for part in [
        "unknown key `partners.1.nmae` (base.yaml:4); allowed here: name, retries",
        "invalid setting `partners.1.retries` (from base.yaml:5)",
        "missing setting `partners.1.name`: add it to the settings file",
        "invalid setting `ports.1` (from base.yaml:6)",
        "invalid setting `ports.2` (from base.yaml:7)",
    ] {
        assert!(lines.contains(part), "{part} is not in {lines}");
    }
}

/// What a broken file would have set is not called missing.
#[test]
fn a_file_that_cannot_be_read_hides_only_what_is_missing() {
    let dir = files([
        ("base.yaml", "database: {url: \"postgres://localhost/a\n"),
        ("staging.yaml", "server: {port: x}\nserver: {}\n"),
    ]);
    let error = env([("MYAPP_LOG_FORMAT", "xml")])
        .config_dir(dir.path())
        .environment("staging")
        .load::<App>()
        .unwrap_err();
    let text = error.to_string();
    assert_eq!(error.mistakes().len(), 3, "{text}");
    assert!(text.contains("not valid YAML") && text.contains("log.format"));
    assert!(
        text.contains("staging.yaml:2: the key `server` is repeated"),
        "{text}"
    );
}

#[test]
fn an_unknown_variable_is_answered_with_the_names_of_its_section() {
    let allowed = |name: &str| {
        let error = env([DB, (name, "x")]).load::<App>().unwrap_err();
        let Mistake::UnknownVariable { allowed, .. } = only(&error) else {
            panic!("{error}")
        };
        allowed.clone()
    };
    assert_eq!(allowed("MYAPP_DATABSE_URL")[0], "MYAPP_DATABASE_*");
    assert_eq!(
        allowed("MYAPP_DATABASE_POOLSIZE")[0],
        "MYAPP_DATABASE_POOL_SIZE"
    );
    assert_eq!(allowed("MYAPP__SERVER__PROT")[0], "MYAPP__SERVER__PORT");
    assert_eq!(allowed("MYAPP_SERVER__PORT")[0], "MYAPP_SERVER_PORT");
    assert_eq!(allowed("MYAPP_server_port")[0], "MYAPP_SERVER_PORT");
    // The name of a section alone sets nothing.
    let server = SERVER.map(server_variable);
    assert_eq!(allowed("MYAPP_SERVER"), server);
    // Nothing is similar, so the order is alphabetical.
    assert_eq!(allowed("MYAPP_SERVER_COLOUR"), server);
}

#[test]
fn an_unknown_key_that_an_alias_moved_is_still_located() {
    let dir = files([("base.yaml", "# old\nobservability:\n  levle: debug\n")]);
    let error = env([DB])
        .config_dir(dir.path())
        .alias("observability", "log")
        .load::<App>()
        .unwrap_err();
    assert_eq!(
        lines(&error, &dir),
        ["unknown key `log.levle` (base.yaml:3); allowed here: level, format, gcp_project"]
    );
}

#[test]
fn an_error_at_start_keeps_every_line() {
    let error = env([("MYAPP_SERVER_PORT", "x")]).load::<App>().unwrap_err();
    let text = error.to_string();
    assert_eq!(dayzero::Error::from(error).message, text);
}

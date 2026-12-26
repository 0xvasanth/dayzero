//! `Config`: the environment, the app's own sections, and secrets.

#[path = "support/config/mod.rs"]
mod common;

use std::collections::BTreeMap;
use std::process::Command;

use common::{files, only};
use dayzero::config::{Config, Environment, Loader, LogConfig, LogFormat, Mistake};
use serde::Deserialize;
use tempfile::TempDir;

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct NotesSettings {
    max_notes: u32,
    #[serde(default)]
    api_token: String,
    #[serde(default)]
    named: BTreeMap<String, Shelf>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct Shelf {
    bucket: String,
    #[serde(default)]
    colours: Vec<String>,
}

fn notes(dir: &TempDir) -> Loader {
    Loader::new("NOTES")
        .config_dir(dir.path())
        .vars([("", ""); 0])
}

// The environment

#[test]
fn only_development_and_test_relax_the_rules_and_need_no_file() {
    let dir = files([("base.yaml", ""), ("staging.yaml", "")]);
    for (name, is_production) in [("development", false), ("test", false), ("staging", true)] {
        let config = notes(&dir).environment(name).load_config().unwrap();
        assert_eq!(config.environment.name(), name);
        assert_eq!(config.environment.is_production(), is_production);
    }
    let unnamed = notes(&dir).load_config().unwrap().environment;
    assert_eq!(unnamed, Environment::default());
    assert!(unnamed.is_production());
}

#[test]
fn a_misspelt_environment_is_refused_and_the_existing_files_are_named() {
    let dir = files([
        ("base.yaml", ""),
        ("production.yaml", ""),
        ("notes.txt", ""),
    ]);
    let error = notes(&dir)
        .vars([("NOTES_ENV", "prodution")])
        .load_config()
        .unwrap_err();
    let folder = dir.path().display();
    assert_eq!(
        error.to_string(),
        format!(
            "the environment `prodution` needs a file {folder}/prodution.yaml; there are only \
             {folder}/base.yaml, {folder}/production.yaml. Only `development` and `test` work \
             without one"
        )
    );
    // `base.yaml` exists, but it is not an environment.
    let error = notes(&dir).environment("base").load_config().unwrap_err();
    assert!(matches!(only(&error), Mistake::Setup(_)), "{error}");
    // Capitals make another name, so it does not relax anything.
    assert!(Environment::new("Development").is_production());

    // Without any file, the app may be one that has none.
    let empty = files([]);
    for folder in [empty.path().to_owned(), empty.path().join("nowhere")] {
        let loader = notes(&empty).config_dir(&folder).environment("production");
        let error = loader.load_config().unwrap_err();
        assert_eq!(
            error.to_string(),
            format!(
                "the environment `production` needs a file {}/production.yaml; there are no \
                 settings files. Only `development` and `test` work without one. An app without \
                 settings files says so with `App::without_settings_files`, or with \
                 `Loader::without_files`",
                folder.display()
            )
        );
    }
}

/// Each of the YAML files would be a mistake if it was read.
#[test]
fn without_files_every_environment_works_and_no_file_counts() {
    let broken = "server: {port: 1";
    let dir = files([
        ("base.yaml", broken),
        ("production.yaml", broken),
        ("development.yaml", broken),
        (".env", "NOTES_SERVER_PORT=2\n"),
    ]);
    // In an app with files, the last two are refused as names.
    let production = [
        "production",
        "staging",
        "prodcution",
        "base",
        "eu/production",
    ];
    for name in production.into_iter().chain(["development", "test"]) {
        let loader = notes(&dir).vars([("NOTES_ENV", name)]).without_files();
        for loader in [loader.clone(), loader.config_dir(dir.path())] {
            let config = loader.load_config().unwrap();
            assert_eq!(config.environment.name(), name);
            assert_eq!(
                config.environment.is_production(),
                production.contains(&name)
            );
            assert_eq!(config.server.port, 8080);
            loader.load::<BTreeMap<String, String>>().unwrap();
            // It holds variables.
            let config = loader.dotenv_path(dir.path().join(".env")).load_config();
            assert_eq!(config.unwrap().server.port, 2);
        }
    }
    let unnamed = notes(&dir).without_files().load_config().unwrap();
    assert!(unnamed.environment.is_production());
    let nameless = notes(&dir).without_files().environment("").load_config();
    assert!(matches!(only(&nameless.unwrap_err()), Mistake::Setup(_)));
}

// What depends on the environment

/// Nobody should have to remember the format for a log collector.
#[test]
fn the_format_of_the_logs_follows_the_environment_unless_it_is_set() {
    let dir = files([
        ("base.yaml", "log: {format: pretty}"),
        ("staging.yaml", ""),
        // Takes back what `base.yaml` says.
        ("production.yaml", "log: {format: }"),
        ("development.yaml", "log: {format: }"),
        ("test.yaml", "log: {format: json}"),
    ]);
    let set = |environment: &str, format: &'static str| {
        let loader = notes(&dir).environment(environment);
        let config = loader.vars([("NOTES_LOG_FORMAT", format)]).load_config();
        config.unwrap().log.format
    };
    for (environment, in_files) in [
        ("production", LogFormat::Json),
        ("staging", LogFormat::Pretty),
        ("development", LogFormat::Pretty),
        ("test", LogFormat::Json),
    ] {
        assert_eq!(set(environment, ""), Some(in_files), "{environment}");
        assert_eq!(set(environment, "json"), Some(LogFormat::Json));
        assert_eq!(set(environment, "pretty"), Some(LogFormat::Pretty));
    }

    #[derive(Deserialize)]
    struct Own {
        #[serde(default)]
        log: LogConfig,
    }
    for (name, usual) in [
        ("", LogFormat::Json),
        ("production", LogFormat::Json),
        ("staging", LogFormat::Json),
        ("development", LogFormat::Pretty),
        ("test", LogFormat::Pretty),
    ] {
        let loader = notes(&dir).without_files().vars([("NOTES_ENV", name)]);
        let config = loader.load_config().unwrap();
        assert_eq!(config.log.format, Some(usual), "`{name}`");
        assert_eq!(LogFormat::usual_in(&config.environment), usual, "`{name}`");
        // An app with a type of its own sees that nobody has set it.
        assert_eq!(loader.load::<Own>().unwrap().log.format, None);
    }
}

/// Runs in a child process, which has its own directory and environment.
#[test]
fn load_reads_the_files_and_variables_of_the_app() {
    const CHILD: &str = "CONFIG_APP_TEST_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let config = Config::load("my-notes").unwrap();
        assert_eq!(config.environment.name(), "staging");
        assert_eq!(config.server.host, "base");
        assert_eq!(config.server.port, 2);
        assert!(config.server.hsts);
        let database = config.database.unwrap();
        assert_eq!(database.url, "postgres://u:p@process/db");
        assert_eq!(database.pool_size, 7);
        // Only a debug build reads `.env`. The real `DATABASE_URL` counts more than the one there.
        let redis = config.redis.map(|redis| redis.url);
        let expected = cfg!(debug_assertions).then(|| "redis://dotenv".to_owned());
        assert_eq!(redis, expected);
        return;
    }
    let dir = files([]);
    let folder = dir.path().join("config");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("base.yaml"), "server: {host: base, port: 1}").unwrap();
    std::fs::write(folder.join("staging.yaml"), "server: {port: 2}").unwrap();
    let dotenv = "REDIS_URL=redis://dotenv\nDATABASE_URL=postgres://dotenv/db\n";
    std::fs::write(dir.path().join(".env"), dotenv).unwrap();
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "load_reads_the_files_and_variables_of_the_app"])
        .current_dir(dir.path())
        .env_remove("REDIS_URL")
        .env_remove("PORT")
        .env(CHILD, "1")
        .env("MY_NOTES_ENV", "staging")
        .env("MY_NOTES_SERVER_HSTS", "true")
        .env("MY_NOTES_DATABASE_POOL_SIZE", "7")
        .env("DATABASE_URL", "postgres://u:p@process/db")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}"
    );
}

// The app's own sections

#[test]
fn an_own_section_comes_from_the_same_files_and_variables() {
    let dir = files([(
        "base.yaml",
        "server: {port: 1}\nnotes:\n  max_notes: 5\n  named: {avatars: {bucket: old}}\n",
    )]);
    let config = notes(&dir)
        .vars([
            ("NOTES_NOTES_API_TOKEN", "hunter2"),
            ("NOTES_NOTES_NAMED_AVATARS_BUCKET", "new"),
            ("NOTES__NOTES__NAMED__PDFS__BUCKET", "pdfs"),
            ("NOTES_SERVER_PORT", "2"),
        ])
        .section::<NotesSettings>("notes")
        .load_config()
        .unwrap();
    let own = config.section::<NotesSettings>().unwrap();
    assert_eq!((own.max_notes, own.api_token.as_str()), (5, "hunter2"));
    assert_eq!(own.named["avatars"].bucket, "new");
    assert_eq!(own.named["pdfs"].bucket, "pdfs");
    assert_eq!(config.server.port, 2);
    assert!(config.section::<Shelf>().is_none());
    // The app's type prints its token, `Config` must not.
    let text = format!("{config:?}");
    assert!(
        text.contains("notes") && !text.contains("hunter2"),
        "{text}"
    );
    assert_eq!(config.clone().section(), Some(own));
}

#[test]
fn an_own_section_is_checked_like_the_others() {
    let dir = files([(
        "base.yaml",
        "notes:\n  max_ntes: 5\n  named:\n    avatars:\n      bukket: a\n      colours: red\n",
    )]);
    let error = notes(&dir)
        .vars([("NOTES_NOTES_NAMED_AVATARS_BUKET", "x")])
        .section::<NotesSettings>("notes")
        .load_config()
        .unwrap_err();
    let text = error.to_string();
    for part in [
        "unknown key `notes.max_ntes`",
        "base.yaml:2); allowed here: max_notes, api_token, named",
        "unknown key `notes.named.avatars.bukket`",
        "base.yaml:5); allowed here: bucket, colours",
        "no setting matches NOTES_NOTES_NAMED_AVATARS_BUKET; allowed here: \
         NOTES_NOTES_NAMED_AVATARS_BUCKET, NOTES_NOTES_NAMED_AVATARS_COLOURS",
        "invalid setting `notes.named.avatars.colours`",
        "missing setting `notes.max_notes`: set NOTES_NOTES_MAX_NOTES or add it to a settings file",
        "missing setting `notes.named.avatars.bucket`: set NOTES_NOTES_NAMED_AVATARS_BUCKET",
    ] {
        assert!(text.contains(part), "{part} is not in {text}");
    }
    assert_eq!(error.mistakes().len(), 6, "{text}");

    // Without the call to `section`, nothing knows the name.
    let error = notes(&dir).load_config().unwrap_err();
    assert!(error.to_string().contains("unknown key `notes`"), "{error}");
}

#[test]
fn a_section_must_be_new_in_name_and_type() {
    let dir = files([]);
    let setup = |loader: Loader| {
        let error = loader.load_config().unwrap_err();
        assert!(matches!(error.mistakes()[0], Mistake::Setup(_)), "{error}");
        error.to_string()
    };
    for (name, problem) in [
        ("storage", "`storage` belongs to dayzero"),
        ("server", "`server` belongs to dayzero"),
        ("Notes", "small letters"),
        ("", "small letters"),
        ("a.b", "small letters"),
    ] {
        let text = setup(notes(&dir).section::<NotesSettings>(name));
        assert!(text.contains(problem), "{text}");
    }
    let twice = notes(&dir)
        .section::<NotesSettings>("a")
        .section::<Shelf>("a");
    assert!(setup(twice).contains("`a` is added twice"));
    let same_type = notes(&dir).section::<Shelf>("a").section::<Shelf>("b");
    assert!(setup(same_type).contains("`a` and `b` have the same type"));

    let other = notes(&dir)
        .section::<Shelf>("shelf")
        .load::<BTreeMap<String, String>>();
    assert!(other.unwrap_err().to_string().contains("load_config"));
}

// Secrets in files

const SECRETS: &str = "database:
  url: postgres://notes:hunter2@localhost/notes
redis:
  url: redis://:hunter2@localhost
storage:
  provider: s3
  bucket: notes
  aws:
    access_key: 12345678
notes:
  max_notes: 1
  api_token: hunter2
";

#[test]
fn production_names_each_secret_in_a_file_and_its_variable() {
    let dir = files([("base.yaml", SECRETS), ("staging.yaml", "")]);
    for environment in [None, Some("staging")] {
        let mut loader = notes(&dir)
            // A variable that wins does not make the file harmless.
            .vars([("NOTES_NOTES_API_TOKEN", "x")])
            .section::<NotesSettings>("notes");
        if let Some(name) = environment {
            loader = loader.environment(name);
        }
        let error = loader.load_config().unwrap_err();
        let mut found: Vec<_> = error
            .mistakes()
            .iter()
            .map(|mistake| match mistake {
                Mistake::SecretInFile {
                    key,
                    place,
                    variable,
                } => (
                    key.as_str(),
                    place.rsplit_once(':').unwrap().1,
                    variable.as_deref().unwrap(),
                ),
                other => panic!("{other}"),
            })
            .collect();
        found.sort_unstable();
        assert_eq!(
            found,
            [
                ("database.url", "2", "NOTES_DATABASE_URL"),
                ("notes.api_token", "12", "NOTES_NOTES_API_TOKEN"),
                ("redis.url", "4", "NOTES_REDIS_URL"),
                (
                    "storage.aws.access_key",
                    "9",
                    "NOTES_STORAGE_AWS_ACCESS_KEY"
                ),
            ]
        );
        let text = format!("{error} {error:?}");
        assert!(!text.contains("hunter2") && !text.contains("12345678"));
    }
}

#[test]
fn development_and_test_may_keep_secrets_in_files() {
    let dir = files([("base.yaml", SECRETS)]);
    for environment in ["development", "test"] {
        let config = notes(&dir)
            .environment(environment)
            .section::<NotesSettings>("notes")
            .load_config()
            .unwrap();
        assert_eq!(config.storage.as_ref().unwrap().aws.access_key, "12345678");
        let text = format!("{config:?}");
        assert!(!text.contains("hunter2") && !text.contains("12345678"));
    }
}

#[test]
fn a_secret_in_a_list_or_map_is_found() {
    #[derive(Debug, Clone, Deserialize)]
    #[allow(dead_code)]
    struct Own {
        previous_keys: Vec<String>,
        api_keys: BTreeMap<String, String>,
        partners: Vec<Partner>,
        headers: BTreeMap<String, String>,
    }
    #[derive(Debug, Clone, Deserialize)]
    #[allow(dead_code)]
    struct Partner {
        name: String,
        password: String,
    }
    let dir = files([(
        "base.yaml",
        "own:\n  previous_keys: [hunter2]\n  api_keys: {maps: hunter2}\n  \
         partners: [{name: a, password: hunter2}, {name: b, password: ''}]\n  \
         headers: {x-api-key: hunter2, x-team: core}\n",
    )]);
    let error = notes(&dir).section::<Own>("own").load_config().unwrap_err();
    let mut found: Vec<_> = error
        .mistakes()
        .iter()
        .map(|mistake| match mistake {
            Mistake::SecretInFile { key, variable, .. } => (key.as_str(), variable.as_deref()),
            other => panic!("{other}"),
        })
        .collect();
    found.sort_unstable();
    assert_eq!(
        found,
        [
            ("own.api_keys.maps", Some("NOTES_OWN_API_KEYS_MAPS")),
            ("own.headers.x-api-key", None),
            ("own.partners.0.password", None),
            ("own.previous_keys.0", Some("NOTES_OWN_PREVIOUS_KEYS")),
        ]
    );
}

/// A variable for `my-reports` would set `my_reports`, so in production the password of this
/// database would have no way in. Nobody should find that out there.
#[test]
fn a_name_that_no_variable_reaches_is_refused_in_every_environment() {
    let load = |environment: &str, section: &str, names: [&str; 2]| {
        let entries = match section {
            "database" => "url: postgres://db/notes",
            _ => "provider: disk, path: files",
        };
        let [one, two] = names;
        let file = format!(
            "{section}: {{{entries}, named: {{\n  {one}: {{{entries}}},\n  {two}: {{{entries}}}}}}}"
        );
        let dir = files([("base.yaml", &file), ("production.yaml", "")]);
        notes(&dir).environment(environment).load_config()
    };
    for section in ["database", "storage"] {
        for environment in ["development", "test", "production"] {
            for wrong in ["my-reports", "MyReports", "für_ann", "''"] {
                let error = load(environment, section, [wrong, "archive"]);
                let error = error.unwrap_err().to_string();
                let key = format!("{section}.named.{}", wrong.trim_matches('\''));
                let start = format!("invalid setting `{key}` (from ");
                assert!(error.starts_with(&start), "{error}");
                assert!(error.contains("base.yaml:2)"), "{error}");
                assert!(error.contains("such as `my_reports`"), "{error}");
            }
            let error = load(environment, section, ["my-reports", "MyReports"]).unwrap_err();
            assert_eq!(error.mistakes().len(), 2, "{error}");
            load(environment, section, ["my_reports_2", "2027"]).unwrap();
        }
    }
}

/// No value below it can say where it stands.
#[test]
fn a_mistake_about_an_empty_section_says_where_it_is() {
    let named = "database:\n  url: postgres://db/notes\n  named:\n    my-reports: {}\n";
    let dir = files([("base.yaml", ""), ("development.yaml", named)]);
    let loader = notes(&dir).environment("development");
    let error = loader.load_config().unwrap_err();
    let Mistake::Invalid { key, sources, .. } = only(&error) else {
        panic!("{error}");
    };
    assert_eq!(key, "database.named.my-reports");
    let place = dir.path().join("development.yaml");
    assert_eq!(sources, &[format!("{}:4", place.display())]);
}

/// The password has to go as well as the name, so both are reported at once.
#[test]
fn a_password_below_a_name_that_no_variable_reaches_hides_neither_mistake() {
    let url = "postgres://ann:hunter2@db/reports";
    let load = |name: &str, entry: &str, variables: &[(&str, &str)]| {
        let file = format!(
            "database:\n  url: postgres://db/notes\n  named:\n    {name}:\n      {entry}\n"
        );
        let dir = files([("base.yaml", &file)]);
        let loader = notes(&dir).vars(variables.iter().copied());
        loader.load_config()
    };
    let in_file = format!("url: {url}");
    let error = load("my-reports", &in_file, &[]).unwrap_err();
    let mistakes: Vec<_> = error.mistakes().iter().map(Mistake::to_string).collect();
    let [secret, name] = mistakes.as_slice() else {
        panic!("{error}");
    };
    assert!(
        secret.starts_with("`database.named.my-reports.url` (") && secret.contains("no variable")
    );
    assert!(
        name.starts_with("invalid setting `database.named.my-reports` (from "),
        "{name}"
    );
    assert!(!format!("{error} {error:?}").contains("hunter2"), "{error}");

    let variable = "NOTES_DATABASE_NAMED_MY_REPORTS_URL";
    let error = load("my_reports", &in_file, &[]).unwrap_err().to_string();
    assert!(
        error.contains(&format!("set {variable} instead")),
        "{error}"
    );
    let config = load("my_reports", "pool_size: 2", &[(variable, url)]).unwrap();
    let named = &config.database.unwrap().named["my_reports"];
    assert_eq!((named.url.as_str(), named.pool_size), (url, 2));
}

/// In production, the advice for a missing key does not lead into the next mistake. Nor does it
/// name a file in an app that has none.
#[test]
fn a_missing_key_is_asked_for_as_a_variable_in_production_and_without_files() {
    #[derive(Debug, Clone, Deserialize)]
    #[allow(dead_code)]
    struct Own {
        signing_key: String,
    }
    let dir = files([]);
    let load_with = |loader: Loader, environment: &str| {
        let mut loader = loader.section::<Own>("own");
        if !environment.is_empty() {
            loader = loader.environment(environment);
        }
        loader.load_config().unwrap_err().to_string()
    };
    let load = |environment: &str| load_with(notes(&dir), environment);
    assert_eq!(
        load(""),
        "missing setting `own.signing_key`: set NOTES_OWN_SIGNING_KEY; production allows no \
         password or key in a settings file"
    );
    assert_eq!(
        load("test"),
        "missing setting `own.signing_key`: set NOTES_OWN_SIGNING_KEY or add it to a settings file"
    );
    for environment in ["", "staging", "test"] {
        assert_eq!(
            load_with(notes(&dir).without_files(), environment),
            "missing setting `own.signing_key`: set NOTES_OWN_SIGNING_KEY"
        );
    }
    // A setting that is not secret, and one of a section that can have several variables.
    let loader = notes(&dir)
        .without_files()
        .vars([("NOTES_DATABASE_POOL_SIZE", "3")])
        .section::<NotesSettings>("notes");
    assert_eq!(
        loader.load_config().unwrap_err().to_string(),
        "the settings have 2 mistakes:\n\
         - missing setting `database.url`: set NOTES_DATABASE_URL or DATABASE_URL\n\
         - missing setting `notes.max_notes`: set NOTES_NOTES_MAX_NOTES"
    );
}

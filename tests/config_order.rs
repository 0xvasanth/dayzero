//! Which source wins, and which files and variables are read.

#[path = "support/config/mod.rs"]
mod common;

use std::process::Command;

use common::{App, DB, env, files, only};
use dayzero::config::{Loader, LogFormat, Mistake, QueueKind, RedisConfig, ServerConfig};
use serde::Deserialize;

#[test]
fn defaults_apply_when_only_the_database_url_is_set() {
    let config: App = env([DB]).load().unwrap();

    assert_eq!(config.database.url, DB.1);
    assert_eq!(config.database.pool_size, 10);
    assert_eq!(config.redis.url, "redis://localhost:6379");
    assert_eq!(config.queue, None);
    assert_eq!(config.jobs.tries, 13);
    assert_eq!(config.jobs.lease_secs, 45);
    assert_eq!(config.server.addr(), "0.0.0.0:8080");
    assert_eq!(config.log.format, LogFormat::Pretty);
}

#[test]
fn variables_override_every_default() {
    let config: App = env([
        ("DATABASE_URL", "postgres://u:p@db.internal/app"),
        ("MYAPP_DATABASE_POOL_SIZE", "32"),
        ("REDIS_URL", "redis://cache.internal:6380"),
        ("MYAPP_QUEUE_PROVIDER", "sqs"),
        ("MYAPP_QUEUE_KEY_PREFIX", "prod"),
        ("MYAPP_QUEUE_REQUIRED", "false"),
        ("MYAPP_QUEUE_AWS_REGION", "eu-west-1"),
        ("MYAPP_JOBS_TRIES", "8"),
        ("MYAPP_JOBS_LEASE_SECS", "120"),
        ("PORT", "9000"),
        ("MYAPP_SERVER_HSTS", "true"),
        ("MYAPP_LOG_FORMAT", "json"),
        ("GOOGLE_CLOUD_PROJECT", "proj-123"),
        ("MYAPP_STORAGE_PUBLIC_BASE_URL", "https://cdn.example.com"),
        ("MYAPP_STORAGE_PROVIDER", "s3"),
        ("MYAPP_STORAGE_BUCKET", "notes"),
        ("MYAPP_STORAGE_PATH_STYLE", "1"),
        ("MYAPP_SIGNING_SECRET", "s3cret"),
    ])
    .load()
    .unwrap();

    assert_eq!(config.database.url, "postgres://u:p@db.internal/app");
    assert_eq!(config.database.pool_size, 32);
    assert_eq!(config.redis.url, "redis://cache.internal:6380");
    let queue = config.queue.unwrap();
    assert_eq!(queue.provider, QueueKind::Sqs);
    assert_eq!(queue.key_prefix, "prod");
    assert!(!queue.required);
    assert_eq!(queue.aws.region, "eu-west-1");
    assert_eq!(config.jobs.tries, 8);
    assert_eq!(config.jobs.lease_secs, 120);
    assert_eq!(config.server.port, 9000);
    assert!(config.server.hsts);
    assert_eq!(config.log.format, LogFormat::Json);
    assert_eq!(config.log.gcp_project.as_deref(), Some("proj-123"));
    let storage = config.storage.unwrap();
    assert_eq!(storage.public_base_url, "https://cdn.example.com");
    assert!(storage.path_style);
    assert_eq!(config.signing_secret.as_deref(), Some("s3cret"));
}

/// Adds one source at a time, from the lowest up. Each must beat all before it.
#[test]
fn each_source_beats_the_one_below() {
    let port = |base: bool, own: bool, vars: &[(&str, &str)]| {
        let dir = files([]);
        if base {
            std::fs::write(dir.path().join("base.yaml"), "server: {port: 1}").unwrap();
        }
        if own {
            std::fs::write(dir.path().join("development.yaml"), "server: {port: 2}").unwrap();
        }
        let config: App = Loader::new("MYAPP")
            .config_dir(dir.path())
            .environment("development")
            .vars(vars.iter().copied().chain([DB]))
            .load()
            .unwrap();
        config.server.port
    };
    let bare = ("PORT", "3");
    let single = ("MYAPP_SERVER_PORT", "4");
    let double = ("MYAPP__SERVER__PORT", "5");

    assert_eq!(port(false, false, &[]), 8080);
    assert_eq!(port(true, false, &[]), 1);
    assert_eq!(port(true, true, &[]), 2);
    assert_eq!(port(true, true, &[bare]), 3);
    assert_eq!(port(true, true, &[bare, single]), 4);
    assert_eq!(port(true, true, &[bare, single, double]), 5);
    assert_eq!(port(true, true, &[bare, double]), 5);
}

#[test]
fn layers_merge_field_by_field() {
    let dir = files([
        (
            "base.yaml",
            "database:\n  url: postgres://base/db\n  pool_size: 3\nserver:\n  host: base\n\
             jwt:\n  audiences: [c, d, e]\n",
        ),
        (
            "prod.yaml",
            "database:\n  pool_size: 4\njwt:\n  audiences: [a, b]\n",
        ),
    ]);
    let config: App = Loader::new("MYAPP")
        .config_dir(dir.path())
        .vars([
            ("MYAPP_ENV", "prod"),
            ("MYAPP_DATABASE_IDLE_TIMEOUT_SECS", "7"),
        ])
        .load()
        .unwrap();

    assert_eq!(config.database.url, "postgres://base/db");
    assert_eq!(config.database.pool_size, 4);
    assert_eq!(config.database.idle_timeout_secs, 7);
    assert_eq!(config.server.host, "base");
    // A list takes the place of the whole list below it.
    assert_eq!(config.jwt.audiences, ["a", "b"]);
}

#[test]
fn environment_call_beats_the_variable_and_neither_reads_only_base() {
    let dir = files([
        ("base.yaml", "server: {host: base}"),
        ("dev.yaml", "server: {host: dev}"),
        ("prod.yaml", "server: {host: prod}"),
    ]);
    let loader = |vars: Vec<(&'static str, &'static str)>| {
        Loader::new("MYAPP")
            .config_dir(dir.path())
            .vars([vec![DB], vars].concat())
    };
    let host = |loader: Loader| loader.load::<App>().unwrap().server.host;

    assert_eq!(host(loader(vec![])), "base");
    assert_eq!(host(loader(vec![("MYAPP_ENV", " ")])), "base");
    assert_eq!(host(loader(vec![("MYAPP_ENV", "dev")])), "dev");
    assert_eq!(
        host(loader(vec![("MYAPP_ENV", "dev")]).environment("prod")),
        "prod"
    );
}

#[test]
fn environment_name_cannot_leave_the_config_dir() {
    let err = env([DB, ("MYAPP_ENV", "../other")])
        .load::<App>()
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "invalid loader setup: MYAPP_ENV must be a plain name, not a path or `base`"
    );
}

/// The env variable selects a file, but an app may also want it as a setting.
#[test]
fn env_variable_reaches_an_env_field() {
    #[derive(Deserialize)]
    struct WithEnv {
        env: Option<String>,
    }
    let config: WithEnv = env([("MYAPP_ENV", "test")]).load().unwrap();
    assert_eq!(config.env.as_deref(), Some("test"));
}

#[test]
fn unprefixed_names_are_skipped_when_the_app_has_no_such_section() {
    #[derive(Debug, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Worker {
        redis: RedisConfig,
    }
    let config: Worker = env([DB, ("PORT", "9000"), ("REDIS_URL", "redis://r")])
        .load()
        .unwrap();
    assert_eq!(config.redis.url, "redis://r");
}

#[test]
fn dotenv_file_is_opt_in_and_loses_to_real_variables() {
    let dir = files([(
        ".env",
        "DATABASE_URL=postgres://dotenv/db\nMYAPP_SERVER_HOST=dotenv\nMYAPP_SERVER_PORT=1\n\
         MYAPP_LOG_LEVEL=\nMYAPP_LOG_FORMAT=json\n",
    )]);
    let base = env([DB, ("MYAPP_SERVER_PORT", "2"), ("MYAPP_LOG_FORMAT", "")]);

    let without: App = base.clone().load().unwrap();
    assert_eq!(without.server.host, "0.0.0.0");

    let with: App = base.dotenv_path(dir.path().join(".env")).load().unwrap();
    assert_eq!(with.database.url, DB.1);
    assert_eq!(with.server.host, "dotenv");
    assert_eq!(with.server.port, 2);
    assert_eq!(with.log.level, "info");
    // A blank real variable is unset, so it does not hide the file's value.
    assert_eq!(with.log.format, LogFormat::Json);
}

#[test]
fn missing_dotenv_file_is_fine() {
    assert!(env([DB]).dotenv_path("no/such/.env").load::<App>().is_ok());
}

/// Runs in a child process, which has its own directory and environment.
#[test]
fn reads_the_process_environment_the_nearest_dotenv_and_the_default_directory() {
    const CHILD: &str = "CONFIG_TEST_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let loader = Loader::new("MYAPP");
        let config: App = loader.clone().dotenv().load().unwrap();
        assert_eq!(config.database.url, "postgres://process/db");
        assert_eq!(config.server.host, "from-dotenv");
        assert_eq!(config.server.port, 77);
        // Loading does not change the process environment.
        assert!(std::env::var_os("MYAPP_SERVER_HOST").is_none());
        let plain: App = loader.clone().load().unwrap();
        assert_eq!(plain.server.host, "0.0.0.0");
        // One that is there and cannot be read is not passed over for that of a parent.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(".env", ".env").unwrap();
            let error = loader.dotenv().load::<App>().unwrap_err().to_string();
            assert!(error.contains(".env: it could not be read: "), "{error}");
        }
        return;
    }
    let dir = files([(
        ".env",
        "DATABASE_URL=postgres://dotenv/db\nMYAPP_SERVER_HOST=from-dotenv\n",
    )]);
    let service = dir.path().join("service");
    std::fs::create_dir_all(service.join("config")).unwrap();
    std::fs::write(service.join("config/base.yaml"), "server: {port: 77}").unwrap();

    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "reads_the_process_environment_the_nearest_dotenv_and_the_default_directory",
        ])
        .current_dir(service)
        .env(CHILD, "1")
        .env("DATABASE_URL", "postgres://process/db")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}"
    );
}

#[test]
fn an_empty_file_or_section_is_the_same_as_none() {
    let dir = files([
        ("base.yaml", "# nothing yet\n"),
        ("development.yaml", "server:\nredis:\n  url:\n"),
    ]);
    let config: App = Loader::new("MYAPP")
        .config_dir(dir.path())
        .environment("development")
        .vars([DB])
        .load()
        .unwrap();
    assert_eq!(config.server, ServerConfig::default());
    assert_eq!(config.redis, RedisConfig::default());
}

#[test]
fn empty_prefix_is_refused() {
    let err = Loader::new("_").vars([DB]).load::<App>().unwrap_err();
    assert!(matches!(only(&err), Mistake::Setup(_)));
}

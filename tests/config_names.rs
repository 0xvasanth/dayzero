//! Matching variable names to settings, and old names to new ones.

#[path = "support/config/mod.rs"]
mod common;

use std::collections::HashMap;

use common::{App, DB, env, files, only};
use dayzero::config::{DatabaseConfig, Loader, LogConfig, Mistake, QueueConfig, StorageConfig};
use serde::Deserialize;

#[test]
fn app_sections_are_reached_by_either_form() {
    let config: App = env([
        DB,
        ("MYAPP_JWT_SIGNING_KEY", "k"),
        ("MYAPP__JWT__ACCESS_TOKEN_EXPIRY_MINUTES", "15"),
        ("MYAPP_JWT_AUDIENCES", "web, cli,"),
    ])
    .load()
    .unwrap();
    assert_eq!(config.jwt.signing_key, "k");
    assert_eq!(config.jwt.access_token_expiry_minutes, 15);
    assert_eq!(config.jwt.audiences, ["web", "cli"]);
}

#[test]
fn sections_nest_through_options_newtypes_and_renames() {
    #[derive(Deserialize)]
    struct Root {
        oauth_providers: Option<Providers>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Providers {
        git_hub: Wrapper,
    }
    #[derive(Deserialize)]
    struct Wrapper(Provider);
    #[derive(Deserialize)]
    #[serde(rename_all = "kebab-case")]
    struct Provider {
        client_id: String,
        client_secret: String,
    }
    let config: Root = env([
        ("MYAPP_OAUTH_PROVIDERS_GIT_HUB_CLIENT_ID", "id"),
        ("MYAPP__OAUTH_PROVIDERS__GIT_HUB__CLIENT_SECRET", "secret"),
    ])
    .load()
    .unwrap();
    let provider = config.oauth_providers.unwrap().git_hub.0;
    assert_eq!(
        (provider.client_id.as_str(), provider.client_secret.as_str()),
        ("id", "secret")
    );
}

#[test]
fn a_misspelt_variable_is_reported_with_every_other_one() {
    let err = env([
        DB,
        ("MYAPP_DATABSE_URL", "x"),
        ("MYAPP__SERVER__PROT", "1"),
        ("MYAPP_DATABASE", "x"),
        ("MYAPP_SERVER__PORT", "1"),
        ("MYAPP_http_port", "1"),
        ("MYAPPLE_PORT", "not ours"),
    ])
    .load::<App>()
    .unwrap_err();
    let names: Vec<&str> = err
        .mistakes()
        .iter()
        .map(|mistake| match mistake {
            Mistake::UnknownVariable { name, .. } => name.as_str(),
            other => panic!("{other}"),
        })
        .collect();
    assert_eq!(
        names,
        [
            "MYAPP_DATABASE",
            "MYAPP_DATABSE_URL",
            "MYAPP_SERVER__PORT",
            "MYAPP__SERVER__PROT",
            "MYAPP_http_port"
        ]
    );
}

#[test]
fn ignored_variables_are_accepted() {
    let loader = env([
        DB,
        ("MYAPP_SERVICE_HOST", "10.0.0.1"),
        ("MYAPP_SERVICE_PORT", "80"),
        ("MYAPP_CONFIG_DIR", "/etc"),
    ]);
    let partly = loader
        .clone()
        .ignore("MYAPP_SERVICE_*")
        .load::<App>()
        .unwrap_err();
    assert!(
        partly
            .to_string()
            .contains("no setting matches MYAPP_CONFIG_DIR;"),
        "{partly}"
    );
    assert!(
        loader
            .ignore("MYAPP_SERVICE_*")
            .ignore("MYAPP_CONFIG_DIR")
            .load::<App>()
            .is_ok()
    );
}

/// Kubernetes gives every container these variables for each service in its namespace, so an app
/// `myapp` next to a service `myapp-server` finds the address of that service in the variable of
/// its own port.
#[test]
fn the_address_of_a_kubernetes_service_is_not_taken_for_a_setting() {
    let dir = files([("base.yaml", "server:\n  port: 9000\n")]);
    let service = [
        DB,
        ("MYAPP_SERVER_SERVICE_HOST", "10.0.0.1"),
        ("MYAPP_SERVER_SERVICE_PORT", "80"),
        ("MYAPP_SERVER_SERVICE_PORT_HTTP", "80"),
        ("MYAPP_SERVER_PORT", "tcp://10.0.0.1:80"),
        ("MYAPP_SERVER_PORT_80_TCP", "tcp://10.0.0.1:80"),
        ("MYAPP_SERVER_PORT_80_TCP_ADDR", "10.0.0.1"),
        ("MYAPP_SERVER_PORT_80_TCP_PORT", "80"),
        ("MYAPP_SERVER_PORT_80_TCP_PROTO", "tcp"),
    ];
    let port = |loader: Loader| loader.load::<App>().map(|app| app.server.port);
    assert_eq!(port(env(service)).unwrap(), 8080);
    assert_eq!(port(env(service).config_dir(dir.path())).unwrap(), 9000);
    // What the container sets itself replaces what Kubernetes gives it.
    let own = env(service).vars(service.map(|(name, value)| match name {
        "MYAPP_SERVER_PORT" => (name, "7000"),
        _ => (name, value),
    }));
    assert_eq!(port(own).unwrap(), 7000);
}

#[test]
fn an_address_as_a_port_is_a_mistake_unless_it_belongs_to_a_kubernetes_service() {
    for other in ["MYAPP_QUEUE_SERVICE_HOST", "MYAPP_SERVICE_HOST"] {
        let error = env([
            DB,
            (other, "10.0.0.1"),
            ("MYAPP_SERVER_PORT", "tcp://0.0.0.0:80"),
        ]);
        let error = error.load::<App>().unwrap_err();
        assert!(
            matches!(only(&error), Mistake::Invalid { key, .. } if key == "server.port"),
            "{error}"
        );
    }
    // The other names of a service can be settings of the app.
    #[derive(Debug, Deserialize)]
    struct Root {
        billing: Billing,
    }
    #[derive(Debug, Deserialize)]
    struct Billing {
        service_host: String,
        port: String,
    }
    let loader = env([
        ("MYAPP_BILLING_SERVICE_HOST", "billing.internal"),
        ("MYAPP_BILLING_PORT", "443"),
    ]);
    let billing = loader.load::<Root>().unwrap().billing;
    assert_eq!(
        (billing.service_host.as_str(), billing.port.as_str()),
        ("billing.internal", "443")
    );
}

#[test]
fn a_name_that_fits_two_settings_is_refused_until_spelled_out() {
    #[derive(Debug, Deserialize)]
    struct Root {
        llm: Option<Llm>,
        llm_api_key: Option<String>,
    }
    #[derive(Debug, Deserialize)]
    struct Llm {
        api_key: String,
    }
    let err = env([("MYAPP_LLM_API_KEY", "k")])
        .load::<Root>()
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "MYAPP_LLM_API_KEY could mean llm.api_key or llm_api_key; \
         use the MYAPP__SECTION__FIELD form"
    );
    let config: Root = env([("MYAPP__LLM__API_KEY", "a"), ("MYAPP__LLM_API_KEY", "b")])
        .load()
        .unwrap();
    assert_eq!(config.llm.unwrap().api_key, "a");
    assert_eq!(config.llm_api_key.as_deref(), Some("b"));
}

#[test]
fn maps_take_keys_from_variable_names() {
    #[derive(Deserialize)]
    struct Root {
        labels: HashMap<String, String>,
        providers: HashMap<String, Provider>,
    }
    #[derive(Deserialize)]
    struct Provider {
        client_id: String,
    }
    let config: Root = env([
        ("MYAPP_LABELS_TEAM_NAME", "007"),
        ("MYAPP_PROVIDERS_GOOGLE_CLIENT_ID", "g"),
        ("MYAPP__PROVIDERS__GIT_HUB__CLIENT_ID", "h"),
    ])
    .load()
    .unwrap();
    assert_eq!(config.labels["team_name"], "007");
    assert_eq!(config.providers["google"].client_id, "g");
    assert_eq!(config.providers["git_hub"].client_id, "h");
}

#[derive(Debug, Deserialize)]
struct Flat {
    #[serde(flatten)]
    core: Core,
    storage: AppStorage,
    billing: Option<Billing>,
}
#[derive(Debug, Deserialize)]
struct Core {
    database: DatabaseConfig,
    #[serde(default)]
    log: LogConfig,
    extra: Option<Billing>,
}
#[derive(Debug, Deserialize)]
struct AppStorage {
    #[serde(flatten)]
    shared: StorageConfig,
    evidence_bucket: String,
}
#[derive(Debug, Deserialize)]
struct Billing {
    api_key: String,
}

/// Flattening hides field names, yet the shared sections and the visible fields work.
#[test]
fn flattened_shared_sections_still_load() {
    let config: Flat = env([
        DB,
        ("MYAPP_DATABASE_POOL_SIZE", "20"),
        ("MYAPP_LOG_LEVEL", "123"),
        ("MYAPP_STORAGE_PROVIDER", "s3"),
        ("MYAPP_STORAGE_BUCKET", "12345678"),
        ("MYAPP_STORAGE_REQUIRED", "1"),
        ("MYAPP_STORAGE_EVIDENCE_BUCKET", "e"),
        ("MYAPP_BILLING_API_KEY", "123"),
        ("MYAPP__EXTRA__API_KEY", "007"),
    ])
    .load()
    .unwrap();
    assert_eq!(config.core.database.url, DB.1);
    assert_eq!(config.core.database.pool_size, 20);
    assert_eq!(config.core.log.level, "123");
    assert_eq!(config.storage.shared.bucket, "12345678");
    assert!(config.storage.shared.required);
    assert_eq!(config.storage.evidence_bucket, "e");
    assert_eq!(config.billing.unwrap().api_key, "123");
    assert_eq!(config.core.extra.unwrap().api_key, "007");
}

/// serde would ignore a wrong key here without a word, so the loader must speak up.
#[test]
fn a_name_that_flattening_hides_is_reported() {
    let err = env([
        DB,
        ("MYAPP_STORAGE_EVIDENCE_BUCKET", "e"),
        ("MYAPP_EXTRA_API_KEY", "k"),
    ])
    .load::<Flat>()
    .unwrap_err();
    assert!(
        err.to_string()
            .contains("no setting matches MYAPP_EXTRA_API_KEY;"),
        "{err}"
    );
}

#[test]
fn a_type_with_no_visible_fields_still_gets_the_shared_names() {
    let value: serde_json::Value = env([DB, ("MYAPP_SERVER_PORT", "80"), ("MYAPP__MY__KEY", "0x")])
        .load()
        .unwrap();
    assert_eq!(
        value,
        serde_json::json!({
            "database": {"url": DB.1}, "server": {"port": 80}, "my": {"key": "0x"}
        })
    );
}

#[test]
fn a_variable_cannot_be_both_a_value_and_a_section() {
    for names in [
        ["MYAPP__A", "MYAPP__A__B"],
        ["MYAPP__A__B", "MYAPP__A__B__C"],
    ] {
        let err = env(names.map(|name| (name, "x")))
            .load::<serde_json::Value>()
            .unwrap_err();
        assert!(
            matches!(only(&err), Mistake::ConflictingVariable { .. }),
            "{err}"
        );
    }
}

// Aliases

fn renamed(loader: Loader) -> Loader {
    loader
        .alias("observability.log_level", "log.level")
        .alias("aws.s3", "aws")
        .alias("MYAPP_QUEUE_PREFIX", "queue.key_prefix")
        .alias("QUEUE_PREFIX", "MYAPP_QUEUE_KEY_PREFIX")
        .alias("POSTGRES_DSN", "DATABASE_URL")
}

#[test]
fn old_yaml_keys_and_sections_load() {
    let dir = files([(
        "base.yaml",
        "observability: {log_level: debug}\n\
         aws: {region: eu, s3: {access_key: 0123, region: ignored}}\n",
    )]);
    let config: App = renamed(env([DB]))
        .config_dir(dir.path())
        // Production allows no key in a file.
        .environment("test")
        .load()
        .unwrap();
    assert_eq!(config.log.level, "debug");
    assert_eq!(config.aws.access_key, "0123");
    assert_eq!(config.aws.region, "eu");
}

#[test]
fn old_variables_load() {
    let config: App = renamed(env([
        ("POSTGRES_DSN", "postgres://old"),
        ("MYAPP_OBSERVABILITY_LOG_LEVEL", "debug"),
        ("MYAPP_AWS_S3_ACCESS_KEY", "a"),
        ("MYAPP__AWS__S3__SECRET_KEY", "b"),
        ("MYAPP_QUEUE_PROVIDER", "redis"),
        ("QUEUE_PREFIX", "q"),
    ]))
    .load()
    .unwrap();
    assert_eq!(config.database.url, "postgres://old");
    assert_eq!(config.log.level, "debug");
    assert_eq!(config.aws.access_key, "a");
    assert_eq!(config.aws.secret_key, "b");
    assert_eq!(config.queue.unwrap().key_prefix, "q");
}

#[test]
fn the_new_name_wins_within_a_file_and_within_the_environment() {
    let dir = files([(
        "base.yaml",
        "observability: {log_level: old}\nlog: {level: new}\n",
    )]);
    let config: App = renamed(env([DB])).config_dir(dir.path()).load().unwrap();
    assert_eq!(config.log.level, "new");

    let config: App = renamed(env([
        ("POSTGRES_DSN", "postgres://old"),
        ("DATABASE_URL", "postgres://new"),
        // Old in the stronger form, new in the weaker one.
        ("MYAPP__OBSERVABILITY__LOG_LEVEL", "old"),
        ("MYAPP_LOG_LEVEL", "new"),
        ("MYAPP_QUEUE_PROVIDER", "redis"),
        ("MYAPP_QUEUE_PREFIX", "old"),
        ("MYAPP_QUEUE_KEY_PREFIX", "new"),
    ]))
    .load()
    .unwrap();
    assert_eq!(config.database.url, "postgres://new");
    assert_eq!(config.log.level, "new");
    assert_eq!(config.queue.unwrap().key_prefix, "new");
}

#[test]
fn an_old_name_in_a_later_source_beats_a_new_name_in_an_earlier_one() {
    let dir = files([
        ("base.yaml", "log: {level: base}\n"),
        ("prod.yaml", "observability: {log_level: prod}\n"),
    ]);
    let loader = |vars: &[(&'static str, &'static str)]| {
        renamed(Loader::new("MYAPP"))
            .config_dir(dir.path())
            .environment("prod")
            .vars(vars.iter().copied().chain([DB]))
    };
    assert_eq!(loader(&[]).load::<App>().unwrap().log.level, "prod");
    let vars = [("MYAPP_OBSERVABILITY_LOG_LEVEL", "env")];
    assert_eq!(loader(&vars).load::<App>().unwrap().log.level, "env");
}

#[test]
fn the_first_of_several_old_names_wins() {
    let dir = files([("base.yaml", "a: {level: first}\nb: {level: second}\n")]);
    let aliased = |loader: Loader| {
        loader
            .alias("a.level", "log.level")
            .alias("b.level", "log.level")
    };

    let config: App = aliased(env([DB])).config_dir(dir.path()).load().unwrap();
    assert_eq!(config.log.level, "first");
    let vars = [DB, ("MYAPP_A_LEVEL", "first"), ("MYAPP_B_LEVEL", "second")];
    assert_eq!(aliased(env(vars)).load::<App>().unwrap().log.level, "first");
}

#[test]
fn a_value_can_become_a_section_of_the_same_name() {
    for (text, level) in [("log: debug", "debug"), ("log: {level: warn}", "warn")] {
        let dir = files([("base.yaml", text)]);
        let config: App = env([DB])
            .alias("log", "log.level")
            .config_dir(dir.path())
            .load()
            .unwrap();
        assert_eq!(config.log.level, level);
    }
    let vars = [DB, ("MYAPP_LOG", "debug"), ("MYAPP_LOG_FORMAT", "json")];
    let config: App = env(vars).alias("log", "log.level").load().unwrap();
    assert_eq!(config.log.level, "debug");
}

/// An emptied section must go too, or strict types refuse the file.
#[test]
fn moving_an_old_key_leaves_nothing_behind() {
    #[derive(Debug, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Strict {
        queue: QueueConfig,
    }
    let dir = files([(
        "base.yaml",
        "old: {deep: {name: n}}\nqueue: {provider: redis}\n",
    )]);
    let config: Strict = env([])
        .alias("old.deep.name", "queue.key_prefix")
        .config_dir(dir.path())
        .load()
        .unwrap();
    assert_eq!(config.queue.key_prefix, "n");
}

#[test]
fn an_alias_to_a_setting_that_does_not_exist_is_refused() {
    for new in [
        "log.levle",
        "MYAPP_LOG_LEVLE",
        "MYAPP__LOG__LEVLE",
        "SOMETHING",
    ] {
        let err = env([DB]).alias("old.level", new).load::<App>().unwrap_err();
        assert!(
            matches!(only(&err), Mistake::Setup(m) if m.contains(new)),
            "{err}"
        );
    }
}

#[test]
fn an_alias_can_point_a_well_known_name_elsewhere() {
    #[derive(Deserialize)]
    struct Root {
        port: u16,
    }
    let config: Root = env([("PORT", "4000")])
        .alias("PORT", "port")
        .load()
        .unwrap();
    assert_eq!(config.port, 4000);
}

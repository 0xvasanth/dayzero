//! Keys of maps that are written in one way in one source and in another way in the next.

#[path = "support/config/mod.rs"]
mod common;

use std::collections::BTreeMap;

use common::{files, only};
use dayzero::config::{Config, KafkaConfig, Loader, Mistake};
use serde::Deserialize;

type Entries = BTreeMap<String, String>;

/// A loader for an app `NOTES` in development, with these files and variables.
fn loader(dir: &tempfile::TempDir, vars: &[(&str, &str)]) -> Loader {
    Loader::new("NOTES")
        .config_dir(dir.path())
        .environment("development")
        .vars(vars.iter().copied())
}

/// The entries under any spelling, which must be there once.
fn entries<const N: usize>(map: &Entries, separator: &str) -> [(String, String); N] {
    let plain = |(name, value): (&String, &String)| {
        let name = name.to_ascii_lowercase().replace('_', separator);
        (name, value.clone())
    };
    let entries: Vec<_> = map.iter().map(plain).collect();
    entries.try_into().unwrap_or_else(|all| panic!("{all:?}"))
}

fn owned<const N: usize>(entries: [(&str, &str); N]) -> [(String, String); N] {
    entries.map(|(name, value)| (name.to_owned(), value.to_owned()))
}

/// Every pair of sources, with a different spelling in each.
#[test]
fn a_later_source_wins_whatever_the_form_of_a_header_or_a_kafka_option() {
    let base = "server: {headers: {X-Frame-Options: base, x-extra: base}}\n\
                kafka: {options: {compression.type: base, client.id: base}}\n";
    let own = "server: {headers: {x-frame-options: own}}\n\
               kafka: {options: {COMPRESSION_TYPE: own}}\n";
    let dotenv = "NOTES_SERVER_HEADERS_X_FRAME_OPTIONS=dotenv\n\
                  NOTES_KAFKA_OPTIONS_COMPRESSION_TYPE=dotenv\n";
    let real = [
        ("NOTES_SERVER_HEADERS_x_frame_options", "real"),
        ("NOTES_KAFKA_OPTIONS_compression.type", "real"),
    ];
    let double = [
        ("NOTES__SERVER__HEADERS__X_FRAME_OPTIONS", "double"),
        ("NOTES__KAFKA__OPTIONS__COMPRESSION_TYPE", "double"),
    ];
    // Which of them there are, and which one wins.
    for (sources, expected) in [
        (&["base"][..], "base"),
        (&["base", "own"], "own"),
        (&["base", "dotenv"], "dotenv"),
        (&["base", "own", "dotenv"], "dotenv"),
        (&["base", "own", "real"], "real"),
        (&["base", "own", "dotenv", "real"], "real"),
        (&["base", "own", "dotenv", "real", "double"], "double"),
    ] {
        let has = |name| sources.contains(&name);
        let text = |name, text| if has(name) { text } else { "" };
        let dir = files([
            ("base.yaml", base),
            ("development.yaml", text("own", own)),
            (".env", text("dotenv", dotenv)),
        ]);
        let vars = [
            if has("real") { &real[..] } else { &[] },
            if has("double") { &double[..] } else { &[] },
        ];
        let loader = loader(&dir, &vars.concat()).dotenv_path(dir.path().join(".env"));
        let config = loader.load_config().unwrap();
        let headers = [("x-frame-options", expected), ("x-extra", "base")];
        let mut headers = owned(headers);
        headers.sort();
        let mut found = entries(&config.server.headers, "-");
        found.sort();
        assert_eq!(found, headers, "{sources:?}");
        let options = [("client.id", "base"), ("compression.type", expected)];
        let mut found = entries(&config.kafka.unwrap().options, ".");
        found.sort();
        assert_eq!(found, owned(options), "{sources:?}");
    }
}

/// A shared section can have another name, or stand inside of one of the app's own.
#[test]
fn the_forms_of_a_key_count_wherever_a_shared_section_stands() {
    #[derive(Clone, Deserialize)]
    struct Billing {
        events: KafkaConfig,
    }
    let dir = files([
        (
            "base.yaml",
            "billing: {events: {options: {linger.ms: '1'}}}\nstream: {options: {linger.ms: '1'}}",
        ),
        (
            "development.yaml",
            "billing: {events: {options: {LINGER_MS: '2'}}}\nstream: {options: {linger_ms: '2'}}",
        ),
    ]);
    let config = loader(&dir, &[])
        .section::<Billing>("billing")
        .section::<KafkaConfig>("stream")
        .load_config()
        .unwrap();
    let expected = owned([("linger.ms", "2")]);
    let billing = config.section::<Billing>().unwrap();
    assert_eq!(entries(&billing.events.options, "."), expected);
    let stream = config.section::<KafkaConfig>().unwrap();
    assert_eq!(entries(&stream.options, "."), expected);
}

/// Whatever comes later: a mistake that shows only in one environment is found too late.
#[test]
fn two_forms_of_one_key_in_one_file_are_named_with_their_lines() {
    let twice = "server:\n  headers:\n    x-extra: a\n    X_Extra: hunter2\n\
                 kafka:\n  options:\n    client.id: a\n    linger.ms: '1'\n    CLIENT_ID: hunter2\n";
    let once = "server: {headers: {x_extra: b}}\nkafka: {options: {client_id: b}}\n";
    for (base, own, name) in [
        (twice, "", "base.yaml"),
        (twice, once, "base.yaml"),
        (once, twice, "development.yaml"),
    ] {
        let dir = files([("base.yaml", base), ("development.yaml", own)]);
        let error = loader(&dir, &[]).load_config().unwrap_err();
        let file = dir.path().join(name);
        let mut found: Vec<_> = error
            .mistakes()
            .iter()
            .map(|mistake| match mistake {
                Mistake::Invalid { key, sources, .. } => (key.as_str(), sources.clone()),
                other => panic!("{other}"),
            })
            .collect();
        found.sort();
        let lines = |lines: [u8; 2]| lines.map(|line| format!("{}:{line}", file.display()));
        let expected = [
            ("kafka.options.client.id", lines([7, 9]).to_vec()),
            ("server.headers.x-extra", lines([3, 4]).to_vec()),
        ];
        assert_eq!(found, expected);
        let text = error.to_string();
        assert!(text.contains("mean the same"), "{text}");
        assert!(!text.contains("hunter2"), "{text}");
    }
}

#[test]
fn two_variables_for_one_key_are_named() {
    for names in [
        [
            "NOTES_SERVER_HEADERS_X_EXTRA",
            "NOTES_SERVER_HEADERS_x_extra",
        ],
        [
            "NOTES__KAFKA__OPTIONS__CLIENT.ID",
            "NOTES__KAFKA__OPTIONS__CLIENT_ID",
        ],
    ] {
        let dir = files([]);
        let vars = names.map(|name| (name, "hunter2"));
        let error = loader(&dir, &vars).load_config().unwrap_err();
        let Mistake::Invalid { sources, .. } = only(&error) else {
            panic!("{error}");
        };
        assert_eq!(sources, &names);
        assert!(!error.to_string().contains("hunter2"), "{error}");
        // In `.env` as well.
        let dir = files([(".env", &names.map(|name| format!("{name}=x\n")).concat())]);
        let loader = loader(&dir, &[]).dotenv_path(dir.path().join(".env"));
        let error = loader.load_config().unwrap_err();
        assert!(matches!(only(&error), Mistake::Invalid { .. }), "{error}");
    }
}

#[derive(Debug, Clone, Deserialize)]
struct Shop {
    #[serde(default)]
    limits: BTreeMap<String, u32>,
    #[serde(default)]
    providers: BTreeMap<String, Provider>,
}

#[derive(Debug, Clone, Deserialize)]
struct Provider {
    client_id: String,
    client_secret: String,
}

fn shop(loader: Loader) -> Shop {
    let config = loader.section::<Shop>("shop").load_config().unwrap();
    config.section::<Shop>().unwrap().clone()
}

/// A variable has no other way to spell these keys, and the app looks for its own spelling.
#[test]
fn a_variable_changes_the_entry_of_a_file_and_leaves_the_form_of_its_key_to_the_app() {
    let dir = files([(
        "base.yaml",
        "shop:\n  limits: {free-plan: 1, goldPlan: 1, X-RateLimit: 1, a/b: 1}\n  \
         providers: {git-hub: {client_id: me}}\n",
    )]);
    let vars = [
        ("NOTES_SHOP_LIMITS_FREE_PLAN", "2"),
        ("NOTES__SHOP__LIMITS__GOLD_PLAN", "2"),
        ("NOTES_SHOP_LIMITS_X_RATELIMIT", "2"),
        ("NOTES_SHOP_LIMITS_A_B", "2"),
        ("NOTES_SHOP_LIMITS_NEW_PLAN", "2"),
        ("NOTES_SHOP_PROVIDERS_GIT_HUB_CLIENT_SECRET", "hunter2"),
    ];
    let shop = shop(loader(&dir, &vars));
    let limits: Vec<_> = shop.limits.iter().map(|(key, n)| (&**key, *n)).collect();
    let expected = [
        ("X-RateLimit", 2),
        ("a/b", 2),
        ("free-plan", 2),
        ("goldPlan", 2),
        ("new_plan", 2),
    ];
    assert_eq!(limits, expected);
    let [(name, provider)] = shop.providers.iter().collect::<Vec<_>>()[..] else {
        panic!("{:?}", shop.providers.keys());
    };
    assert_eq!(name, "git-hub");
    assert_eq!(provider.client_id, "me");
    assert_eq!(provider.client_secret, "hunter2");
}

/// Only the app knows whether two of its keys mean the same, so none of them gets lost.
#[test]
fn keys_of_the_app_that_differ_in_their_form_are_different_keys_in_files() {
    let dir = files([
        (
            "base.yaml",
            "shop: {limits: {/notes/new: 1, Ann: 1, ann: 1}}",
        ),
        (
            "development.yaml",
            "shop: {limits: {/notes-new: 2, ann: 2}}",
        ),
    ]);
    let limits = shop(loader(&dir, &[])).limits;
    let expected = [("/notes-new", 2), ("/notes/new", 1), ("Ann", 1), ("ann", 2)];
    assert_eq!(limits, expected.map(|(key, n)| (key.to_owned(), n)).into());

    // A variable that could mean both of two changes neither.
    let limits = shop(loader(&dir, &[("NOTES__SHOP__LIMITS___NOTES_NEW", "3")])).limits;
    assert_eq!((limits["/notes-new"], limits["/notes/new"]), (2, 1));
    assert_eq!(limits["_notes_new"], 3);
}

/// Serde accepts both names of a field, and only one of them at a time.
#[test]
fn a_field_with_two_spellings_can_change_its_spelling_between_sources() {
    #[derive(Clone, Deserialize)]
    struct Own {
        #[serde(alias = "maxNotes")]
        max_notes: u32,
    }
    let dir = files([
        ("base.yaml", "own: {maxNotes: 1}"),
        ("development.yaml", "own: {max_notes: 2}"),
    ]);
    let read = |loader: Loader| {
        let config = loader.section::<Own>("own").load_config().unwrap();
        config.section::<Own>().unwrap().max_notes
    };
    assert_eq!(read(loader(&dir, &[])), 2);
    assert_eq!(read(loader(&dir, &[("NOTES_OWN_MAX_NOTES", "3")])), 3);
}

/// The first file is fine, although it has the same keys in another form.
#[test]
fn a_wrong_value_is_found_in_the_source_that_wrote_it() {
    let dir = files([
        (
            "base.yaml",
            "server: {headers: {X-Extra: fine}}\nkafka: {options: {linger.ms: 1}}\n\
             shop: {limits: {free-plan: 1, gold-plan: 1}}\n",
        ),
        (
            "development.yaml",
            "log: {level: debug}\nserver:\n  headers: {x_extra: \"a\\nb\"}\nkafka:\n  options:\n    \
             client.id: a\n    LINGER_MS: [1]\nshop:\n  limits:\n    free-plan: many\n",
        ),
    ]);
    let vars = [("NOTES_SHOP_LIMITS_GOLD_PLAN", "many")];
    let loader = loader(&dir, &vars).section::<Shop>("shop");
    let error = loader.load_config().unwrap_err();
    let mut found: Vec<_> = error
        .mistakes()
        .iter()
        .map(|mistake| match mistake {
            Mistake::Invalid { key, sources, .. } => (key.as_str(), sources.clone()),
            other => panic!("{other}"),
        })
        .collect();
    found.sort();
    let line = |line: u8| {
        let file = dir.path().join("development.yaml");
        vec![format!("{}:{line}", file.display())]
    };
    let expected = [
        ("kafka.options.LINGER_MS", line(7)),
        ("server.headers", line(3)),
        ("shop.limits.free-plan", line(10)),
        ("shop.limits.gold-plan", vec![vars[0].0.to_owned()]),
    ];
    assert_eq!(found, expected);
}

/// An old name is another name, so the new one wins in any form.
#[test]
fn the_new_name_of_a_map_wins_over_the_old_one_in_any_form() {
    let dir = files([(
        "base.yaml",
        "web: {headers: {X-Extra: old, x-more: old}}\nserver: {headers: {x_extra: new}}\n",
    )]);
    let config: Config = loader(&dir, &[])
        .alias("web.headers", "server.headers")
        .load_config()
        .unwrap();
    let mut found = entries(&config.server.headers, "-");
    found.sort();
    assert_eq!(found, owned([("x-extra", "new"), ("x-more", "old")]));
}

/// The advice for a password in a file has to work.
#[test]
fn the_variable_for_a_secret_header_is_named() {
    let dir = files([(
        "base.yaml",
        "server: {headers: {x-api-key: hunter2, X-RateLimit-Key: hunter2}}\n",
    )]);
    let load = |vars: &[(&str, &str)]| loader(&dir, vars).environment("production").load_config();
    std::fs::write(dir.path().join("production.yaml"), "").unwrap();
    let error = load(&[]).unwrap_err();
    let variables: Vec<_> = error
        .mistakes()
        .iter()
        .map(|mistake| match mistake {
            Mistake::SecretInFile { variable, .. } => variable.as_deref(),
            other => panic!("{other}"),
        })
        .collect();
    assert_eq!(variables, [None, Some("NOTES_SERVER_HEADERS_X_API_KEY")]);
    std::fs::write(dir.path().join("base.yaml"), "").unwrap();
    let config = load(&[("NOTES_SERVER_HEADERS_X_API_KEY", "k")]).unwrap();
    assert_eq!(
        entries(&config.server.headers, "-"),
        owned([("x-api-key", "k")])
    );
}

/// A key that does not exist is not another form of the one that does.
#[test]
fn an_unknown_key_beside_the_right_one_is_one_mistake() {
    for (right, wrong) in [("port", "PORT"), ("body_limit_bytes", "bodyLimitBytes")] {
        let text = format!("server: {{{right}: 1, {wrong}: 2}}\n");
        let dir = files([("base.yaml", text.as_str())]);
        let error = loader(&dir, &[]).load_config().unwrap_err();
        match only(&error) {
            Mistake::UnknownKey { key, .. } => assert_eq!(*key, format!("server.{wrong}")),
            other => panic!("{other}"),
        }
    }
}

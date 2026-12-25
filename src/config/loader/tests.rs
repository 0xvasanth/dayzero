//! Checks over every section of `Config`, so that a new one cannot forget them.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::config::Config;
use crate::config::loader::names::{Path, child};
use crate::config::loader::probe::{Node, probe};
use crate::config::loader::read::Reader;
use crate::config::loader::report::Report;
use crate::config::loader::schema::{Schema, dayzero_setting};
use crate::config::loader::tree::{Kind, Leaf, Leaves, Origin, empty, replace};
use crate::config::secrets::is_secret_key;

/// Every setting of `Config`. A map gets the key `x`, and a section that can hold itself, as
/// under `named`, is followed once.
fn settings(path: &[String], found: &mut Vec<Path>) {
    let below = match probe::<Config>(path) {
        Node::Struct(keys) => keys.to_vec(),
        Node::Map => vec!["x"],
        _ => return found.push(path.to_vec()),
    };
    if path.iter().filter(|key| *key == "named").count() < 2 {
        below
            .into_iter()
            .for_each(|key| settings(&child(path, key), found));
    }
}

/// `Config` with only this setting, whatever else is missing.
fn config_with(path: &[String], text: &str) -> Option<Config> {
    let schema = Schema::new(dayzero_setting, Vec::new());
    let mut leaves = Leaves::default();
    let leaf = leaves.add(Leaf {
        text: text.into(),
        kind: Kind::Variable,
        origin: Origin::Variable("TEST".into()),
    });
    let mut tree = empty();
    replace(&mut tree, path, leaf);
    let mut reader = Reader {
        tree,
        leaves,
        files: &[],
        schema: &schema,
        report: Report::default(),
        hint: &|_| String::new(),
    };
    reader.read(&[])
}

/// A new section whose `Debug` shows a password fails here.
#[test]
fn no_section_prints_a_secret() {
    let mut all = Vec::new();
    settings(&[], &mut all);
    assert!(all.len() > 20, "{all:?}");
    for path in all {
        let key = path.join(".");
        for text in ["hunter2", "postgres://u:hunter2@h/d", "http://u:hunter2@h"] {
            let name = path.last().map(String::as_str).unwrap_or_default();
            let is_address = ["url", "urls", "endpoint"].contains(&name) || name.ends_with("_url");
            if is_secret_key(name) || (is_address && text != "hunter2") {
                let config = config_with(&path, text);
                let printed = format!("{:?}", config.expect("a value for every other setting"));
                assert!(
                    !printed.contains("hunter2"),
                    "`{key}` is printed: {printed}"
                );
            }
        }
    }
}

#[test]
fn a_variable_reaches_every_setting() {
    let schema = Schema::new(dayzero_setting, Vec::new());
    let mut all = Vec::new();
    settings(&[], &mut all);
    for path in all {
        let variable = schema.variable("NOTES", &path);
        assert!(variable.is_some(), "no variable for {path:?}");
    }
}

/// The sections that hold others of their own kind under names, without any check of a name.
#[allow(dead_code, reason = "only its shape counts")]
#[derive(Deserialize)]
struct Unchecked {
    database: AnyName,
    storage: AnyName,
}

#[allow(dead_code, reason = "only its shape counts")]
#[derive(Deserialize)]
struct AnyName {
    provider: String,
    named: BTreeMap<String, AnyName>,
}

/// Somebody who could use another name in development would find out in production that its
/// password has no way in.
#[test]
fn a_named_section_can_have_exactly_the_names_that_variables_reach() {
    let mut names = vec![String::new()];
    let mut last = names.clone();
    for _ in 0..4 {
        let longer =
            |name: &String| ["a", "_", "7", "_named_", "-", "B"].map(|end| format!("{name}{end}"));
        last = last.iter().flat_map(longer).collect();
        names.extend(last.clone());
    }
    let schema = Schema::new(dayzero_setting, Vec::new());
    let unchecked = Schema::new(probe::<Unchecked>, Vec::new());
    for section in ["database", "storage"] {
        let mut allowed = 0;
        for name in &names {
            let path = [section, "named", name].map(str::to_owned);
            let is_allowed = schema.accepts(&path);
            let reached = unchecked.variable("NOTES", &child(&path, "provider"));
            assert_eq!(is_allowed, reached.is_some(), "{path:?}, {reached:?}");
            if !is_allowed {
                continue;
            }
            allowed += 1;
            let mut below = Vec::new();
            settings(&path, &mut below);
            for setting in below {
                let variable = schema.variable("NOTES", &setting);
                assert!(variable.is_some(), "no variable for {setting:?}");
            }
        }
        assert!(allowed > 100, "only {allowed} names are allowed");
    }
}

/// A new map has to say in `merge` whether its keys have several forms. Without that, a variable
/// or the file of an environment would not change the entry of `base.yaml`, but add a second one.
#[test]
fn every_map_is_known_with_the_forms_of_its_keys() {
    fn maps(path: &[String], found: &mut Vec<(String, bool)>) {
        let schema = Schema::new(dayzero_setting, Vec::new());
        match schema.at(path) {
            Node::Struct(keys) => keys.iter().for_each(|key| maps(&child(path, key), found)),
            Node::Map => {
                let [one, other] = ["a_b", "A_B"].map(|key| schema.form(path, key));
                found.push((path.join("."), one == other));
            }
            _ => {}
        }
    }
    let mut found = Vec::new();
    maps(&[], &mut found);
    found.sort();
    let expected = [
        ("clickhouse.settings", false),
        // These have exactly the names that variables can spell.
        ("database.named", false),
        ("kafka.options", true),
        ("server.headers", true),
        ("storage.named", false),
    ];
    assert_eq!(found, expected.map(|(map, forms)| (map.to_owned(), forms)));
}

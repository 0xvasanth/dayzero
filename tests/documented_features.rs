//! What the README and the docs say about the project itself: every feature, every command of CI,
//! where dayzero comes from, and links to files that are there.

use std::collections::BTreeSet;
use std::fs::read_to_string;
use std::path::Path;

use toml::Table;

const README: &str = include_str!("../README.md");
const DOCS: &str = include_str!("../src/lib.rs");
const CI: &str = include_str!("../.github/workflows/ci.yml");
const STARTER: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/starter");
const STARTER_GUIDE: &str = include_str!("../examples/starter/README.md");

/// `kafka-tls` needs OpenSSL on the build machine, and `arch` is for the tests of an app.
const NOT_IN_FULL: [&str; 2] = ["arch", "kafka-tls"];

fn features() -> Table {
    let manifest: Table = include_str!("../Cargo.toml").parse().unwrap();
    manifest["features"].as_table().unwrap().clone()
}

fn names() -> BTreeSet<String> {
    features().keys().cloned().collect()
}

/// The features in the first column of the tables below the heading `# Features`.
fn listed(text: &str) -> BTreeSet<String> {
    let section = text.split("# Features\n").nth(1).unwrap();
    let section = section.split("\n## ").next().unwrap();
    let rows = section.lines().map(|line| line.trim_start_matches("//! "));
    let first = rows.filter_map(|row| row.strip_prefix("| ")?.split(" | ").next());
    let names = first.flat_map(|cell| cell.split('`').skip(1).step_by(2));
    names.map(str::to_owned).collect()
}

/// Everything that `name` turns on, itself included.
fn turned_on(name: &str, features: &Table, found: &mut BTreeSet<String>) {
    let Some(parts) = features.get(name).and_then(|parts| parts.as_array()) else {
        return;
    };
    if found.insert(name.to_owned()) {
        for part in parts {
            turned_on(part.as_str().unwrap(), features, found);
        }
    }
}

#[test]
fn full_turns_on_every_feature_except_two() {
    let mut on = BTreeSet::from(NOT_IN_FULL.map(str::to_owned));
    turned_on("full", &features(), &mut on);
    assert_eq!(on, names());
}

#[test]
fn nothing_is_on_by_default() {
    assert!(!features().contains_key("default"));
}

#[test]
fn the_readme_and_the_docs_list_every_feature() {
    assert_eq!(listed(README), names());
    assert_eq!(listed(DOCS), names());
}

/// Whoever runs what the README lists has run what CI runs. Only the oldest Rust and the build time
/// are left to CI.
#[test]
fn the_readme_has_every_command_of_ci() {
    let section = README.split("\n## Working on dayzero\n").nth(1).unwrap();
    let section = section.split("\n## ").next().unwrap();
    let steps = CI.lines().filter_map(|line| line.split_once("run: "));
    let commands: Vec<_> = steps
        .map(|(_, command)| command.replace(" --locked", ""))
        .filter(|command| command.starts_with("cargo ") || command.starts_with("scripts/"))
        .filter(|command| !command.starts_with("cargo +"))
        .collect();
    assert!(commands.len() > 4, "{commands:?}");
    for command in commands {
        // The end counts too: `-- -D warnings` is what turns a warning into a failure.
        let is_whole = |rest: &str| rest.trim_start().is_empty() || rest.starts_with("  ");
        let shown = section.lines().any(|line| {
            let rest = line.split_once(&command).map(|(_, rest)| rest);
            rest.is_some_and(is_whole)
        });
        assert!(shown, "CI runs `{command}`, and the README does not say so");
    }
}

/// The time counts for the app that the README shows, and with a cache it says nothing.
#[test]
fn ci_shows_how_long_the_app_of_the_readme_builds() {
    let job = CI.split("\n  build-time:\n").nth(1).unwrap();
    let job = job.split("\n\n").next().unwrap();
    let app = README.split("dayzero = {").nth(1).unwrap();
    let features = app.split(['[', ']']).nth(1).unwrap();
    let features = features.replace(['"', ' '], "");
    let build = format!("cargo build --locked --features {features}\n");
    assert!(job.contains(&build), "no `{}`", build.trim());
    assert!(job.contains(">> \"$GITHUB_STEP_SUMMARY\""), "{job}");
    assert!(!job.contains("cache"), "{job}");
}

/// dayzero and its macros are written for each other, so an app must not get two that do not fit.
#[test]
fn the_macros_have_the_version_of_dayzero() {
    let manifest: Table = include_str!("../Cargo.toml").parse().unwrap();
    let macros: Table = include_str!("../macros/Cargo.toml").parse().unwrap();
    let version = manifest["package"]["version"].as_str().unwrap();
    assert_eq!(macros["package"]["version"].as_str(), Some(version));
    let asked = &manifest["dependencies"]["dayzero-macros"]["version"];
    assert_eq!(asked.as_str(), Some(format!("={version}").as_str()));
}

/// A copy of the starter has no `../..`. Whoever copies a line gets the version it was written for.
#[test]
fn the_readme_and_the_guide_of_the_starter_ask_for_this_version() {
    let manifest: Table = include_str!("../Cargo.toml").parse().unwrap();
    let version = manifest["package"]["version"].as_str().unwrap();
    let source = format!("version = \"{version}\"");
    let line = format!("dayzero = {{ {source}, ");
    assert!(README.contains(&line), "the README has no `{line}`");

    let starter = include_str!("../examples/starter/Cargo.toml");
    assert!(starter.contains(&format!("`{source}`")), "{starter}");
    let line = starter.lines().find(|line| line.starts_with("dayzero = "));
    let line = line.unwrap().replace("path = \"../..\"", &source);
    assert!(STARTER_GUIDE.contains(&line), "its guide has no `{line}`");
}

/// Whoever gives a copy of the starter another name finds every place in its guide.
#[test]
fn the_guide_of_the_starter_names_every_file_with_the_name_of_the_app() {
    const NAME: [&str; 6] = [
        "name = \"notes\"",
        "App::new(\"notes\")",
        "notes::app()",
        "NOTES_ENV",
        "notes@",
        "USER: notes",
    ];
    let step = STARTER_GUIDE.split("\n1. ").nth(1).unwrap();
    let step = step.split("\n2. ").next().unwrap();
    let mut found = 0;
    for folder in ["", "config/", "src/", "tests/"] {
        for file in Path::new(STARTER).join(folder).read_dir().unwrap() {
            let file = file.unwrap();
            let name = file.file_name().into_string().unwrap();
            // The guide itself, and what belongs to whoever runs the app here.
            if ["README.md", ".env"].contains(&name.as_str()) {
                continue;
            }
            // A folder in it has no text.
            let text = read_to_string(file.path()).unwrap_or_default();
            if NAME.iter().any(|place| text.contains(place)) {
                let shown = [format!("`{folder}{name}`"), format!("`{folder}`")];
                let is_shown = shown.iter().any(|path| step.contains(path));
                assert!(is_shown, "no {} in: {step}", shown[0]);
                found += 1;
            }
        }
    }
    assert!(found > 7, "{found}");
}

#[test]
fn a_link_to_a_file_leads_somewhere() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR"));
    for page in [README, include_str!("../CONTRIBUTING.md")] {
        let links = page.split("](").skip(1);
        let links = links.filter_map(|rest| rest.split([')', '#']).next());
        let files: Vec<_> = links.filter(|link| !link.contains("://")).collect();
        assert!(files.len() > 2, "{files:?}");
        for file in files {
            assert!(folder.join(file).exists(), "there is no `{file}`");
        }
    }
}

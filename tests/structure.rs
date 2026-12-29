//! Keeps dayzero's own source to the rules in `CONTRIBUTING.md`.
//!
//! Each finding names the rule, the file and the line. The rules read what the compiler
//! compiles, apart from `mod tests`.
#![cfg(feature = "arch")]

#[path = "support/arch/mod.rs"]
#[allow(dead_code)] // The other tests of these checks use the rest.
mod support;

use std::collections::BTreeSet;
use std::fs;

use dayzero::testing::structure::{Module, Workspace};
use support::Fixture;
use toml::{Table, Value};

const MAX_LINES: usize = 250;

/// The library of each provider, ORM and web framework, and the files or folders that may use
/// it, by name. A folder's name holds for everything in it.
const LIBRARIES: &[(&str, &[&str])] = &[
    ("aws_config", AWS),
    ("aws_credential_types", AWS),
    ("aws_sdk_cloudfront", &["cloudfront"]),
    ("aws_sdk_kms", &["aws_kms"]),
    ("aws_sdk_s3", &["s3"]),
    ("aws_sdk_sesv2", &["ses"]),
    ("aws_sdk_sqs", &["sqs"]),
    ("aws_smithy_runtime_api", AWS),
    ("aws_smithy_types", AWS),
    ("axum", &["/server/adapters/axum"]),
    ("clickhouse", &["clickhouse"]),
    ("rdkafka", &["kafka"]),
    ("redis", &["redis"]),
    (
        "sea_orm",
        &["clients/database", "seaorm", FOR_APPS, ARGUMENTS],
    ),
    (
        "sea_orm_migration",
        &["clients/database", "seaorm", FOR_APPS],
    ),
    (
        "sea_query",
        &["clients/database", "seaorm", "toasty", FOR_APPS],
    ),
    (
        "toasty",
        &["clients/database", "toasty", FOR_APPS, ARGUMENTS],
    ),
    ("toasty_core", &["clients/database", "toasty"]),
    (TOASTY_FOR_APPS, &["clients/database", FOR_APPS]),
    ("tokio_postgres", &["clients/database", "postgres"]),
];
/// Passes the ORMs on to the app, which writes its models with them.
const FOR_APPS: &str = "/lib";
/// `dayzero::toasty`, which is a module of this crate and not the library itself.
const TOASTY_FOR_APPS: &str = "crate::clients::database::toasty::reexport";
/// The list of what a handler can ask for, and the connection of an ORM is in it.
const ARGUMENTS: &str = "/server/routes/arguments/clients";
const AWS: &[&str] = &["aws", "aws_kms", "cloudfront", "s3", "ses", "sqs"];

/// Optional libraries that belong to no provider, ORM or web framework. Rule 3 does not cover them.
const WITHOUT_PROVIDER: &[&str] = &[
    // Signatures, passwords, keys and checksums.
    "aes_gcm",
    "argon2",
    "aws_lc_rs",
    "base16ct",
    "crc32c",
    "getrandom",
    "hmac",
    "jsonwebtoken",
    "subtle",
    // Calls over HTTP.
    "hyper_rustls",
    "reqwest",
    "rustls",
    "url",
    // Files and requests.
    "csv_async",
    "dayzero_macros",
    "schemars",
    "tokio_util",
    "validator",
    // Metrics and traces, in the formats that every tool reads.
    "metrics",
    "metrics_exporter_prometheus",
    "opentelemetry",
    "opentelemetry_otlp",
    "opentelemetry_sdk",
    "tracing_opentelemetry",
    // The checks of the feature `arch`.
    "proc_macro2",
    "syn",
    "toml",
];

/// What opens a connection without a provider's library.
const CONNECTIONS: &[&str] = &[
    "hyper",
    "hyper_util",
    "reqwest",
    "std::net::TcpListener",
    "std::net::TcpStream",
    "std::net::UdpSocket",
    "std::os::unix::net",
    "tokio::net",
    "tokio_tungstenite",
];

#[test]
fn rule_1_config_opens_no_connection() {
    assert_none(config_connects(&dayzero()));
}

#[test]
fn rule_3_a_library_is_used_only_where_its_name_is() {
    assert_none(library_out_of_place(&dayzero()));
}

/// A library that nobody put into a list could be used anywhere, and rule 3 would say nothing.
#[test]
fn rule_3_covers_every_library_that_a_feature_brings() {
    let manifest: Table = include_str!("../Cargo.toml").parse().unwrap();
    let with_place = LIBRARIES.iter().map(|(library, _)| library);
    let known: BTreeSet<_> = with_place.chain(WITHOUT_PROVIDER).copied().collect();
    let mut unknown = optional_libraries(&manifest);
    unknown.retain(|library| !known.contains(library.as_str()));
    assert!(
        unknown.is_empty(),
        "{unknown:?} belongs in `LIBRARIES`, or in `WITHOUT_PROVIDER` if no provider is behind it"
    );
}

#[test]
fn rule_5_files_are_short() {
    assert_none(too_long(&dayzero()));
}

#[test]
fn rule_6_config_and_clients_do_not_know_the_server_or_the_app() {
    assert_none(points_the_wrong_way(&dayzero()));
}

#[test]
fn every_module_says_what_it_is() {
    assert_none(without_a_first_line(&dayzero()));
}

fn dayzero() -> Workspace {
    Workspace::load(env!("CARGO_MANIFEST_DIR"), &[]).unwrap()
}

#[track_caller]
fn assert_none(found: Vec<String>) {
    let (count, list) = (found.len(), found.join("\n"));
    assert!(count == 0, "{count} found, see CONTRIBUTING.md:\n{list}\n");
}

/// The names of the optional dependencies, as code writes them.
fn optional_libraries(manifest: &Table) -> BTreeSet<String> {
    let dependencies = manifest["dependencies"].as_table().unwrap().iter();
    let is_optional = |settings: &Value| settings.get("optional").and_then(Value::as_bool);
    let optional = dependencies.filter(|(_, settings)| is_optional(settings) == Some(true));
    optional.map(|(name, _)| name.replace('-', "_")).collect()
}

fn config_connects(ws: &Workspace) -> Vec<String> {
    let libraries = LIBRARIES.iter().map(|(library, _)| *library);
    let forbidden: Vec<&str> = libraries
        .chain(CONNECTIONS.iter().copied())
        .chain(["crate::clients"])
        .collect();
    uses(ws, "rule 1", |file, path| {
        file.starts_with("config/") && forbidden.iter().any(|from| is_in(path, from))
    })
}

fn library_out_of_place(ws: &Workspace) -> Vec<String> {
    uses(ws, "rule 3", |file, path| {
        let known = LIBRARIES.iter().find(|(library, _)| is_in(path, library));
        known.is_some_and(|(_, allowed)| !allowed.iter().any(|name| is_named(file, name)))
    })
}

fn points_the_wrong_way(ws: &Workspace) -> Vec<String> {
    uses(ws, "rule 6", |file, path| {
        let into = |folders: &[&str]| folders.iter().any(|folder| is_in(path, folder));
        let is_client = file.starts_with("clients/");
        let is_shared = file.starts_with("clients/providers/");
        (file.starts_with("config/") || is_client)
            && into(&["crate::server", "crate::app", "crate::jobs"])
            || is_shared
                && into(&["crate::clients"])
                && !into(&["crate::clients::providers", "crate::clients::http"])
    })
}

fn too_long(ws: &Workspace) -> Vec<String> {
    let files = files(ws).into_iter().filter_map(|(file, source)| {
        // The line where the limit is crossed.
        let lines = (1..).zip(source.lines());
        let mut counted = lines.filter(|(line, _)| !test_lines(&source).contains(line));
        let (line, _) = counted.nth(MAX_LINES)?;
        let total = MAX_LINES + 1 + counted.count();
        Some(format!(
            "rule 5: {file}:{line} has {total} lines, and {MAX_LINES} are allowed"
        ))
    });
    files.collect()
}

fn without_a_first_line(ws: &Workspace) -> Vec<String> {
    files(ws)
        .into_iter()
        .filter(|(_, source)| !source.starts_with("//!"))
        .map(|(file, _)| format!("module docs: {file}:1 does not start with `//!`"))
        .collect()
}

/// Every use of a path that `is_wrong` says does not belong in the file. The file is given
/// from `src/`, and only the first use of each library or folder in it is reported.
fn uses(ws: &Workspace, rule: &str, is_wrong: impl Fn(&str, &str) -> bool) -> Vec<String> {
    let mut found = Vec::new();
    let mut seen = BTreeSet::new();
    for module in modules(ws) {
        let file = module.file();
        for path in module.references() {
            if is_wrong(below_src(file), path)
                && !is_own(module, path)
                && seen.insert((file, root_of(path)))
            {
                let source = fs::read_to_string(ws.root().join(file)).unwrap();
                let line = line_of(&source, path);
                found.push(format!("{rule}: {file}:{line} uses `{path}`"));
            }
        }
    }
    found
}

/// Whether `redis::Queue` may be a module `redis` of the crate instead of the library. The check
/// cannot tell when that module belongs to a feature, and then lists both.
fn is_own(module: &Module, path: &str) -> bool {
    let below = format!("::{path}");
    let mut own = module.references().filter(|other| is_in(other, "crate"));
    own.any(|other| other.ends_with(&below))
}

/// Every module of the crates but the tests inside a file.
fn modules(ws: &Workspace) -> impl Iterator<Item = &Module> {
    let modules = ws
        .all()
        .iter()
        .flat_map(|krate| krate.modules())
        .collect::<Vec<_>>();
    let is_test = |module: &Module| module.path().split("::").any(|name| name == "tests");
    modules.into_iter().filter(move |module| !is_test(module))
}

/// Every file and its text, once.
fn files(ws: &Workspace) -> Vec<(String, String)> {
    let files: BTreeSet<&str> = modules(ws).map(Module::file).collect();
    let read = |file: &str| fs::read_to_string(ws.root().join(file)).unwrap();
    files
        .into_iter()
        .map(|file| (file.to_owned(), read(file)))
        .collect()
}

fn below_src(file: &str) -> &str {
    file.split_once("src/").map_or(file, |(_, rest)| rest)
}

/// `axum` for `axum::Router`, and `crate::server` for `crate::server::routes::Routes`.
fn root_of(path: &str) -> &str {
    let from = if path.starts_with("crate::") {
        "crate::".len()
    } else {
        0
    };
    path[from..]
        .find("::")
        .map_or(path, |at| &path[..from + at])
}

fn is_in(path: &str, parent: &str) -> bool {
    path.strip_prefix(parent)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
}

/// Whether the file, or a folder it is in, has this name. A name with a `/` is a folder from
/// `src/`, and one that starts with it is a file.
fn is_named(file: &str, name: &str) -> bool {
    let file = file.strip_suffix(".rs").unwrap_or(file);
    if let Some(name) = name.strip_prefix('/') {
        return file == name;
    }
    if name.contains('/') {
        return file
            .strip_prefix(name)
            .is_some_and(|rest| rest.starts_with('/'));
    }
    file.split('/').any(|part| part == name)
}

/// The best guess at the line that uses `path`, which has its imports already followed: one with
/// both ends of the path, else one with either. The first line if there is none.
fn line_of(source: &str, path: &str) -> usize {
    // `lib.rs` passes this module on as `toasty`, and that is what the other files call it.
    let path = path.replace(TOASTY_FOR_APPS, "toasty");
    let names = path
        .trim_start_matches("crate::")
        .trim_end_matches("::<glob>");
    let first = names.split("::").next().unwrap_or(names);
    let last = names.rsplit("::").next().unwrap_or(names);
    let has = |line: &str, name: &str| {
        line.split(|c: char| !c.is_alphanumeric() && c != '_')
            .any(|word| word == name)
    };
    let find = |wanted: &dyn Fn(&str) -> bool| {
        let is_code = |line: &str| !line.trim_start().starts_with("//");
        source
            .lines()
            .position(|line| is_code(line) && wanted(line))
    };
    find(&|line| has(line, first) && has(line, last))
        .or_else(|| find(&|line| line.contains(&format!("{first}::"))))
        .or_else(|| find(&|line| line.contains("use ") && has(line, first)))
        .or_else(|| find(&|line| has(line, last)))
        .map_or(1, |at| at + 1)
}

/// The lines of `#[cfg(test)] mod tests { ... }`, from 1.
fn test_lines(source: &str) -> std::ops::RangeInclusive<usize> {
    let lines: Vec<&str> = source.lines().collect();
    let is_start = |pair: &[&str]| pair[0] == "#[cfg(test)]" && pair[1] == "mod tests {";
    let Some(start) = lines.windows(2).position(is_start) else {
        return 0..=0;
    };
    let length = lines[start..].iter().position(|line| *line == "}");
    start + 1..=length.map_or(lines.len(), |length| start + 1 + length)
}

/// A crate with this file at `src/<path>`, and every folder above it as a module.
fn sample(path: &str, text: &str) -> Fixture {
    let names: Vec<&str> = path.trim_end_matches(".rs").split('/').collect();
    let mut files = vec![(format!("src/{path}"), text.to_owned())];
    for depth in 0..names.len() {
        let file = match depth {
            0 => "src/lib.rs".to_owned(),
            _ => format!("src/{}/mod.rs", names[..depth].join("/")),
        };
        let mut text = format!("//! Sample.\nmod {};\n", names[depth]);
        if depth == 0 {
            text.push_str("mod inner { pub mod server { pub struct Hidden; } }\n");
        }
        files.push((file, text));
    }
    let files: Vec<_> = files
        .iter()
        .map(|(path, text)| (&**path, &**text))
        .collect();
    Fixture::new(&[]).krate("sample", "core", "", &files)
}

/// Check that a rule finds exactly the lines given, in a file with this text.
#[track_caller]
fn check(rule: fn(&Workspace) -> Vec<String>, path: &str, text: &str, lines: &[usize]) {
    // The rules read the files again, so the folder has to stay.
    let fixture = sample(path, text);
    let found = rule(&fixture.load().unwrap());
    let place = |line: &usize| format!(" crates/sample/src/{path}:{line} ");
    let expected: Vec<_> = lines.iter().map(place).collect();
    assert_eq!(found.len(), expected.len(), "{path}: {text}\n{found:?}");
    for (found, expected) in found.iter().zip(&expected) {
        assert!(found.contains(expected), "{found} is not at{expected}");
    }
}

#[test]
fn a_connection_in_config_is_found() {
    let rule = config_connects;
    let file = "config/cache.rs";
    check(rule, file, "//! C.\nuse redis::Client;", &[2]);
    check(
        rule,
        file,
        "//! C.\n\nfn f() {\n    tokio::net::TcpStream::connect(\"\");\n}",
        &[4],
    );
    check(rule, file, "//! C.\nuse std::net::TcpStream as S;", &[2]);
    check(rule, file, "//! C.\nuse crate::clients::Redis;", &[2]);
    // An address is only a value.
    check(rule, file, "//! C.\nuse std::net::IpAddr;", &[]);
    check(
        rule,
        "clients/cache/redis.rs",
        "//! C.\nuse redis::Client;",
        &[],
    );
}

#[test]
fn a_library_out_of_place_is_found() {
    let rule = library_out_of_place;
    let axum = "//! A.\n// axum::Router\nfn f() -> axum::Router { axum::Router::new() }";
    check(rule, "server/routes/table.rs", axum, &[3]);
    check(rule, "server/adapters/axum.rs", axum, &[]);
    check(rule, "server/adapters/connections.rs", axum, &[3]);
    check(rule, "axum.rs", axum, &[3]);

    let redis = "//! R.\nuse redis as r;\nfn f(_: r::Client) {}";
    check(rule, "clients/cache/client.rs", redis, &[2]);
    check(rule, "clients/cache/redis.rs", redis, &[]);
    check(rule, "clients/providers/redis/client.rs", redis, &[]);

    let orm = "//! O.\nuse sea_orm::{\n    entity::prelude::*,\n};";
    check(rule, "jobs/outbox.rs", orm, &[2]);
    check(rule, "jobs/seaorm.rs", orm, &[]);
    check(rule, "clients/database/health.rs", orm, &[]);
    // What an ORM stands on is a way to its database too, and so is what `lib.rs` passes on.
    for library in ["toasty_core", "tokio_postgres", TOASTY_FOR_APPS] {
        let below = format!("//! O.\nuse {library}::Client;");
        check(rule, "jobs/outbox.rs", &below, &[2]);
        check(rule, "clients/database/toasty/driver.rs", &below, &[]);
    }
    // A child of the module that has the library's name, and is there in some builds only.
    let own = "//! Q.\n#[cfg(any())]\nmod redis { pub struct Queue; }\npub use redis::Queue;";
    check(rule, "clients/queue.rs", own, &[]);
    // Tests may use what they like, and a macro is no hiding place.
    check(
        rule,
        "a.rs",
        "//! A.\n#[cfg(test)]\nmod tests {\n    use axum::Router;\n}",
        &[],
    );
    check(
        rule,
        "a.rs",
        "//! A.\nfn f() {\n    assert!(axum::ok());\n}",
        &[3],
    );
}

/// It is not written with its whole path, and the start of that would lead to another line.
#[test]
fn the_line_that_names_the_toasty_of_dayzero_is_found() {
    let text = "//! O.\nuse crate::clients::Clients;\nuse crate::toasty::Db;";
    let db = format!("{TOASTY_FOR_APPS}::Db");
    assert_eq!(line_of(text, &db), 3);
    let everything = format!("{TOASTY_FOR_APPS}::<glob>");
    assert_eq!(line_of(&text.replace("Db", "*"), &everything), 3);
}

#[test]
fn a_file_that_is_too_long_is_found() {
    let code = |lines: usize| format!("//! L.\n{}", "\n".repeat(lines - 1));
    let tests = "#[cfg(test)]\nmod tests {\n    fn a() {}\n}\n";
    check(too_long, "a.rs", &code(250), &[]);
    check(too_long, "a.rs", &code(251), &[251]);
    check(too_long, "a.rs", &(code(250) + tests), &[]);
    // Code after the tests counts too.
    check(
        too_long,
        "a.rs",
        &(code(250) + tests + "fn b() {}\n"),
        &[255],
    );
}

#[test]
fn an_import_that_points_the_wrong_way_is_found() {
    let rule = points_the_wrong_way;
    let server = "//! S.\nuse crate::server::Routes;";
    check(rule, "clients/cache/redis.rs", server, &[2]);
    check(rule, "config/cache.rs", server, &[2]);
    check(
        rule,
        "config/cache.rs",
        "//! S.\nuse crate::app::App;",
        &[2],
    );
    let jobs = "//! S.\nuse crate::jobs::Worker;";
    check(rule, "clients/events/kafka.rs", jobs, &[2]);
    check(rule, "config/jobs.rs", jobs, &[2]);
    check(rule, "app/start.rs", jobs, &[]);
    check(rule, "jobs/worker.rs", server, &[]);
    let storage = "//! S.\nuse crate::clients::http::Http;\nuse crate::clients::storage::gcs::Gcs;";
    check(rule, "clients/providers/gcp.rs", storage, &[3]);
    check(rule, "clients/cdn/gcp.rs", storage, &[]);
    // Another module with that name is something else.
    check(
        rule,
        "config/cache.rs",
        "//! S.\nuse crate::inner::server::Hidden;",
        &[],
    );
}

#[test]
fn a_module_without_its_first_line_is_found() {
    check(
        without_a_first_line,
        "a.rs",
        "//! What it is.\nfn f() {}",
        &[],
    );
    check(
        without_a_first_line,
        "a.rs",
        "/// A function.\nfn f() {}",
        &[1],
    );
}

//! `init` changes the whole process and reads `RUST_LOG`, so each case runs in a
//! child process: this test binary again, limited to the `child` test.

use std::ffi::OsStr;
use std::process::Command;

use dayzero::config::{LogConfig, LogFormat};
use dayzero::log::{InitError, init};

const BEGIN: &str = "--begin--";
const LEVEL: &str = "CHILD_LEVEL";
const FORMAT: &str = "CHILD_FORMAT";

/// Runs `init` with `level`, logs one line per level, and prints the result. Another text than
/// `json` or `pretty` leaves the format empty.
#[test]
#[ignore = "the other tests run this in a child process"]
fn child() {
    let Ok(level) = std::env::var(LEVEL) else {
        return;
    };
    let format = std::env::var(FORMAT).unwrap_or_default();
    let config = LogConfig {
        level,
        format: match format.as_str() {
            "json" => Some(LogFormat::Json),
            "pretty" => Some(LogFormat::Pretty),
            _ => None,
        },
        gcp_project: Some("demo-project".into()),
    };

    println!("\n{BEGIN}");
    if let Err(error) = init(&config) {
        println!("first init: {error}");
        if std::env::var_os("RUST_LOG").is_some() {
            return;
        }
        // A rejected setting must leave the process free to try again.
        init(&LogConfig {
            level: "info".into(),
            ..config.clone()
        })
        .unwrap();
    }
    log_everything();

    match init(&LogConfig {
        level: "trace".into(),
        ..config
    }) {
        Err(error @ InitError::AlreadyInitialized(_)) => println!("second init: {error}"),
        other => panic!("second init returned {other:?}"),
    }
    tracing::error!("after second init");
    tracing::trace!("trace after second init");
}

fn log_everything() {
    tracing::error!("at error");
    tracing::warn!("at warn");
    tracing::info!("at info");
    tracing::debug!("at debug");
    tracing::trace!("at trace");
    tracing::debug!(target: "noisy", "noisy debug");
    log::warn!(target: "legacy", "from the log crate");
}

/// What the child printed after `BEGIN`. That goes into a pipe, like the log of a service.
fn run(level: &str, format: &str, rust_log: Option<&OsStr>) -> String {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["child", "--exact", "--ignored", "--nocapture"])
        .env(LEVEL, level)
        .env(FORMAT, format)
        .env_remove("NO_COLOR")
        .env_remove("RUST_LOG");
    if let Some(value) = rust_log {
        command.env("RUST_LOG", value);
    }
    let output = command.output().unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success(),
        "{text}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    text.split_once(BEGIN).expect("the child ran").1.to_owned()
}

fn pretty(level: &str, rust_log: Option<&str>) -> String {
    run(level, "pretty", rust_log.map(OsStr::new))
}

/// Colour codes would stand in the file or the log collector as they are. Without a format it is the
/// same, because `init` does not know the environment.
#[test]
fn only_a_terminal_gets_colours() {
    for format in ["pretty", ""] {
        let output = run("info", format, None);
        assert!(output.contains(" INFO log_init: at info"), "{output}");
        assert!(!output.contains('\x1b'), "{output:?}");
    }
}

/// Checks which of the five levels were logged: the first `count`, loudest first.
#[track_caller]
fn assert_levels(output: &str, count: usize) {
    for (index, level) in ["error", "warn", "info", "debug", "trace"]
        .iter()
        .enumerate()
    {
        let logged = output.contains(&format!("at {level}"));
        assert_eq!(logged, index < count, "{level}:\n{output}");
    }
}

#[test]
fn configured_level_is_applied() {
    for (level, count) in [
        ("error", 1),
        ("warn", 2),
        ("info", 3),
        ("DEBUG", 4),
        ("trace", 5),
    ] {
        assert_levels(&pretty(level, None), count);
    }
    assert_levels(&pretty("off", None), 0);
}

#[test]
fn configured_filter_can_name_targets() {
    // The space after the comma must not become part of the target.
    let output = pretty("warn, noisy=debug", None);
    assert_levels(&output, 2);
    assert!(output.contains("noisy debug"), "{output}");
}

#[test]
fn rust_log_wins_in_both_directions() {
    assert_levels(&pretty("warn", Some("debug")), 4);
    assert_levels(&pretty("debug", Some("error")), 1);
    // The setting it replaces is not even checked.
    let output = pretty("nonsense", Some("warn"));
    assert_levels(&output, 2);
    assert!(!output.contains("first init"), "{output}");
}

#[test]
fn blank_rust_log_counts_as_unset() {
    assert_levels(&pretty("debug", Some("")), 4);
    assert_levels(&pretty("debug", Some("  ")), 4);
}

#[test]
fn invalid_setting_is_an_error_naming_it() {
    for level in ["inof", "info,my_app=loud", "", "warn,verbose"] {
        let output = pretty(level, None);
        let expected = format!("first init: invalid log filter `{level}` in log.level: ");
        assert!(output.contains(&expected), "{level}:\n{output}");
    }
}

#[test]
fn invalid_rust_log_is_an_error_naming_it() {
    let output = pretty("info", Some("my_app=loud"));
    assert!(
        output.contains("first init: invalid log filter `my_app=loud` in RUST_LOG: "),
        "{output}"
    );
}

#[cfg(unix)]
#[test]
fn rust_log_that_is_not_text_is_an_error() {
    use std::os::unix::ffi::OsStrExt;
    let output = run("info", "pretty", Some(OsStr::from_bytes(b"info\xff")));
    assert!(
        output.contains("in RUST_LOG: it is not valid UTF-8"),
        "{output}"
    );
}

#[test]
fn second_init_is_an_error_and_changes_nothing() {
    let output = pretty("info", None);
    assert!(
        output.contains("second init: logging is already set up in this process"),
        "{output}"
    );
    assert!(output.contains(" after second init"), "{output}");
    assert!(!output.contains("trace after second init"), "{output}");
}

#[test]
fn json_format_writes_json_lines_at_the_configured_level() {
    let output = run("warn", "json", None);
    let lines: Vec<serde_json::Value> = output
        .lines()
        .filter(|line| line.starts_with('{'))
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();

    let messages: Vec<_> = lines
        .iter()
        .map(|line| line["message"].as_str().unwrap())
        .collect();
    assert_eq!(
        messages,
        [
            "at error",
            "at warn",
            "from the log crate",
            "after second init"
        ]
    );

    let legacy = &lines[2];
    assert_eq!(legacy["target"], "legacy");
    assert_eq!(legacy["severity"], "WARNING");
    assert!(legacy.get("log.target").is_none() && legacy.get("log.line").is_none());
}

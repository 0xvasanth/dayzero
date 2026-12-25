//! `AwsConfig` through the settings loader.

use dayzero::config::{AwsConfig, Loader};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
struct App {
    #[serde(default)]
    aws: AwsConfig,
}

fn load(vars: &[(&str, &str)]) -> Result<App, dayzero::config::Error> {
    Loader::new("MYAPP").vars(vars.iter().copied()).load()
}

#[test]
fn settings_come_from_variables_and_default_to_the_real_service() {
    assert_eq!(load(&[]).unwrap().aws, AwsConfig::default());
    let app = load(&[
        ("MYAPP_AWS_REGION", "eu-west-1"),
        ("MYAPP_AWS_ENDPOINT", "http://localhost:5000"),
        // Digits only, which must stay text.
        ("MYAPP_AWS_ACCESS_KEY", "0123"),
        ("MYAPP_AWS_SECRET_KEY", "hunter2"),
    ])
    .unwrap();
    assert_eq!(app.aws.region, "eu-west-1");
    assert_eq!(app.aws.endpoint, "http://localhost:5000");
    assert_eq!(app.aws.access_key, "0123");
    let shown = format!("{app:?}");
    assert!(shown.contains("eu-west-1"), "{shown}");
    assert!(
        !shown.contains("0123") && !shown.contains("hunter2"),
        "{shown}"
    );
}

/// Behind `flatten` the loader cannot see the app's own fields.
#[test]
fn the_section_is_known_behind_a_flattened_struct() {
    #[derive(Deserialize)]
    struct Outer {
        #[serde(flatten)]
        app: App,
    }
    let vars = [
        ("MYAPP_AWS_SECRET_KEY", "0123"),
        ("MYAPP_AWS_ACCESS_KEY", "k"),
    ];
    let outer: Outer = Loader::new("MYAPP").vars(vars).load().unwrap();
    assert_eq!(outer.app.aws.secret_key, "0123");
}

#[test]
fn an_endpoint_without_a_scheme_is_refused_without_repeating_it() {
    let error = load(&[("MYAPP_AWS_ENDPOINT", "user:hunter2@localhost")]).unwrap_err();
    let text = format!("{error} {error:?}");
    assert!(text.to_lowercase().contains("endpoint"), "{text}");
    assert!(!text.contains("hunter2"), "{text}");
}

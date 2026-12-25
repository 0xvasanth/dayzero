//! Settings that are empty and mean the name of the app.

use crate::config::Config;

impl Config {
    /// Fill in the app's name where the settings leave the choice to it: in front of keys and
    /// queues, so that apps can share one Redis or one AWS account, and in the traces.
    pub(crate) fn fill_in_name(&mut self, app: &str) {
        let name = plain(app);
        let names = [
            Some(&mut self.server.key_prefix),
            self.queue.as_mut().map(|queue| &mut queue.key_prefix),
            self.cache.as_mut().map(|cache| &mut cache.key_prefix),
            Some(&mut self.otel.service_name),
        ];
        for empty in names.into_iter().flatten().filter(|name| name.is_empty()) {
            empty.clone_from(&name);
        }
    }
}

/// Only what every provider takes in a name.
fn plain(name: &str) -> String {
    let letter = |c: char| match c {
        'a'..='z' | 'A'..='Z' | '0'..='9' | '-' | '_' => c,
        _ => '-',
    };
    name.chars().map(letter).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{QueueConfig, QueueKind};

    #[test]
    fn only_empty_names_are_filled_in() {
        let mut config = Config {
            queue: Some(QueueConfig {
                key_prefix: "shared".into(),
                ..QueueConfig::new(QueueKind::Redis)
            }),
            ..Config::default()
        };
        config.fill_in_name("My notes");
        assert_eq!(config.server.key_prefix, "My-notes");
        assert_eq!(config.otel.service_name, "My-notes");
        assert_eq!(config.queue.unwrap().key_prefix, "shared");
        assert!(config.cache.is_none(), "no section appears by itself");
    }
}

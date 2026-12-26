//! Which settings are secret, and so may not stand in a settings file in production.
//!
//! The name decides, for dayzero's sections and for the app's own. So a new section needs
//! no list: a password, key or token whose setting is named like one is covered.

use crate::config::loader::env_form;
use crate::config::redact_url;

/// A setting is secret when its name ends in one of these words.
const SECRET_WORDS: [&str; 15] = [
    "AUTHORIZATION",
    "CREDENTIAL",
    "CREDENTIALS",
    "KEY",
    "KEYS",
    "PASS",
    "PASSPHRASE",
    "PASSWD",
    "PASSWORD",
    "PASSWORDS",
    "PWD",
    "SECRET",
    "SECRETS",
    "TOKEN",
    "TOKENS",
];

/// What may follow such a word without changing what the setting holds.
const FORMATS: [&str; 4] = ["BASE64", "HEX", "JSON", "PEM"];

/// First words of names that only sound secret, such as `max_tokens` and `public_key`.
const HARMLESS: [&str; 3] = ["MAX", "MIN", "PUBLIC"];

/// Whether a setting with this name holds a secret: `password`, `secret_key` and
/// `credentials_json` do; `key_id`, `key_file` and `token_ttl_secs` do not.
pub(crate) fn is_secret_key(name: &str) -> bool {
    let name = env_form(name);
    let mut words: Vec<&str> = name.split('_').filter(|word| !word.is_empty()).collect();
    if words.first().is_some_and(|word| HARMLESS.contains(word)) {
        return false;
    }
    if words.len() > 1 && words.last().is_some_and(|word| FORMATS.contains(word)) {
        words.pop();
    }
    words.last().is_some_and(|word| SECRET_WORDS.contains(word))
}

/// Whether a value with this name must not be printed. This hides more than [`is_secret_key`] finds,
/// since a value that is hidden for nothing does no harm.
pub(crate) fn is_secret_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    [
        "authorization",
        "pass",
        "pwd",
        "secret",
        "token",
        "key",
        "credential",
        "signature",
    ]
    .iter()
    .any(|word| name.contains(word))
}

/// Whether a value holds a secret whatever its setting is called: a URL with a password in
/// it, or a pair such as `password=…` in a connection string or a list of headers.
pub(crate) fn holds_secret(value: &str) -> bool {
    let pairs = value.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';'));
    pairs
        .filter_map(|pair| pair.split_once('='))
        .any(|(name, value)| {
            // `my_app::token=debug` is a filter for logs.
            !value.is_empty() && !name.contains("::") && is_secret_key(name)
        })
        || url_holds_secret(value.trim())
}

fn url_holds_secret(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once("://") else {
        return false;
    };
    // A user without a password is no secret, except on the web, where it is often a token.
    let is_name = |user: &str| {
        user.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '%'))
    };
    let url = match rest.split_once('@') {
        Some((user, host)) if !scheme.starts_with("http") && is_name(user) => {
            format!("{scheme}://{host}")
        }
        _ => url.to_string(),
    };
    redact_url(&url) != url
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What may not stand in a file must not be printed either.
    #[test]
    fn every_secret_word_is_hidden_as_well() {
        for word in SECRET_WORDS {
            for name in [word.to_string(), format!("proxy-{}", word.to_lowercase())] {
                assert!(is_secret_key(&name) && is_secret_name(&name), "{name}");
            }
        }
    }

    #[test]
    fn the_name_says_what_a_setting_holds() {
        for secret in [
            "password",
            "key",
            "previous_keys",
            "access_key",
            "secretKey",
            "api-token",
            "credentials_json",
            "ssl.key.password",
            "ssl.key.pem",
            "signing_key_base64",
        ] {
            assert!(is_secret_key(secret), "{secret}");
        }
        for plain in [
            "key_id",
            "key_file",
            "credentials_file",
            "token_ttl_secs",
            "max_tokens",
            "public_key",
            "monkey",
            "json",
            "compass",
            "",
        ] {
            assert!(!is_secret_key(plain), "{plain}");
        }
    }

    #[test]
    fn a_secret_inside_a_value_is_seen() {
        for secret in [
            "postgres://notes:hunter2@localhost/notes",
            "redis://:hunter2@localhost",
            "https://token@example.com/x",
            " https://token@example.com/x\n",
            "https://example.com/x?api_key=hunter2",
            "host=db user=notes password=hunter2",
            "x-team=core,x-api-key=hunter2",
            "authorization=Bearer hunter2",
        ] {
            assert!(holds_secret(secret), "{secret}");
        }
        for plain in [
            "postgres://localhost/notes",
            "postgres://notes@localhost/notes?sslmode=require",
            "redis://localhost:6379",
            "https://example.com/a?page=2",
            "http://localhost:3000, http://[::1]:5173",
            // A block in YAML ends with a new line.
            "postgres://notes@localhost/notes\n",
            "See https://example.com/help for more.\n",
            " https://example.com/help ",
            "https://a.example.com:8443 https://b.example.com\nhttps://c.example.com:8443",
            "https://a.example.com:8443|https://b.example.com",
            "info,my_app::token=debug",
            "ada@example.com",
            "password=",
            "",
        ] {
            assert!(!holds_secret(plain), "{plain}");
        }
    }
}

//! Removing passwords from URLs, and from texts that hold some, before they are printed.

use percent_encoding::percent_decode_str;

const HIDDEN: &str = "***";

/// What may follow an address in a sentence. A `]` may belong to the address itself.
const AFTER_ADDRESS: &str = r#""'`\()<>{},;.:"#;

/// A connection URL with its credentials removed, for logs and `Debug`.
///
/// `postgres://user:secret@host/db` becomes `postgres://user:***@host/db`.
/// Everything up to the last `@` counts as credentials, so an unescaped `@`, `:`
/// or `/` in a password does not expose part of it. When a URL is malformed this
/// hides too much rather than too little:
///
/// - credentials without a `:` are hidden entirely, since they may be a token;
/// - query values are hidden when the name looks secret, such as `password`, and with them what
///   follows an unescaped `&`;
/// - everything after the scheme is hidden when an `@` follows what looks like a query,
///   since it cannot be told which part is the host;
/// - text that is not a URL is hidden entirely if it holds an `@` or `=`.
pub fn redact_url(url: &str) -> String {
    let parts = url
        .split_once("://")
        .filter(|(scheme, _)| !scheme.is_empty() && scheme.chars().all(is_part_of_scheme));
    let Some((scheme, rest)) = parts else {
        let suspicious = url.contains(['@', '=']);
        return if suspicious {
            HIDDEN.into()
        } else {
            url.into()
        };
    };
    match rest.rsplit_once('@') {
        Some((before, _))
            if before
                .split_once('?')
                .is_some_and(|(_, query)| query.contains('=')) =>
        {
            format!("{scheme}://{HIDDEN}")
        }
        Some((credentials, host)) => {
            let user = match credentials.split_once(':') {
                Some((user, _)) => format!("{user}:"),
                None => String::new(),
            };
            format!("{scheme}://{user}{HIDDEN}@{}", redact_query(host))
        }
        None => format!("{scheme}://{}", redact_query(&redact_port(rest))),
    }
}

/// A text, such as the message of an error, with the secrets in its addresses hidden.
///
/// Every URL in it goes through [`redact_url`], and so does the other way to write an address:
/// `password=secret` becomes `password=***`, for every name that looks secret. In a list without
/// spaces, everything after the first secret name is hidden. All other words stay as they are.
pub(crate) fn redact_text(text: &str) -> String {
    let mut is_credential = false;
    text.split_inclusive(char::is_whitespace)
        .map(|word| {
            let bare = word.trim_end();
            if bare.is_empty() {
                return word.into();
            }
            let shown = match is_credential {
                true => format!("{HIDDEN}{}", &word[bare.len()..]),
                false => redact_word(word),
            };
            is_credential = names_a_scheme(bare);
            shown
        })
        .collect()
}

/// Whether a word ends like `authorization=Bearer`. It is the only secret with a space in it: the
/// next word is the one to hide.
fn names_a_scheme(word: &str) -> bool {
    word.rsplit_once('=').is_some_and(|(name, scheme)| {
        let scheme = scheme.trim_start_matches(['"', '\'', '`', '\\']);
        name.to_ascii_lowercase().ends_with("authorization")
            && !scheme.is_empty()
            && scheme.chars().all(|c| c.is_ascii_alphabetic() || c == '-')
    })
}

/// One word of a text, with whatever surrounds the address in it.
fn redact_word(word: &str) -> String {
    let bare = word.trim_end_matches(|c: char| c.is_whitespace() || AFTER_ADDRESS.contains(c));
    let after = &word[bare.len()..];
    if let Some((before, _)) = bare.split_once("://") {
        let before = before.trim_end_matches(is_part_of_scheme);
        return format!("{before}{}{after}", redact_url(&bare[before.len()..]));
    }
    let mut start = 0;
    for pair in bare.split_inclusive([',', ';', '&']) {
        if let Some((name, value)) = pair.split_once('=')
            && !value.is_empty()
            && is_secret_name(name)
        {
            // To the end, because a password may hold a separator too.
            return format!("{}{name}={HIDDEN}{after}", &bare[..start]);
        }
        start += pair.len();
    }
    word.into()
}

fn is_part_of_scheme(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')
}

/// Hides what follows the host's `:` unless it is a port. It is a password when the
/// `@host` part of the URL was left out.
fn redact_port(rest: &str) -> String {
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, _) = rest.split_at(end);
    match authority.rsplit_once(':') {
        Some((host, port)) if !port.ends_with(']') && !port.chars().all(|c| c.is_ascii_digit()) => {
            // The password may itself contain the `/` that ended the authority.
            let user = host.split(':').next().unwrap_or_default();
            format!("{user}:{HIDDEN}")
        }
        _ => rest.into(),
    }
}

fn redact_query(rest: &str) -> String {
    let Some((base, query)) = rest.split_once('?') else {
        return rest.into();
    };
    let mut is_secret = false;
    let pairs: Vec<String> = query
        .split('&')
        .map(|pair| match pair.split_once('=') {
            Some((name, _)) => {
                is_secret = is_secret_name(&percent_decode_str(name).decode_utf8_lossy());
                match is_secret {
                    true => format!("{name}={HIDDEN}"),
                    false => pair.into(),
                }
            }
            // The rest of a password with an `&` that should have been written as %26.
            None if is_secret => HIDDEN.into(),
            None => pair.into(),
        })
        .collect();
    format!("{base}?{}", pairs.join("&"))
}

/// Whether a setting may hold a secret, going by its name.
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

/// `***` for a secret that is set, or nothing for an empty one, so `Debug` still
/// shows whether it was configured.
pub(crate) fn redact_secret(secret: &str) -> &'static str {
    if secret.is_empty() { "" } else { HIDDEN }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_loses_the_passwords_of_its_addresses_and_nothing_else() {
        for (text, expected) in [
            (
                "cannot reach redis://app:hunter2@cache:6379 in time",
                "cannot reach redis://app:***@cache:6379 in time",
            ),
            (
                "'postgres://app:hunter2@db/app': refused",
                "'postgres://app:***@db/app': refused",
            ),
            (
                "tried http://a:hunter2@one:8123,\n\tthen (https://hunter3@two), then http://[::1].",
                "tried http://a:***@one:8123,\n\tthen (https://***@two), then http://[::1].",
            ),
            (
                "url=\"amqp://u:hunter2@mq\"; https://host/file?token=hunter3&page=2",
                "url=\"amqp://u:***@mq\"; https://host/file?token=***&page=2",
            ),
            (
                "host=db user=app password=hunter2 port=5432",
                "host=db user=app password=*** port=5432",
            ),
            (
                "https://host/file?authorization=hunter2&page=2",
                "https://host/file?authorization=***&page=2",
            ),
            (
                "sent proxy-authorization=Bearer hunter2 to http://collector:4317",
                "sent proxy-authorization=*** *** to http://collector:4317",
            ),
            (
                "Authorization=hunter2, x-team=core",
                "Authorization=***, x-team=core",
            ),
            (
                "header authorization=\"ApiKey  hunter2\" refused",
                "header authorization=***  *** refused",
            ),
            (
                "bad headers x-team=core,x-api-key=hun,ter2",
                "bad headers x-team=core,x-api-key=***",
            ),
            (
                "x-team=core,authorization=Basic hunter2",
                "x-team=core,authorization=*** ***",
            ),
        ] {
            assert_eq!(redact_text(text), expected);
        }
    }

    #[test]
    fn a_text_without_a_secret_stays_as_it_is() {
        for text in [
            "",
            "no answer from a@b: x=1",
            "filter info,my_app=debug;other=warn  is not valid",
            "relation \"notes\" does not exist (at character 15)",
            "error sending request for url (http://127.0.0.1:9000/): connection refused",
            "no node answers: http://[::1]:8123, http://[fe80::a]",
            "the header authorization, or token=, is missing  \u{201c}://\u{201d}",
        ] {
            assert_eq!(redact_text(text), text);
        }
    }

    /// A password that nobody escaped, so that it cannot be told where it ends.
    #[test]
    fn a_broken_address_in_a_text_hides_too_much_rather_than_too_little() {
        for text in [
            "postgres://app:hunter2",
            "at postgres://app:hun/ter2@db: refused",
            "(postgres://app:hunter2),",
            "http://a:hunter2@one,http://b:hunter2@two",
            "\u{201c}redis://:hunter2@cache\u{201d}",
        ] {
            let shown = redact_text(text);
            assert!(!shown.contains("ter2"), "{shown}");
            assert!(shown.contains(HIDDEN), "{shown}");
        }
    }
}

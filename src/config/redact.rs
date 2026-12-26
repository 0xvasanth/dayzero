//! Removing passwords from URLs, and from texts that hold some, before they are printed.

use percent_encoding::percent_decode_str;

use crate::config::secrets::is_secret_key;
pub(crate) use crate::config::secrets::is_secret_name;

const HIDDEN: &str = "***";

/// What may follow an address in a sentence or a list. A `]` may belong to the address itself.
const AFTER_ADDRESS: [char; 17] = [
    '"', '\'', '`', '\\', '(', ')', '<', '>', '{', '}', ',', ';', '.', ':', '|', ' ', '\n',
];

/// What stands between the `name=value` pairs of a query, or of a list.
const SEPARATORS: [char; 5] = ['&', '?', '#', ',', ';'];

const QUOTES: [char; 4] = ['"', '\'', '`', '\\'];

/// What an `Authorization` header may start with, in front of the credential.
const SCHEMES: [&str; 6] = ["apikey", "basic", "bearer", "dpop", "negotiate", "ntlm"];

/// What follows a scheme in a sentence, as in `authorization: bearer token missing`.
const NOT_CREDENTIALS: [&str; 5] = ["auth", "authentication", "credentials", "header", "token"];

/// A connection URL without its credentials and the blanks around it, for logs and `Debug`.
///
/// `postgres://user:secret@host/db` becomes `postgres://user:***@host/db`.
/// Everything up to the last `@` counts as credentials, so an unescaped `@`, `:`
/// or `/` in a password does not expose part of it. When a URL is malformed this
/// hides too much rather than too little:
///
/// - credentials without a `:` are hidden entirely, since they may be a token;
/// - query values are hidden when the name looks secret, such as `password`, and with them what
///   follows an unescaped `&`;
/// - in a list, as in `http://host,password=secret`, everything after such a name is hidden;
/// - everything after the scheme is hidden when an `@` follows what looks like a query,
///   since it cannot be told which part is the host;
/// - text that is not a URL is hidden entirely if it holds an `@` or `=`.
pub fn redact_url(url: &str) -> String {
    let url = url.trim();
    let parts = url
        .split_once("://")
        .filter(|(scheme, _)| !scheme.is_empty() && scheme.chars().all(is_part_of_scheme));
    let Some((scheme, rest)) = parts else {
        return match url.contains(['@', '=']) {
            true => HIDDEN.into(),
            false => url.into(),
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
                // With one of these it is no name, but the token or a secret of another address.
                Some((user, _)) if !user.contains(['@', '=']) => format!("{user}:"),
                _ => String::new(),
            };
            format!("{scheme}://{user}{HIDDEN}@{}", redact_address(host))
        }
        None => format!("{scheme}://{}", redact_address(rest)),
    }
}

/// A text, such as the message of an error, with the secrets in its addresses hidden.
///
/// Every URL in it goes through [`redact_url`], and so does the other way to write an address:
/// `password=secret` becomes `password=***`, for every name that looks secret. In a list without
/// spaces, everything after the first secret name is hidden. So is the credential of an
/// `Authorization: Bearer` header. All other words stay as they are.
pub(crate) fn redact_text(text: &str) -> String {
    let (mut before_last, mut last) = ("", "");
    text.split_inclusive(char::is_whitespace)
        .map(|word| {
            let bare = word.trim_end();
            if bare.is_empty() {
                return word.into();
            }
            let shown = match is_credential(before_last, last, bare) {
                true => HIDDEN.into(),
                false => redact_word(bare),
            };
            (before_last, last) = (last, bare);
            shown + &word[bare.len()..]
        })
        .collect()
}

/// Whether a word is the credential after `Authorization: Bearer` or `authorization=Bearer`. It is
/// the only secret with a space in front of it.
fn is_credential(before_last: &str, last: &str, word: &str) -> bool {
    let (name, scheme) = match (last.rsplit_once(['=', ':']), before_last.strip_suffix(':')) {
        (Some((name, scheme)), _) if !scheme.is_empty() => (name, scheme),
        (None, Some(name)) => (name, last),
        _ => return false,
    };
    let scheme = scheme.trim_start_matches(QUOTES);
    let is_scheme = SCHEMES.iter().any(|known| known.eq_ignore_ascii_case(scheme))
        // As in `authorization: token expired`.
        || scheme.eq_ignore_ascii_case("token") && word.contains(|c: char| c.is_ascii_digit())
        // Nobody writes a sentence like this, so any scheme will do.
        || last.contains('=')
            && !scheme.is_empty()
            && scheme.chars().all(|c| c.is_ascii_alphabetic() || c == '-');
    let name = name.trim_end_matches(QUOTES);
    is_scheme
        && name.to_ascii_lowercase().ends_with("authorization")
        && !NOT_CREDENTIALS.contains(&word.trim_end_matches(AFTER_ADDRESS))
}

/// One word of a text, with whatever surrounds the address in it.
fn redact_word(word: &str) -> String {
    let bare = word.trim_end_matches(AFTER_ADDRESS);
    let after = &word[bare.len()..];
    let address = bare.find("://").map_or(bare.len(), |at| {
        bare[..at].trim_end_matches(is_part_of_scheme).len()
    });
    let (before, address) = bare.split_at(address);
    match first_secret(before) {
        // To the end, because a password may hold a separator too.
        Some((name, at)) if at < before.len() || !address.is_empty() && is_secret_key(name) => {
            format!("{}{HIDDEN}{after}", &before[..at])
        }
        _ if address.is_empty() => word.into(),
        _ => format!("{before}{}{after}", redact_url(address)),
    }
}

fn is_part_of_scheme(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')
}

/// The first secret name in a query or a list, and where its value begins.
fn first_secret(text: &str) -> Option<(&str, usize)> {
    let mut start = 0;
    for pair in text.split_inclusive(SEPARATORS) {
        if let Some((name, _)) = pair.split_once('=') {
            let value = start + name.len() + 1;
            // The host and the directories of one more address are no part of the name.
            let path = name.rfind('/').filter(|_| name.contains("://"));
            let name = &name[path.map_or(0, |at| at + 1)..];
            if is_secret_name(&percent_decode_str(name).decode_utf8_lossy()) {
                return Some((name, value));
            }
        }
        start += pair.len();
    }
    None
}

/// What stands behind the credentials: hosts, a path, a query, and maybe more of a list.
fn redact_address(rest: &str) -> String {
    match misplaced_password(rest) {
        Some(at) => format!("{}{HIDDEN}", redact_pairs(&rest[..at])),
        None => redact_pairs(rest),
    }
}

/// Where a password begins that stands in place of a port, because the `@host` part of the URL was
/// left out. A list may hold several addresses, each with its own hosts.
fn misplaced_password(rest: &str) -> Option<usize> {
    let mut start = 0;
    let mut addresses = rest.split("://").peekable();
    while let Some(address) = addresses.next() {
        // In a query, `&` ends one more address.
        let is_end = |c| matches!(c, '/' | '?' | '#') || start > 0 && c == '&';
        let end = address.find(is_end).unwrap_or(address.len());
        let authority = &address[..end];
        let mut hosts = authority;
        if end == address.len() {
            // In a list, the scheme of the next address follows. After a `:` it is a password.
            let list = hosts.trim_end_matches(is_part_of_scheme);
            if addresses.peek().is_some() && !list.ends_with(':') {
                hosts = list;
            }
            hosts = hosts.trim_end_matches(AFTER_ADDRESS);
        }
        let (_, last_port) = hosts.rsplit_once(':').unwrap_or_default();
        let unquoted = hosts.split(QUOTES).next().unwrap_or_default();
        // `12,ter2` may be a port and one more host, or a password.
        let closing = last_port.trim_start_matches(|c: char| c.is_ascii_hexdigit() || c == '.');
        let ends_well = matches!(closing, "]" | "\"]" | "']") || is_port(last_port);
        if !ends_well || !unquoted.split(['&', ',', ';', '|']).all(is_host) {
            // The password may itself contain a `:`, or the `/` that ended the authority.
            return Some(start + authority.find(':').map_or(0, |at| at + 1));
        }
        start += address.len() + "://".len();
    }
    None
}

fn is_host(host: &str) -> bool {
    // The colons of an IPv6 address stand in brackets.
    let ip = host.strip_prefix('[').and_then(|ip| ip.split_once(']'));
    let host = ip.map_or(host, |(_, port)| port);
    host.split_once(':').is_none_or(|(_, port)| is_port(port))
}

/// Also for the last one in `[http://a:80, http://b:80]`.
fn is_port(port: &str) -> bool {
    let port = port.trim_end_matches(']');
    port.chars().all(|c| c.is_ascii_digit())
}

/// Hides the secrets in a query, and in a list that goes on after the address.
fn redact_pairs(rest: &str) -> String {
    let list = rest.find(SEPARATORS).map_or(rest.len(), |at| at + 1);
    let (address, list) = rest.split_at(list);
    let mut shown = address.to_owned();
    let mut is_secret = false;
    for (at, part) in list.split('&').enumerate() {
        if at > 0 {
            shown.push('&');
        }
        match first_secret(part) {
            Some((name, value)) => {
                shown += &part[..value];
                let before = &shown[..shown.len() - name.len() - "=".len()];
                // Only in a query is `&` sure to end the value.
                let is_list = before.ends_with([',', ';']);
                shown += HIDDEN;
                if is_list {
                    return shown;
                }
                is_secret = true;
            }
            // The rest of a password with an `&` that should have been written as %26.
            None if is_secret && !part.contains('=') => shown += HIDDEN,
            None => {
                is_secret = false;
                shown += part;
            }
        }
    }
    shown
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
    fn a_word_loses_the_secrets_in_front_of_an_address_and_behind_it() {
        for (text, expected) in [
            (
                "bad x-team=core,x-api-key=hunter2,endpoint=http://collector:4318",
                "bad x-team=core,x-api-key=***",
            ),
            (
                "endpoint=http://collector/v1,x-api-key=hun&t=er2,x-team=core refused",
                "endpoint=http://collector/v1,x-api-key=*** refused",
            ),
            (
                "jdbc:sqlserver://db;user=app;password=hunter2;encrypt=true",
                "jdbc:sqlserver://db;user=app;password=***",
            ),
            (
                "url=amqp://u:hunter2@mq/x,token=hunter3",
                "url=amqp://u:***@mq/x,token=***",
            ),
            (
                "https://app/callback#access_token=hunter2&state=1",
                "https://app/callback#access_token=***&state=1",
            ),
            (
                "https://id/start?page=2,key=hunter2",
                "https://id/start?page=2,key=***",
            ),
            (
                "https://id/start?next=https://app:8080/x?token=hunter2&page=2",
                "https://id/start?next=https://app:8080/x?token=***&page=2",
            ),
            (
                "https://a/x?page=2,http://b/token=hunter2",
                "https://a/x?page=2,http://b/token=***",
            ),
            // The secret only looks like an address.
            ("password=hun://ter2 refused", "password=*** refused"),
        ] {
            assert_eq!(redact_text(text), expected);
        }
    }

    #[test]
    fn a_text_loses_the_credential_of_an_authorization_header() {
        for (text, expected) in [
            (
                "sent Authorization: Bearer hunter2 to it",
                "sent Authorization: Bearer *** to it",
            ),
            (
                "Proxy-Authorization:Basic\thunter2",
                "Proxy-Authorization:Basic\t***",
            ),
            (
                r#"{"x-team": "core", "authorization": "bearer hunter2"}"#,
                r#"{"x-team": "core", "authorization": "bearer ***"#,
            ),
            (
                r#"{\"authorization\":\"ApiKey hunter2\"}"#,
                r#"{\"authorization\":\"ApiKey ***"#,
            ),
            ("authorization: token hunter2", "authorization: token ***"),
            (
                "authorization:  Bearer\n hunter2",
                "authorization:  Bearer\n ***",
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
            "failed authorization: 403 Forbidden",
            "authorization: token expired, the bearer: unknown",
            "authorization: bearer token missing, or Authorization: Basic credentials.",
            "the authorization bearer was refused",
            "authorization basic is off",
            "cannot read token_endpoint=https://id/token",
            "no node answers: http://a:8123,http://b:8123",
            "no node answers: [http://a:8123, http://[::1]:8123]",
            r#"tried ["http://a:8123","http://b:8123"] in turn"#,
            "GET https://id/start?next=https://app:8080&page=2",
            "no file s3://bucket/keys/date=2026-12-25/part;1",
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
            "postgres://app:hun://ter2",
            "postgres://app:12,hunter2",
            "postgres://app:,/hunter2",
            "postgres://app:hunter2]",
            "postgres://app:&hunter2]",
            "http://[x]y,http://b:hunter2",
            "http://a:hunter2,http://b:8123",
            "http://a:8123,http://b:hunter2",
            "https://hunter2@one,http://b:x@two",
            "https://one,x-api-key=hunter2,url=http://b:x@two",
            "http://a:x@one,http://b:hunter2",
        ] {
            let shown = redact_text(text);
            assert!(!shown.contains("ter2"), "{shown}");
            assert!(shown.contains(HIDDEN), "{shown}");
        }
    }
}

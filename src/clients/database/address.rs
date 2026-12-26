//! Checking the settings before an ORM sees them.
//!
//! Both ORMs print the whole address, password included, when they cannot read it. So the
//! mistakes are found here, and no message quotes a part that can hold a password.

use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, percent_encode};
use url::Url;

use crate::clients::database::DatabaseError;
use crate::config::DatabaseConfig;

/// What can stand after the `?`. sqlx, under SeaORM, logs any other name with its value.
const PARAMETERS: &[&str] = &[
    "application_name",
    "channel_binding",
    "dbname",
    "host",
    "hostaddr",
    "options",
    "password",
    "port",
    "sslcert",
    "sslkey",
    "sslmode",
    "sslnegotiation",
    "sslrootcert",
    "statement-cache-capacity",
    "user",
];

/// Further spellings that sqlx knows, and what they mean. The driver of Toasty would ignore them
/// without a word, and go on without TLS.
const SPELLINGS: &[(&str, &str)] = &[
    ("ssl-ca", "sslrootcert"),
    ("ssl-cert", "sslcert"),
    ("ssl-key", "sslkey"),
    ("ssl-mode", "sslmode"),
    ("ssl-root-cert", "sslrootcert"),
];

/// What other tools and drivers call their parameters for TLS and for a safe sign-in. A message
/// can name one of these, because the name comes from here and not from the address.
const OF_OTHER_TOOLS: &[&str] = &[
    "gssencmode",
    "require_auth",
    "requiressl",
    "ssl",
    "ssl_ca",
    "ssl_cert",
    "ssl_key",
    "ssl_max_protocol_version",
    "ssl_min_protocol_version",
    "ssl_mode",
    "sslaccept",
    "sslcertmode",
    "sslcompression",
    "sslcrl",
    "sslcrldir",
    "sslfactory",
    "sslhostnameverifier",
    "sslidentity",
    "sslinline",
    "sslkeylogfile",
    "sslpassword",
    "sslsni",
    "usessl",
];

const SSL_MODES: &[&str] = &[
    "disable",
    "allow",
    "prefer",
    "require",
    "verify-ca",
    "verify-full",
];

const CHANNEL_BINDINGS: &[&str] = &["disable", "prefer", "require"];

/// The address of a database, without mistakes.
pub(super) struct Address {
    /// For the ORM. It can hold the password.
    pub(super) url: String,
    /// Host and port, for messages.
    pub(super) server: String,
}

impl Address {
    /// Check the settings that both ORMs would accept and then fail with.
    pub(super) fn check(config: &DatabaseConfig) -> Result<Self, DatabaseError> {
        // Reading the settings refuses 0 as well, but an app can also build them in code.
        for (setting, value) in [
            ("pool_size", u64::from(config.pool_size)),
            ("connect_timeout_secs", config.connect_timeout_secs),
            ("migration_wait_secs", config.migration_wait_secs),
        ] {
            if value == 0 {
                return Err(DatabaseError::Setting(setting));
            }
        }
        Self::parse(&config.url).map_err(DatabaseError::Address)
    }

    fn parse(text: &str) -> Result<Self, String> {
        // Exactly what `Url::parse` drops as well. Whatever else reads this address, such as the
        // database of a test, has to find the same one in it.
        let text = text.trim_matches(|c| c <= ' ');
        check_scheme(text)?;
        check_password(text)?;
        let mut url = Url::parse(text).map_err(|error| error.to_string())?;
        keep_known_parameters(&mut url)?;

        let parameter = |name: &str| {
            // The drivers use the last one as well.
            let found = url.query_pairs().filter(|(key, _)| key == name).last();
            found.map(|(_, value)| value.into_owned())
        };
        let host = parameter("host").or_else(|| url.host_str().map(str::to_owned));
        let host = host.filter(|host| !host.is_empty());
        let host = host.ok_or("it names no host, as in `postgres://host/name`")?;
        let port = match parameter("port") {
            Some(port) => port.parse().map_err(|_| "`port` is not a port number")?,
            None => url.port().unwrap_or(5432),
        };
        if url.path().trim_start_matches('/').is_empty() && parameter("dbname").is_none() {
            return Err("it names no database, as in `postgres://host/name`".to_owned());
        }
        for (name, known) in [
            ("sslmode", SSL_MODES),
            ("channel_binding", CHANNEL_BINDINGS),
        ] {
            if parameter(name).is_some_and(|given| !known.contains(&given.as_str())) {
                return Err(format!("`{name}` must be one of {}", known.join(", ")));
            }
        }
        encode_password(&mut url);
        Ok(Self {
            url: url.into(),
            server: format!("{host}:{port}"),
        })
    }

    /// Whether the server has to prove that nobody stands between it and the app.
    #[cfg(feature = "seaorm")]
    pub(super) fn requires_channel_binding(&self) -> bool {
        let url = Url::parse(&self.url);
        url.is_ok_and(|url| {
            let mut pairs = url.query_pairs();
            pairs.any(|(name, value)| name == "channel_binding" && value == "require")
        })
    }
}

/// Only Postgres is supported so far.
fn check_scheme(text: &str) -> Result<(), String> {
    let scheme = text.split_once("://").map(|(scheme, _)| scheme);
    match scheme.map(str::to_ascii_lowercase).as_deref() {
        Some("postgres" | "postgresql") => Ok(()),
        // Any other text could be part of a password.
        Some(other @ ("mysql" | "mariadb" | "sqlite" | "turso" | "dynamodb")) => Err(format!(
            "`{other}` is not supported, only postgres:// or postgresql://"
        )),
        _ => Err("it must start with postgres:// or postgresql://".to_owned()),
    }
}

/// A `/`, `?` or `#` ends the part with the password. If an `@` follows, one of them was meant
/// as a part of the password.
fn check_password(text: &str) -> Result<(), String> {
    let rest = text.split_once("://").map_or(text, |(_, rest)| rest);
    match rest.split_once(['/', '?', '#']) {
        Some((_, after)) if after.contains('@') => Err(
            "it has an `@` after a `/`, `?` or `#`. In a user name or a password, write them as \
             %40, %2F, %3F and %23"
                .to_owned(),
        ),
        _ => Ok(()),
    }
}

/// Drop what nothing reads, and use the spelling that both ORMs know.
fn keep_known_parameters(url: &mut Url) -> Result<(), String> {
    let given: Vec<(String, String)> = url.query_pairs().into_owned().collect();
    let (mut known, mut unknown) = (Vec::new(), Vec::new());
    for (name, value) in &given {
        let spelling = SPELLINGS.iter().find(|(other, _)| other == name);
        let name = spelling.map_or(name.as_str(), |(_, usual)| usual);
        if PARAMETERS.contains(&name) || name.starts_with("options[") {
            known.push((name.to_owned(), value.clone()));
        } else if asks_for_protection(name, value) {
            return Err(unknown_protection(name));
        } else if !value.is_empty() {
            // A name without a value can be the rest of a password as well.
            unknown.push(name);
        }
    }
    if !unknown.is_empty() {
        tracing::warn!(
            names = ?unknown,
            "the database address has parameters that nothing reads"
        );
    }
    if known != given {
        url.set_query(None);
        if !known.is_empty() {
            url.query_pairs_mut().extend_pairs(known);
        }
    }
    Ok(())
}

/// Going on without it could send the password in the clear, or to the wrong server.
fn asks_for_protection(name: &str, value: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.contains("ssl")
        || name == "require_auth"
        || (name == "gssencmode" && value.eq_ignore_ascii_case("require"))
}

/// Any other name can be the rest of a password with an `&` in it, so it is not quoted.
fn unknown_protection(name: &str) -> String {
    let mut known = OF_OTHER_TOOLS.iter();
    let which = match known.find(|known| known.eq_ignore_ascii_case(name)) {
        Some(known) => format!("the parameter `{known}`"),
        None => "this `ssl…` parameter".to_owned(),
    };
    format!(
        "nothing here knows {which}. For TLS, use `sslmode`, `sslrootcert`, `sslcert`, `sslkey` \
         and `sslnegotiation`"
    )
}

/// Toasty refuses a password with a `%` or `@` of its own, and sqlx takes it as it is.
fn encode_password(url: &mut Url) {
    let Some(password) = url.password() else {
        return;
    };
    let password: Vec<u8> = percent_decode_str(password).collect();
    let password = percent_encode(&password, NON_ALPHANUMERIC).to_string();
    // It fails only for an address without a host, which has no password either.
    let _ = url.set_password(Some(&password));
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "hunter2";

    #[test]
    fn a_mistake_is_explained_without_quoting_the_password() {
        let cases = [
            ("app:hunter2@localhost/app", "must start with postgres://"),
            ("hunter2", "must start with postgres://"),
            ("", "must start with postgres://"),
            ("app:hunter2@localhost://app", "must start with postgres://"),
            ("mysql://app:hunter2@localhost/app", "`mysql` is not"),
            ("postgres://app:hunter2@localhost", "names no database"),
            ("postgres://app:hunter2@localhost/", "names no database"),
            ("postgres:///app?password=hunter2", "names no host"),
            ("postgres://app:hunter2@localhost:x/app", "port"),
            ("postgres://app:x/hunter2@localhost/app", "%2F"),
            ("postgres://app:x?hunter2@localhost/app", "%3F"),
            ("postgres://app:x#hunter2@localhost/app", "%23"),
            ("postgres://app@localhost/app?port=hunter2", "`port` is not"),
            (
                "postgres://app@localhost/app?sslmode=hunter2",
                "`sslmode` must",
            ),
            (
                "postgres://app@localhost/app?ssl-mode=hunter2",
                "`sslmode` must",
            ),
            (
                "postgres://app@localhost/app?channel_binding=hunter2",
                "`channel_binding` must",
            ),
            (
                "postgres://app@localhost/app?sslhunter2=true",
                "nothing here knows this `ssl…` parameter. For TLS, use `sslmode`, `sslrootcert`",
            ),
            // The rest of a password that has an `&` in it.
            (
                "postgres://app@localhost/app?password=x&SSL-hunter2",
                "nothing here knows this `ssl…` parameter",
            ),
            (
                "postgres://app:hunter2@localhost/app?ssl=false",
                "nothing here knows the parameter `ssl`. For TLS, use `sslmode`, `sslrootcert`",
            ),
            (
                "postgres://app:hunter2@localhost/app?sslmode=require&sslAccept=hunter2",
                "the parameter `sslaccept`",
            ),
            (
                "postgres://app:hunter2@localhost/app?require_auth=scram-sha-256",
                "the parameter `require_auth`",
            ),
            (
                "postgres://app:hunter2@localhost/app?gssencmode=require",
                "the parameter `gssencmode`",
            ),
            (
                "  app:hunter2@localhost/app\n",
                "must start with postgres://",
            ),
            (" mysql://app:hunter2@localhost/app", "`mysql` is not"),
            // `Url::parse` keeps this blank. A test would find no address to replace, and run on
            // the real database.
            (
                "\u{a0}postgres://app:hunter2@localhost/app",
                "must start with postgres://",
            ),
            (" postgres://app:x/hunter2@localhost/app", "%2F"),
        ];
        for (url, expected) in cases {
            let error = Address::check(&DatabaseConfig::new(url)).err().unwrap();
            let printed = format!("{error} {error:?}");
            assert!(printed.contains(expected), "{url}: {printed}");
            assert!(!printed.contains(SECRET), "{url}: {printed}");
        }
    }

    #[test]
    fn a_password_is_kept_and_what_an_address_cannot_hold_is_encoded() {
        for (written, passed_on) in [
            ("p%40%2F%3F%23ss", "p%40%2F%3F%23ss"),
            ("100%", "100%25"),
            ("a%2540b", "a%2540b"),
            ("a:b", "a%3Ab"),
            ("p@ss", "p%40ss"),
            ("pä ss", "p%C3%A4%20ss"),
        ] {
            let address = Address::parse(&format!("POSTGRES://app:{written}@db:6000/app")).unwrap();
            assert_eq!(
                address.url,
                format!("postgres://app:{passed_on}@db:6000/app")
            );
            assert_eq!(address.server, "db:6000");
        }
    }

    /// A file with the address in it often ends with a new line.
    #[test]
    fn blanks_around_an_address_do_not_count() {
        for text in [
            " postgres://db/app?sslmode=require",
            "\r\n\tpostgres://db/app?sslmode=require\r\n",
        ] {
            let address = Address::check(&DatabaseConfig::new(text)).unwrap();
            assert_eq!(address.url, "postgres://db/app?sslmode=require", "{text:?}");
        }
    }

    #[test]
    fn a_message_names_the_server_that_the_orm_connects_to() {
        for (url, server) in [
            ("postgres://db.internal/app", "db.internal:5432"),
            ("postgres://[::1]:6000/app", "[::1]:6000"),
            ("postgres://db/app?host=other&port=7000", "other:7000"),
            (
                "postgres:///app?host=/var/run/postgresql",
                "/var/run/postgresql:5432",
            ),
        ] {
            assert_eq!(Address::parse(url).unwrap().server, server, "{url}");
        }
    }

    #[test]
    fn unknown_parameters_are_left_out_and_known_ones_stay_as_they_are() {
        let url = "postgres://db/app?options=-c%20search_path%3Dx&pasword=hunter2&sslmode=require";
        let passed_on = Address::parse(url).unwrap().url;
        assert!(!passed_on.contains(SECRET), "{passed_on}");
        let pairs: Vec<_> = Url::parse(&passed_on)
            .unwrap()
            .query_pairs()
            .into_owned()
            .collect();
        let expected = [("options", "-c search_path=x"), ("sslmode", "require")];
        assert_eq!(pairs, expected.map(|(k, v)| (k.to_owned(), v.to_owned())));

        // Toasty knows only one of the two spellings, and ignores the other.
        let url =
            "postgres://db/app?ssl-mode=require&ssl-ca=a&ssl-root-cert=b&ssl-cert=c&ssl-key=d";
        assert_eq!(
            Address::parse(url).unwrap().url,
            "postgres://db/app?sslmode=require&sslrootcert=a&sslrootcert=b&sslcert=c&sslkey=d"
        );

        let untouched = "postgres://db/app?options=-c%20search_path%3Dx";
        assert_eq!(Address::parse(untouched).unwrap().url, untouched);
    }
}

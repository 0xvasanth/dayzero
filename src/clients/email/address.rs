//! An email address that has been checked.

use std::fmt;

use base64::{Engine, engine::general_purpose::STANDARD};

use crate::clients::email::EmailError;
use crate::clients::email::check::{invalid, one_line};

/// One checked email address, with or without a name. `Debug` hides both.
#[derive(Clone, PartialEq, Eq)]
pub struct EmailAddress {
    name: String,
    address: String,
}

impl EmailAddress {
    /// Read `ann@example.com` or `Ann Lee <ann@example.com>`. An error names `field` and does
    /// not repeat the text.
    pub(super) fn parse(field: &str, text: &str) -> Result<Self, EmailError> {
        let text = text.trim();
        one_line(field, text)?;
        let (name, address) = match text.strip_suffix('>').and_then(|t| t.rsplit_once('<')) {
            Some((name, address)) => (name.trim(), address),
            None => ("", text),
        };
        if !is_address(address) {
            return Err(invalid(format!(
                "{field} has something that is not a single ASCII email address"
            )));
        }
        Ok(Self {
            name: unquoted(name),
            address: address.to_owned(),
        })
    }

    /// The name as a person reads it, such as `Ann Lee`. May be empty and may use any
    /// language.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The address alone, such as `ann@example.com`. Always ASCII.
    pub fn address(&self) -> &str {
        &self.address
    }

    /// Name and address as a header holds them: only ASCII, and never readable as more than
    /// one address.
    pub fn to_header(&self) -> String {
        if self.name.is_empty() {
            return self.address.clone();
        }
        format!("{} <{}>", encoded_name(&self.name), self.address)
    }
}

impl fmt::Debug for EmailAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("EmailAddress(***)")
    }
}

fn is_address(text: &str) -> bool {
    let local_ok = |c: char| c.is_ascii_alphanumeric() || "!#$%&'*+-/=?^_`{|}~.".contains(c);
    let label_ok = |label: &str| {
        !label.is_empty() && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    };
    text.rsplit_once('@').is_some_and(|(local, domain)| {
        !local.is_empty() && local.chars().all(local_ok) && domain.split('.').all(label_ok)
    })
}

/// A name without the quotes that the caller may have put around it.
fn unquoted(name: &str) -> String {
    let Some(quoted) = name.strip_prefix('"').and_then(|n| n.strip_suffix('"')) else {
        return name.to_owned();
    };
    let mut plain = String::with_capacity(quoted.len());
    let mut chars = quoted.chars();
    while let Some(c) = chars.next() {
        // Inside quotes a backslash only marks the character after it.
        match c {
            '\\' => plain.extend(chars.next()),
            _ => plain.push(c),
        }
    }
    plain
}

/// Quote a name, or encode it if it is not ASCII, as RFC 2047 requires.
fn encoded_name(name: &str) -> String {
    if name.is_ascii() {
        return format!("\"{}\"", name.replace('\\', "\\\\").replace('"', "\\\""));
    }
    // Each encoded word may be 75 characters, which leaves room for 45 bytes of text.
    let mut words = vec![String::new()];
    for c in name.chars() {
        match words.last_mut() {
            Some(word) if word.len() + c.len_utf8() <= 45 => word.push(c),
            _ => words.push(c.into()),
        }
    }
    words
        .iter()
        .map(|word| format!("=?UTF-8?B?{}?=", STANDARD.encode(word)))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_written_so_that_they_cannot_be_read_as_addresses() {
        for (input, expected) in [
            ("ann@example.com", "ann@example.com"),
            (" Ann <ann@example.com> ", "\"Ann\" <ann@example.com>"),
            ("<ann@example.com>", "ann@example.com"),
            ("\"\" <ann@example.com>", "ann@example.com"),
            // Already quoted by the caller, and quotes that the name really has.
            (
                r#""Lee, Ann" <a@example.com>"#,
                r#""Lee, Ann" <a@example.com>"#,
            ),
            (
                r#""A \"B\"" <a@example.com>"#,
                r#""A \"B\"" <a@example.com>"#,
            ),
            (
                r#"A "B" \ C <a@example.com>"#,
                r#""A \"B\" \\ C" <a@example.com>"#,
            ),
            // Attempts to add a recipient through the name.
            (
                "eve@example.com, Ann <a@example.com>",
                r#""eve@example.com, Ann" <a@example.com>"#,
            ),
            (
                r#"x" <eve@example.com>, "y <a@example.com>"#,
                r#""x\" <eve@example.com>, \"y" <a@example.com>"#,
            ),
            (
                "Jörg <j@example.com>",
                "=?UTF-8?B?SsO2cmc=?= <j@example.com>",
            ),
        ] {
            let address = EmailAddress::parse("to", input).unwrap();
            assert_eq!(address.to_header(), expected, "{input}");
        }
    }

    #[test]
    fn a_long_name_is_split_into_words_that_mail_programs_accept() {
        let long = format!("{} <x@example.com>", "é".repeat(40));
        let header = EmailAddress::parse("to", &long).unwrap().to_header();
        let words: Vec<_> = header.split(' ').collect();
        assert_eq!(
            words.len(),
            3,
            "two encoded words and the address: {header}"
        );
        assert!(words.iter().all(|word| word.len() <= 75), "{header}");
    }

    #[test]
    fn a_reader_gets_the_name_as_people_write_it() {
        let address = EmailAddress::parse("to", r#""Lee, \"Jö\"" <j@example.com>"#).unwrap();
        assert_eq!(address.name(), r#"Lee, "Jö""#);
        assert_eq!(address.address(), "j@example.com");
        assert!(!format!("{address:?}").contains("example"));
    }
}

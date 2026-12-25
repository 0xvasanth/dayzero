//! Checks that run while a section is read, so they hold however it is loaded.
//!
//! `Unexpected::Other` keeps the value itself out of every message.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde::de::{Deserializer, Error as _, Unexpected};

/// The longest time limit, in seconds: a year. The clock cannot hold every number that is added to
/// it, and nobody waits for longer.
pub(crate) const LONGEST_SECS: u64 = 365 * 24 * 60 * 60;

/// What is expected where a section under `named` has a `named` of its own.
pub(crate) const NAMED_INSIDE: &str = "no `named` inside a section that has a name itself";

/// The key of a section under `named`.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct SectionName(String);

/// A time limit in seconds, of at least 1. More than [`LONGEST_SECS`] counts as that.
pub(crate) fn time_limit<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    at_least_one(deserializer).map(|secs: u64| secs.min(LONGEST_SECS))
}

pub(crate) fn at_least_one<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default + PartialEq,
{
    let value = T::deserialize(deserializer)?;
    if value == T::default() {
        return Err(D::Error::invalid_value(
            Unexpected::Unsigned(0),
            &"at least 1",
        ));
    }
    Ok(value)
}

pub(crate) fn not_blank<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let value = String::deserialize(deserializer)?;
    if value.trim().is_empty() {
        return Err(D::Error::invalid_value(
            Unexpected::Other("blank text"),
            &"a connection URL",
        ));
    }
    Ok(value)
}

/// Text that must be given.
pub(crate) fn some_text<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let value = String::deserialize(deserializer)?;
    if value.trim().is_empty() {
        return Err(D::Error::invalid_value(
            Unexpected::Other("blank text"),
            &"some text",
        ));
    }
    Ok(value)
}

pub(crate) fn http_url_or_empty<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    let value = String::deserialize(deserializer)?;
    let host = value
        .strip_prefix("https://")
        .or_else(|| value.strip_prefix("http://"));
    if value.is_empty() || host.is_some_and(|host| !host.is_empty()) {
        return Ok(value);
    }
    Err(D::Error::invalid_value(
        Unexpected::Other("other text"),
        &"a URL starting with http:// or https://, or nothing",
    ))
}

/// A name that becomes part of a key or of a queue's name.
pub(crate) fn name_or_empty<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    let value = String::deserialize(deserializer)?;
    if value
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Ok(value);
    }
    Err(D::Error::invalid_value(
        Unexpected::Other("other text"),
        &"letters, digits, `-` and `_`, or nothing",
    ))
}

/// The sections under `named`. Each name has to be one that a variable can spell, in every
/// environment: in production, a password has no other way in.
pub(crate) fn named_sections<'de, D, T>(deserializer: D) -> Result<BTreeMap<String, T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    let sections = BTreeMap::<SectionName, T>::deserialize(deserializer)?;
    let sections = sections.into_iter();
    Ok(sections.map(|(name, section)| (name.0, section)).collect())
}

impl<'de> Deserialize<'de> for SectionName {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        if is_in_reach_of_variables(&name) {
            return Ok(Self(name));
        }
        Err(D::Error::invalid_value(
            Unexpected::Other("another name"),
            &"a name of small letters, digits and single `_`, such as `my_reports`, because no \
              variable reaches this one",
        ))
    }
}

fn is_in_reach_of_variables(name: &str) -> bool {
    let is_plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_';
    if name.is_empty() || !name.chars().all(is_plain) {
        return false;
    }
    // `a_named_b` could also mean `b` under `named` inside of `a`. Only a variable with `__`
    // between its keys tells the two apart, and it would cut the name at a `__` too.
    let inside = name.get(1..name.len() - 1).unwrap_or_default();
    let needs_double = inside.contains("_named_");
    !(needs_double && (name.contains("__") || name.ends_with('_')))
}

/// The default of a setting that is on. `serde` takes it only as a function.
pub(crate) fn yes() -> bool {
    true
}

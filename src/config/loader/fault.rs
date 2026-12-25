//! Why a value was refused.

use std::fmt;

use serde::de::{self, Expected, Unexpected};

use crate::config::loader::names::Path;

/// Why a value was refused. Never holds the value itself: serde's own messages quote
/// it, so every constructor below leaves it out.
#[derive(Debug)]
pub(crate) struct Fault {
    pub(crate) problem: Problem,
    /// Set by the innermost section or list that sees the fault.
    pub(crate) path: Option<Path>,
}

#[derive(Debug)]
pub(crate) enum Problem {
    /// A required key that is not set.
    Missing(&'static str),
    Invalid(String),
}

impl Fault {
    pub(crate) fn invalid(reason: impl Into<String>) -> Self {
        Self {
            problem: Problem::Invalid(reason.into()),
            path: None,
        }
    }

    pub(crate) fn at(mut self, path: &[String]) -> Self {
        self.path.get_or_insert_with(|| path.to_vec());
        self
    }
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.problem {
            Problem::Missing(field) => write!(f, "missing `{field}`"),
            Problem::Invalid(reason) => f.write_str(reason),
        }
    }
}

impl std::error::Error for Fault {}

fn describe(unexpected: &Unexpected<'_>) -> &'static str {
    match unexpected {
        Unexpected::Bool(_) => "a boolean",
        Unexpected::Unsigned(_) | Unexpected::Signed(_) | Unexpected::Float(_) => "a number",
        Unexpected::Char(_) | Unexpected::Str(_) => "text",
        Unexpected::Unit | Unexpected::Option => "nothing",
        Unexpected::Seq => "a list",
        Unexpected::Map => "a section",
        _ => "something else",
    }
}

impl de::Error for Fault {
    fn custom<M: fmt::Display>(_: M) -> Self {
        Self::invalid(
            "the setting's type rejected it (its message is withheld, as it may quote the value)",
        )
    }

    fn invalid_type(unexpected: Unexpected<'_>, expected: &dyn Expected) -> Self {
        Self::invalid(format!(
            "expected {expected}, found {}",
            describe(&unexpected)
        ))
    }

    fn invalid_value(_: Unexpected<'_>, expected: &dyn Expected) -> Self {
        Self::invalid(format!("expected {expected}"))
    }

    fn invalid_length(length: usize, expected: &dyn Expected) -> Self {
        Self::invalid(format!("expected {expected}, found {length} items"))
    }

    fn unknown_variant(_: &str, expected: &'static [&'static str]) -> Self {
        Self::invalid(format!("expected one of: {}", expected.join(", ")))
    }

    fn unknown_field(_: &str, expected: &'static [&'static str]) -> Self {
        Self::invalid(format!(
            "unknown key; expected one of: {}",
            expected.join(", ")
        ))
    }

    fn missing_field(field: &'static str) -> Self {
        Self {
            problem: Problem::Missing(field),
            path: None,
        }
    }

    fn duplicate_field(field: &'static str) -> Self {
        Self::invalid(format!("`{field}` is set under two names"))
    }
}

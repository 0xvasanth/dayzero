//! Why the values in an address do not become the type that a handler asks for.

use std::fmt;

use serde::de::{self, Expected, Unexpected};

/// Why the values in an address could not be read.
#[derive(Debug, PartialEq)]
pub(crate) enum ParamError {
    /// The caller sent a value that does not fit.
    Value(String),
    /// The type does not fit the address of the route, whatever the caller sends.
    Mistake(String),
}

impl fmt::Display for ParamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (Self::Value(text) | Self::Mistake(text)) = self;
        f.write_str(text)
    }
}

impl std::error::Error for ParamError {}

impl de::Error for ParamError {
    fn custom<T: fmt::Display>(text: T) -> Self {
        Self::Value(text.to_string())
    }

    fn invalid_type(found: Unexpected<'_>, expected: &dyn Expected) -> Self {
        Self::Mistake(format!("found {found}, expected {expected}"))
    }

    fn invalid_length(length: usize, expected: &dyn Expected) -> Self {
        Self::Mistake(format!("{length} path values, expected {expected}"))
    }

    fn missing_field(field: &'static str) -> Self {
        Self::Mistake(format!("the address has no `{{{field}}}`"))
    }

    fn unknown_field(field: &str, _: &'static [&'static str]) -> Self {
        Self::Mistake(format!("the type has no field for `{{{field}}}`"))
    }
}

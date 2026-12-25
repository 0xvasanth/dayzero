//! A number in a query, which arrives as text.

use std::fmt;

use serde::Deserialize;
use serde::de::{Deserializer, Error, Visitor};

/// A number, or text holding one. `None` is missing or empty, and 0 is anything unusable,
/// since 0 is out of range anyway.
#[derive(Default)]
pub(super) struct Number(Option<u64>);

impl Number {
    /// This number if it is from 1 to `max`, or `default` if there is none.
    pub(super) fn within<E: Error>(self, name: &str, max: u32, default: u32) -> Result<u32, E> {
        let max = max.max(1);
        let Some(value) = self.0 else {
            return Ok(default.clamp(1, max));
        };
        u32::try_from(value)
            .ok()
            .filter(|value| (1..=max).contains(value))
            .ok_or_else(|| E::custom(format!("{name} must be from 1 to {max}")))
    }
}

impl<'de> Deserialize<'de> for Number {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Query parameters arrive as text. Accepting both also covers parameters inside a
        // `#[serde(flatten)]`, where serde cannot turn text into numbers by itself.
        deserializer.deserialize_any(NumberVisitor)
    }
}

struct NumberVisitor;

impl Visitor<'_> for NumberVisitor {
    type Value = Number;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a number")
    }

    fn visit_u64<E>(self, value: u64) -> Result<Number, E> {
        Ok(Number(Some(value)))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Number, E> {
        Ok(Number(Some(value.try_into().unwrap_or(0))))
    }

    fn visit_str<E>(self, text: &str) -> Result<Number, E> {
        let number = (!text.is_empty()).then(|| text.parse().unwrap_or(0));
        Ok(Number(number))
    }

    fn visit_unit<E>(self) -> Result<Number, E> {
        Ok(Number(None))
    }
}

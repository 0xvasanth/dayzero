//! Turning the merged tree into the app's type.
//!
//! Values are converted by what the target field asks for, not by how they look, so a
//! `String` gets the exact text and a `u16` gets a parsed number.

use serde::de::value::{MapAccessDeserializer, StrDeserializer};
use serde::de::{self, Deserializer, IntoDeserializer, Visitor};
use serde_json::Value;

use crate::config::loader::fault::Fault;
use crate::config::loader::probe::Node;
use crate::config::loader::schema::dayzero_setting;
use crate::config::loader::section::{List, Section};
use crate::config::loader::setting::{Setting, split_list};
use crate::config::loader::tree::{Kind, Leaves, Origin};

macro_rules! integers {
    ($($method:ident $visit:ident $ty:ident)*) => {
        $(fn $method<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Fault> {
            let text = self.text(&visitor)?;
            // YAML has notations that Rust does not parse, such as 0x1F.
            let number = match self.leaf().map(|leaf| &leaf.kind) {
                Some(Kind::Integer(n)) => (*n).try_into().ok(),
                _ => text.trim().parse::<$ty>().ok(),
            };
            match number {
                Some(number) => visitor.$visit(number),
                None => Err(Fault::invalid(format!(
                    "expected a whole number from {} to {}", $ty::MIN, $ty::MAX
                ))),
            }
        })*
    };
}

macro_rules! texts {
    ($($method:ident)*) => {
        $(fn $method<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Fault> {
            let text = self.text(&visitor)?;
            visitor.visit_str(text)
        })*
    };
}

impl<'de> Deserializer<'de> for Setting<'_> {
    type Error = Fault;

    integers! {
        deserialize_i8 visit_i8 i8
        deserialize_i16 visit_i16 i16
        deserialize_i32 visit_i32 i32
        deserialize_i64 visit_i64 i64
        deserialize_i128 visit_i128 i128
        deserialize_u8 visit_u8 u8
        deserialize_u16 visit_u16 u16
        deserialize_u32 visit_u32 u32
        deserialize_u64 visit_u64 u64
        deserialize_u128 visit_u128 u128
    }

    texts! { deserialize_char deserialize_str deserialize_string deserialize_identifier }

    /// Used where a type hides what it wants: flattened structs, untagged enums and
    /// untyped values. Only then does a variable's look decide its type, and only when
    /// converting it back gives the same text.
    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Fault> {
        let Some(leaf) = self.leaf() else {
            return match self.node {
                Value::Array(_) => self.deserialize_seq(visitor),
                _ => self.section(visitor, false),
            };
        };
        if !matches!(leaf.kind, Kind::Null) {
            match dayzero_setting(self.path) {
                Node::Text => return visitor.visit_str(&leaf.text),
                Node::Bool => return self.deserialize_bool(visitor),
                _ => {}
            }
        }
        match &leaf.kind {
            Kind::Null => visitor.visit_unit(),
            Kind::Text => visitor.visit_str(&leaf.text),
            Kind::Bool(value) => visitor.visit_bool(*value),
            Kind::Float(value) => visitor.visit_f64(*value),
            Kind::Integer(value) => match (u64::try_from(*value), i64::try_from(*value)) {
                (Ok(value), _) => visitor.visit_u64(value),
                (_, Ok(value)) => visitor.visit_i64(value),
                _ => visitor.visit_str(&leaf.text),
            },
            Kind::Variable => {
                let text = leaf.text.as_str();
                if let Some(n) = exact::<u64>(text) {
                    visitor.visit_u64(n)
                } else if let Some(n) = exact::<i64>(text) {
                    visitor.visit_i64(n)
                } else if let Some(n) = exact::<f64>(text).filter(|n| n.is_finite()) {
                    visitor.visit_f64(n)
                } else if let Some(value) = exact::<bool>(text) {
                    visitor.visit_bool(value)
                } else {
                    visitor.visit_str(text)
                }
            }
        }
    }

    fn deserialize_bool<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Fault> {
        let text = self.text(&visitor)?.trim();
        if text.eq_ignore_ascii_case("true") || text == "1" {
            visitor.visit_bool(true)
        } else if text.eq_ignore_ascii_case("false") || text == "0" {
            visitor.visit_bool(false)
        } else {
            Err(Fault::invalid("expected true or false"))
        }
    }

    fn deserialize_f32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Fault> {
        self.deserialize_f64(visitor)
    }

    fn deserialize_f64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Fault> {
        let text = self.text(&visitor)?;
        let number = match self.leaf().map(|leaf| &leaf.kind) {
            Some(Kind::Integer(n)) => Some(*n as f64),
            Some(Kind::Float(n)) => Some(*n),
            _ => text.trim().parse().ok(),
        };
        visitor.visit_f64(number.ok_or_else(|| Fault::invalid("expected a number"))?)
    }

    fn deserialize_bytes<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Fault> {
        let text = self.text(&visitor)?;
        visitor.visit_bytes(text.as_bytes())
    }

    fn deserialize_byte_buf<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Fault> {
        self.deserialize_bytes(visitor)
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Fault> {
        if self.is_null() {
            visitor.visit_none()
        } else {
            visitor.visit_some(self)
        }
    }

    fn deserialize_unit<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Fault> {
        if self.is_null() {
            visitor.visit_unit()
        } else {
            Err(de::Error::invalid_type(self.unexpected(), &visitor))
        }
    }

    fn deserialize_unit_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        visitor: V,
    ) -> Result<V::Value, Fault> {
        self.deserialize_unit(visitor)
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        visitor: V,
    ) -> Result<V::Value, Fault> {
        visitor.visit_newtype_struct(self)
    }

    /// A variable supplies a list as comma-separated items.
    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Fault> {
        match (self.node, self.leaf()) {
            (Value::Array(items), _) => visitor.visit_seq(List::new(self, items)),
            (_, Some(leaf)) if matches!(leaf.kind, Kind::Variable) => {
                let mut leaves = Leaves::default();
                let items = split_list(leaf, &mut leaves);
                let setting = Setting {
                    leaves: &leaves,
                    ..self
                };
                visitor.visit_seq(List::new(setting, &items))
            }
            _ => Err(de::Error::invalid_type(self.unexpected(), &visitor)),
        }
    }

    fn deserialize_tuple<V: Visitor<'de>>(self, _: usize, visitor: V) -> Result<V::Value, Fault> {
        self.deserialize_seq(visitor)
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: usize,
        visitor: V,
    ) -> Result<V::Value, Fault> {
        self.deserialize_seq(visitor)
    }

    fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Fault> {
        self.section(visitor, false)
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Fault> {
        self.section(visitor, true)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        name: &'static str,
        variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Fault> {
        if let Value::Object(map) = self.node {
            let section = Section::new(self, map, false);
            return MapAccessDeserializer::new(section).deserialize_enum(name, variants, visitor);
        }
        // Reading goes on after a refused value, with the first variant in its place.
        let placeholder = matches!(self.leaf(), Some(leaf) if leaf.origin == Origin::Placeholder);
        if let (true, Some(first)) = (placeholder, variants.first()) {
            let first: StrDeserializer<'_, Fault> = (*first).into_deserializer();
            return first.deserialize_enum(name, variants, visitor);
        }
        let variant: StrDeserializer<'_, Fault> = self.text(&visitor)?.into_deserializer();
        variant.deserialize_enum(name, variants, visitor)
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Fault> {
        visitor.visit_unit()
    }
}

/// Parses text only if the result prints as the same text, so `007` and `1e5` do not.
fn exact<T: std::str::FromStr + ToString>(text: &str) -> Option<T> {
    text.parse()
        .ok()
        .filter(|value: &T| value.to_string() == text)
}

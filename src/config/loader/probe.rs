//! Finding out which fields a type has, by watching what it asks a deserializer for.
//!
//! A derived `Deserialize` passes its field names to `deserialize_struct`. Walking a
//! type down one path and stopping there reveals what sits at that path, so the
//! loader learns an app's own sections without a registry. No value is ever built.

use std::cell::Cell;
use std::fmt;

use serde::de::{
    self, DeserializeOwned, DeserializeSeed, Deserializer, IntoDeserializer, MapAccess, SeqAccess,
    Visitor, value::StrDeserializer,
};
use serde::forward_to_deserialize_any;

/// What a type expects at some path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Node {
    /// A struct with these keys.
    Struct(&'static [&'static str]),
    /// A struct with a flattened part: it has keys that cannot be listed.
    Flatten,
    /// A map with keys chosen by the user.
    Map,
    /// A string.
    Text,
    /// A `true` or `false`.
    Bool,
    /// Any other single value, or a list.
    Scalar,
    /// A type that accepts anything, so nothing more is known.
    Any,
    /// Nothing exists at this path.
    Absent,
}

/// What `T` expects at `path`.
pub(crate) fn probe<T: DeserializeOwned>(path: &[String]) -> Node {
    let found = Cell::new(None);
    // Always stops with an error once it has the answer.
    let _ = T::deserialize(Probe {
        path,
        found: &found,
    });
    found.get().unwrap_or(Node::Absent)
}

/// Ends the walk. The answer is in `Probe::found`.
#[derive(Debug)]
struct Stop;

impl fmt::Display for Stop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("probe finished")
    }
}

impl std::error::Error for Stop {}

impl de::Error for Stop {
    fn custom<M: fmt::Display>(_: M) -> Self {
        Stop
    }
}

struct Probe<'a> {
    path: &'a [String],
    found: &'a Cell<Option<Node>>,
}

impl Probe<'_> {
    fn stop<V>(&self, node: Node) -> Result<V, Stop> {
        if self.found.get().is_none() {
            self.found.set(Some(node));
        }
        Err(Stop)
    }

    /// A value with nothing below it.
    fn leaf<V>(&self, node: Node) -> Result<V, Stop> {
        self.stop(if self.path.is_empty() {
            node
        } else {
            Node::Absent
        })
    }
}

macro_rules! leaves {
    ($node:expr => $($method:ident)*) => {
        $(fn $method<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Stop> {
            self.leaf($node)
        })*
    };
}

impl<'de> Deserializer<'de> for Probe<'_> {
    type Error = Stop;

    leaves! { Node::Text => deserialize_str deserialize_string deserialize_char }
    leaves! { Node::Bool => deserialize_bool }
    leaves! { Node::Scalar =>
        deserialize_i8 deserialize_i16 deserialize_i32 deserialize_i64
        deserialize_i128 deserialize_u8 deserialize_u16 deserialize_u32 deserialize_u64
        deserialize_u128 deserialize_f32 deserialize_f64 deserialize_bytes
        deserialize_byte_buf deserialize_unit deserialize_identifier
    }

    fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Stop> {
        self.stop(Node::Any)
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Stop> {
        self.stop(Node::Absent)
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Stop> {
        visitor.visit_some(self)
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        visitor: V,
    ) -> Result<V::Value, Stop> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_unit_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: V,
    ) -> Result<V::Value, Stop> {
        self.leaf(Node::Scalar)
    }

    fn deserialize_tuple<V: Visitor<'de>>(self, _: usize, _: V) -> Result<V::Value, Stop> {
        self.leaf(Node::Scalar)
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: usize,
        _: V,
    ) -> Result<V::Value, Stop> {
        self.leaf(Node::Scalar)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: &'static [&'static str],
        _: V,
    ) -> Result<V::Value, Stop> {
        self.leaf(Node::Scalar)
    }

    /// A list is one value, but the path may lead into its items.
    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Stop> {
        if self.path.is_empty() {
            return self.stop(Node::Scalar);
        }
        visitor.visit_seq(self)
    }

    fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Stop> {
        visitor.visit_map(self)
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Stop> {
        match self.path.first() {
            None => self.stop(Node::Struct(fields)),
            Some(key) if fields.contains(&key.as_str()) => visitor.visit_map(self),
            Some(_) => self.stop(Node::Absent),
        }
    }
}

/// Offers the single key that leads down the path. At the end of the path it offers
/// one key only to see how the type reads it.
impl<'de> MapAccess<'de> for Probe<'_> {
    type Error = Stop;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Stop> {
        match self.path.first() {
            Some(key) => {
                let key: StrDeserializer<'_, Stop> = key.as_str().into_deserializer();
                seed.deserialize(key).map(Some)
            }
            None => {
                let _ = seed.deserialize(KeyProbe(self));
                Err(Stop)
            }
        }
    }

    fn next_value_seed<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Result<S::Value, Stop> {
        seed.deserialize(Probe {
            path: &self.path[1..],
            found: self.found,
        })
    }
}

/// Offers one item, whatever its position in the path.
impl<'de> SeqAccess<'de> for Probe<'_> {
    type Error = Stop;

    fn next_element_seed<S: DeserializeSeed<'de>>(
        &mut self,
        seed: S,
    ) -> Result<Option<S::Value>, Stop> {
        self.next_value_seed(seed).map(Some)
    }
}

/// Tells a flattened struct, which reads keys as field identifiers, from a real map.
struct KeyProbe<'a, 'b>(&'a Probe<'b>);

impl<'de> Deserializer<'de> for KeyProbe<'_, '_> {
    type Error = Stop;

    fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Stop> {
        self.0.stop(Node::Map)
    }

    fn deserialize_identifier<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Stop> {
        self.0.stop(Node::Flatten)
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf
        option unit unit_struct newtype_struct seq tuple tuple_struct map struct enum ignored_any
    }
}

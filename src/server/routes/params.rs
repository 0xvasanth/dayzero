//! The values in a route's address, and how they become the type a handler asks for.

use std::sync::Arc;

use percent_encoding::percent_decode_str;
use serde::{
    Deserializer,
    de::{
        DeserializeOwned, Error as _, IntoDeserializer, Visitor,
        value::{MapDeserializer, SeqDeserializer},
    },
    forward_to_deserialize_any,
};

use crate::error::ErrorCode;
use crate::server::routes::param_error::ParamError;
use crate::{Error, Result};

/// The values of a route's `{names}`, percent-decoded.
#[derive(Debug, Clone, Default)]
pub(crate) struct Params(Arc<Vec<(String, String)>>);

impl Params {
    pub fn decode(found: &matchit::Params<'_, '_>) -> Result<Self> {
        let decode = |(name, value): (&str, &str)| match percent_decode_str(value).decode_utf8() {
            Ok(value) => Ok((name.to_owned(), value.into_owned())),
            Err(_) => {
                let text = format!("`{name}` is not valid UTF-8");
                Err(Error::new(ErrorCode::InvalidFormat, text))
            }
        };
        found
            .iter()
            .map(decode)
            .collect::<Result<_, _>>()
            .map(|list| Self(Arc::new(list)))
    }

    /// The values as a `T`.
    pub fn read<T: DeserializeOwned>(&self) -> Result<T, ParamError> {
        T::deserialize(All(&self.0))
    }
}

/// All values: a struct or map by name, a tuple by order, or the only value itself.
struct All<'de>(&'de [(String, String)]);

macro_rules! only {
    ($($method:ident)*) => {$(
        fn $method<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ParamError> {
            match self.0 {
                [(_, value)] => One(value).$method(visitor),
                all => Err(count(all.len(), 1)),
            }
        }
    )*};
}

impl<'de> Deserializer<'de> for All<'de> {
    type Error = ParamError;

    only! {
        deserialize_any deserialize_bool deserialize_i8 deserialize_i16 deserialize_i32
        deserialize_i64 deserialize_i128 deserialize_u8 deserialize_u16 deserialize_u32 deserialize_u64
        deserialize_u128 deserialize_f32 deserialize_f64 deserialize_char deserialize_str deserialize_string
        deserialize_bytes deserialize_byte_buf deserialize_option deserialize_identifier
    }

    fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ParamError> {
        let pairs = self
            .0
            .iter()
            .map(|(name, value)| (name.as_str(), One(value)));
        visitor.visit_map(MapDeserializer::new(pairs))
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, ParamError> {
        self.deserialize_map(visitor)
    }

    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ParamError> {
        visitor.visit_seq(SeqDeserializer::new(
            self.0.iter().map(|(_, value)| One(value)),
        ))
    }

    fn deserialize_tuple<V: Visitor<'de>>(
        self,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, ParamError> {
        if self.0.len() != len {
            return Err(count(self.0.len(), len));
        }
        self.deserialize_seq(visitor)
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, ParamError> {
        self.deserialize_tuple(len, visitor)
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        visitor: V,
    ) -> Result<V::Value, ParamError> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        name: &'static str,
        variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, ParamError> {
        match self.0 {
            [(_, value)] => One(value).deserialize_enum(name, variants, visitor),
            all => Err(count(all.len(), 1)),
        }
    }

    fn deserialize_unit<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ParamError> {
        visitor.visit_unit()
    }

    fn deserialize_unit_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        visitor: V,
    ) -> Result<V::Value, ParamError> {
        visitor.visit_unit()
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ParamError> {
        visitor.visit_unit()
    }
}

fn count(found: usize, expected: usize) -> ParamError {
    ParamError::Mistake(format!("{found} path values, expected {expected}"))
}

/// One value, parsed as whatever type is asked for.
struct One<'de>(&'de str);

macro_rules! parse {
    ($($method:ident $visit:ident $kind:ty)*) => {$(
        fn $method<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ParamError> {
            let value: $kind = self.0.parse().map_err(|_| {
                let kind = stringify!($kind);
                ParamError::custom(format!("cannot read `{}` as {kind}", self.0))
            })?;
            visitor.$visit(value)
        }
    )*};
}

impl<'de> Deserializer<'de> for One<'de> {
    type Error = ParamError;

    parse! {
        deserialize_bool visit_bool bool
        deserialize_i8 visit_i8 i8 deserialize_i16 visit_i16 i16
        deserialize_i32 visit_i32 i32 deserialize_i64 visit_i64 i64
        deserialize_i128 visit_i128 i128 deserialize_u128 visit_u128 u128
        deserialize_u8 visit_u8 u8 deserialize_u16 visit_u16 u16
        deserialize_u32 visit_u32 u32 deserialize_u64 visit_u64 u64
        deserialize_f32 visit_f32 f32 deserialize_f64 visit_f64 f64
        deserialize_char visit_char char
    }

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ParamError> {
        visitor.visit_borrowed_str(self.0)
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ParamError> {
        visitor.visit_some(self)
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        visitor: V,
    ) -> Result<V::Value, ParamError> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, ParamError> {
        visitor.visit_enum(IntoDeserializer::<ParamError>::into_deserializer(self.0))
    }

    forward_to_deserialize_any! {
        str string bytes byte_buf unit unit_struct seq tuple tuple_struct map struct
        identifier ignored_any
    }
}

impl<'de> IntoDeserializer<'de, ParamError> for One<'de> {
    type Deserializer = Self;

    fn into_deserializer(self) -> Self {
        self
    }
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

    use super::*;

    fn params(pairs: &[(&str, &str)]) -> Params {
        let pairs = pairs.iter().map(|(n, v)| (n.to_string(), v.to_string()));
        Params(Arc::new(pairs.collect()))
    }

    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(rename_all = "lowercase")]
    enum Kind {
        Note,
    }

    #[derive(Debug, PartialEq, Deserialize)]
    struct Place {
        kind: Kind,
        id: Option<i64>,
    }

    #[test]
    fn values_become_what_is_asked_for() {
        let one = params(&[("id", "7")]);
        assert_eq!(one.read::<i64>().unwrap(), 7);
        assert_eq!(one.read::<u128>().unwrap(), 7);
        assert_eq!(one.read::<(String,)>().unwrap(), ("7".into(),));
        assert_eq!(one.read::<uuid::Uuid>().unwrap_err(), value(&one));
        let two = params(&[("kind", "note"), ("id", "7")]);
        assert_eq!(two.read::<(Kind, u8)>().unwrap(), (Kind::Note, 7));
        assert_eq!(two.read::<Vec<String>>().unwrap(), ["note", "7"]);
        let place = Place {
            kind: Kind::Note,
            id: Some(7),
        };
        assert_eq!(two.read::<Place>().unwrap(), place);
    }

    /// What a UUID says about the only value.
    fn value(params: &Params) -> ParamError {
        let error = uuid::Uuid::parse_str(&params.0[0].1).unwrap_err();
        ParamError::Value(format!("UUID parsing failed: {error}"))
    }

    #[test]
    fn a_bad_value_is_told_apart_from_a_type_that_never_fits() {
        let one = params(&[("id", "x")]);
        assert!(matches!(one.read::<i64>(), Err(ParamError::Value(_))));
        assert!(matches!(one.read::<Kind>(), Err(ParamError::Value(_))));
        assert!(matches!(
            one.read::<(i64, i64)>(),
            Err(ParamError::Mistake(_))
        ));
        let no_kind = params(&[("id", "7")]);
        assert!(matches!(
            no_kind.read::<Place>(),
            Err(ParamError::Mistake(_))
        ));
        assert!(matches!(
            one.read::<Vec<Place>>(),
            Err(ParamError::Mistake(_))
        ));
        let two = params(&[("a", "1"), ("b", "2")]);
        assert!(matches!(two.read::<i64>(), Err(ParamError::Mistake(_))));
        assert!(matches!(two.read::<Kind>(), Err(ParamError::Mistake(_))));
    }
}

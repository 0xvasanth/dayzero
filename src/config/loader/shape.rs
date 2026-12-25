//! What a settings file consists of, before any value is read.

use std::collections::BTreeSet;
use std::fmt;

use serde::Deserialize;
use serde::de::{
    Deserializer, EnumAccess, IgnoredAny, MapAccess, SeqAccess, VariantAccess, Visitor,
};

use crate::config::loader::tree::Kind;

/// The structure of a document and the type of each value. `serde_yaml::Value` would
/// do, except that it refuses whole numbers over 64 bits, which a key can look like.
pub(crate) enum Shape {
    Section(Vec<(String, Shape)>),
    List(Vec<Shape>),
    Value(Kind),
    Tagged,
}

impl Shape {
    /// Everything this document uses that settings files may not. Each comes with its
    /// place, as positions in the sections and lists around it.
    pub(crate) fn problems(&self) -> Vec<(Vec<usize>, String)> {
        let mut found = Vec::new();
        self.collect_problems(&mut Vec::new(), &mut found);
        found
    }

    fn collect_problems(&self, place: &mut Vec<usize>, found: &mut Vec<(Vec<usize>, String)>) {
        let mut seen = BTreeSet::new();
        for (at, (key, child)) in self.children().into_iter().enumerate() {
            place.push(at);
            if key == Some("<<") {
                found.push((
                    place.clone(),
                    "YAML merge keys (<<) are not supported".into(),
                ));
            } else if let Some(key) = key.filter(|key| !seen.insert(*key)) {
                found.push((place.clone(), format!("the key `{key}` is repeated")));
            }
            if matches!(child, Shape::Tagged) {
                found.push((place.clone(), "YAML tags are not supported".into()));
            }
            child.collect_problems(place, found);
            place.pop();
        }
    }

    fn children(&self) -> Vec<(Option<&str>, &Shape)> {
        match self {
            Shape::Section(entries) => entries
                .iter()
                .map(|(key, child)| (Some(key.as_str()), child))
                .collect(),
            Shape::List(items) => items.iter().map(|child| (None, child)).collect(),
            Shape::Value(_) | Shape::Tagged => Vec::new(),
        }
    }

    /// The positions of the keys in `path`, one for each section or list on the way.
    pub(crate) fn place(&self, path: &[String]) -> Option<Vec<usize>> {
        let Some((key, rest)) = path.split_first() else {
            return Some(Vec::new());
        };
        let (at, child) = match self {
            Shape::Section(entries) => {
                let at = entries.iter().position(|(name, _)| name == key)?;
                (at, &entries[at].1)
            }
            Shape::List(items) => {
                let at = key.parse().ok()?;
                (at, items.get(at)?)
            }
            Shape::Value(_) | Shape::Tagged => return None,
        };
        let mut place = vec![at];
        place.extend(child.place(rest)?);
        Some(place)
    }
}

impl<'de> Deserialize<'de> for Shape {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(ShapeVisitor)
    }
}

struct ShapeVisitor;

impl<'de> Visitor<'de> for ShapeVisitor {
    type Value = Shape;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a setting")
    }

    fn visit_unit<E>(self) -> Result<Shape, E> {
        Ok(Shape::Value(Kind::Null))
    }

    fn visit_bool<E>(self, value: bool) -> Result<Shape, E> {
        Ok(Shape::Value(Kind::Bool(value)))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Shape, E> {
        Ok(Shape::Value(Kind::Integer(value.into())))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Shape, E> {
        Ok(Shape::Value(Kind::Integer(value.into())))
    }

    fn visit_i128<E>(self, value: i128) -> Result<Shape, E> {
        Ok(Shape::Value(Kind::Integer(value)))
    }

    fn visit_u128<E>(self, value: u128) -> Result<Shape, E> {
        Ok(Shape::Value(
            i128::try_from(value).map_or(Kind::Text, Kind::Integer),
        ))
    }

    fn visit_f64<E>(self, value: f64) -> Result<Shape, E> {
        Ok(Shape::Value(Kind::Float(value)))
    }

    fn visit_str<E>(self, _: &str) -> Result<Shape, E> {
        Ok(Shape::Value(Kind::Text))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Shape, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = seq.next_element()? {
            items.push(item);
        }
        Ok(Shape::List(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Shape, A::Error> {
        let mut entries = Vec::new();
        while let Some(entry) = map.next_entry()? {
            entries.push(entry);
        }
        Ok(Shape::Section(entries))
    }

    /// How serde_yaml presents a tagged value.
    fn visit_enum<A: EnumAccess<'de>>(self, data: A) -> Result<Shape, A::Error> {
        let (IgnoredAny, value) = data.variant()?;
        let IgnoredAny = value.newtype_variant()?;
        Ok(Shape::Tagged)
    }
}

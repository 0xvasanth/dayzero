//! One node of the merged tree, on its way into the app's type.

use serde::de::{self, Expected, Unexpected, Visitor};
use serde_json::{Map, Value};

use crate::config::loader::fault::Fault;
use crate::config::loader::section::Section;
use crate::config::loader::tree::{Kind, Leaf, Leaves};

/// One node of the merged tree.
#[derive(Clone, Copy)]
pub(crate) struct Setting<'a> {
    pub(crate) node: &'a Value,
    pub(crate) path: &'a [String],
    pub(crate) leaves: &'a Leaves,
}

impl<'a> Setting<'a> {
    pub(crate) fn leaf(&self) -> Option<&'a Leaf> {
        self.leaves.get(self.node)
    }

    pub(crate) fn is_null(&self) -> bool {
        self.leaf()
            .is_some_and(|leaf| matches!(leaf.kind, Kind::Null))
    }

    /// The value's text, or a type error if there is none.
    pub(crate) fn text(&self, expected: &dyn Expected) -> Result<&'a str, Fault> {
        match self.leaf() {
            Some(leaf) if !matches!(leaf.kind, Kind::Null) => Ok(&leaf.text),
            _ => Err(de::Error::invalid_type(self.unexpected(), expected)),
        }
    }

    pub(crate) fn unexpected(&self) -> Unexpected<'static> {
        match self.node {
            Value::Object(_) => Unexpected::Map,
            Value::Array(_) => Unexpected::Seq,
            _ if self.is_null() => Unexpected::Unit,
            _ => Unexpected::Str(""),
        }
    }

    pub(crate) fn section<'de, V: Visitor<'de>>(
        self,
        visitor: V,
        skip_null: bool,
    ) -> Result<V::Value, Fault> {
        match self.node {
            Value::Object(map) => visitor.visit_map(Section::new(self, map, skip_null)),
            _ if self.is_null() => {
                let empty = Map::new();
                visitor.visit_map(Section::new(self, &empty, skip_null))
            }
            _ => Err(de::Error::invalid_type(self.unexpected(), &visitor)),
        }
    }
}

/// The items of a list that a variable supplies, separated by commas.
pub(crate) fn split_list(list: &Leaf, leaves: &mut Leaves) -> Vec<Value> {
    let items = list.text.split(',').map(str::trim);
    items
        .filter(|item| !item.is_empty())
        .map(|item| {
            leaves.add(Leaf {
                text: item.into(),
                ..list.clone()
            })
        })
        .collect()
}

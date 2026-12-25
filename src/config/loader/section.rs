//! Reading the entries of a section or list.

use serde::de::value::StrDeserializer;
use serde::de::{DeserializeSeed, IntoDeserializer, MapAccess, SeqAccess};
use serde_json::{Map, Value};

use crate::config::loader::fault::Fault;
use crate::config::loader::setting::Setting;
use crate::config::loader::tree::Kind;

/// The entries of a section, for a struct or a map.
pub(crate) struct Section<'a> {
    setting: Setting<'a>,
    entries: serde_json::map::Iter<'a>,
    next: Option<(&'a String, &'a Value)>,
    /// A null field of a struct counts as unset, so its default applies.
    skip_null: bool,
}

impl<'a> Section<'a> {
    pub(crate) fn new(setting: Setting<'a>, map: &'a Map<String, Value>, skip_null: bool) -> Self {
        Self {
            setting,
            entries: map.iter(),
            next: None,
            skip_null,
        }
    }

    fn child<T>(
        &self,
        key: &str,
        node: &'a Value,
        read: impl FnOnce(Setting<'_>) -> Result<T, Fault>,
    ) -> Result<T, Fault> {
        let leaves = self.setting.leaves;
        let path = [self.setting.path, &[key.to_string()]].concat();
        read(Setting {
            node,
            path: &path,
            leaves,
        })
        .map_err(|e| e.at(&path))
    }
}

impl<'de> MapAccess<'de> for Section<'_> {
    type Error = Fault;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Fault> {
        let (skip_null, leaves) = (self.skip_null, self.setting.leaves);
        self.next = self.entries.find(|(_, node)| {
            !(skip_null
                && leaves
                    .get(node)
                    .is_some_and(|leaf| matches!(leaf.kind, Kind::Null)))
        });
        let Some((key, node)) = self.next else {
            return Ok(None);
        };
        self.child(key, node, |_| {
            let key: StrDeserializer<'_, Fault> = key.as_str().into_deserializer();
            seed.deserialize(key).map(Some)
        })
    }

    fn next_value_seed<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Result<S::Value, Fault> {
        let Some((key, node)) = self.next.take() else {
            return Err(Fault::invalid("a value was read before its key"));
        };
        self.child(key, node, |setting| seed.deserialize(setting))
    }
}

pub(crate) struct List<'a> {
    setting: Setting<'a>,
    items: std::slice::Iter<'a, Value>,
    index: usize,
}

impl<'a> List<'a> {
    pub(crate) fn new(setting: Setting<'a>, items: &'a [Value]) -> Self {
        Self {
            setting,
            items: items.iter(),
            index: 0,
        }
    }
}

impl<'de> SeqAccess<'de> for List<'_> {
    type Error = Fault;

    fn next_element_seed<S: DeserializeSeed<'de>>(
        &mut self,
        seed: S,
    ) -> Result<Option<S::Value>, Fault> {
        let Some(node) = self.items.next() else {
            return Ok(None);
        };
        let leaves = self.setting.leaves;
        let path = [self.setting.path, &[self.index.to_string()]].concat();
        self.index += 1;
        seed.deserialize(Setting {
            node,
            path: &path,
            leaves,
        })
        .map(Some)
        .map_err(|e| e.at(&path))
    }
}

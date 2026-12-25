//! The values of all sources as one tree.
//!
//! `serde_json::Value` cannot hold a number exactly as it was written or say where a value
//! came from. So a tree holds only sections, lists and, in place of every value, an index
//! into [`Leaves`].

use serde_json::{Map, Value};

use crate::config::loader::names::Path;

/// One value, as written.
#[derive(Clone)]
pub(crate) struct Leaf {
    pub(crate) text: String,
    pub(crate) kind: Kind,
    pub(crate) origin: Origin,
}

/// What the source says a value is.
#[derive(Clone)]
pub(crate) enum Kind {
    /// A variable: always text, whatever it looks like.
    Variable,
    /// A YAML string.
    Text,
    /// A YAML whole number.
    Integer(i128),
    /// A YAML number with a fraction or exponent.
    Float(f64),
    /// A YAML boolean.
    Bool(bool),
    /// A YAML null.
    Null,
}

/// Where a value came from.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Origin {
    /// A settings file, by its position, and the keys that lead to the value there.
    File(usize, Path),
    /// An environment variable.
    Variable(String),
    /// Nowhere: it takes the place of a refused value, so that reading can go on.
    Placeholder,
}

/// Every value from every source.
#[derive(Default)]
pub(crate) struct Leaves(Vec<Leaf>);

impl Leaves {
    /// Stores a value and returns what stands for it in a tree.
    pub(crate) fn add(&mut self, leaf: Leaf) -> Value {
        self.0.push(leaf);
        Value::from(self.0.len() - 1)
    }

    /// The value a tree node stands for, if it is not a section or list.
    pub(crate) fn get(&self, node: &Value) -> Option<&Leaf> {
        self.0.get(usize::try_from(node.as_u64()?).ok()?)
    }

    /// Every value at or below `node`.
    pub(crate) fn below<'a>(&'a self, node: &Value) -> Vec<&'a Leaf> {
        match node {
            Value::Object(map) => map.values().flat_map(|child| self.below(child)).collect(),
            Value::Array(items) => items.iter().flat_map(|child| self.below(child)).collect(),
            leaf => self.get(leaf).into_iter().collect(),
        }
    }
}

/// A tree without any setting.
pub(crate) fn empty() -> Value {
    Value::Object(Map::new())
}

/// Puts one source over another, setting by setting. A list takes the place of a whole list.
pub(crate) fn merge(below: Value, above: Value) -> Value {
    match (below, above) {
        (Value::Object(mut below), Value::Object(above)) => {
            for (key, value) in above {
                let slot = below.entry(key).or_insert(Value::Null);
                *slot = merge(slot.take(), value);
            }
            Value::Object(below)
        }
        (_, above) => above,
    }
}

/// The node at `path`.
pub(crate) fn lookup<'a>(tree: &'a Value, path: &[String]) -> Option<&'a Value> {
    path.iter().try_fold(tree, |node, key| match node {
        Value::Array(items) => items.get(key.parse::<usize>().ok()?),
        node => node.get(key),
    })
}

/// Puts `value` at `path`. Fails if that would mix a value and a section.
pub(crate) fn insert(tree: &mut Value, path: &[String], value: Value) -> Result<(), ()> {
    let Some((key, rest)) = path.split_first() else {
        if tree.is_object() {
            return Err(());
        }
        *tree = value;
        return Ok(());
    };
    let section = tree.as_object_mut().ok_or(())?;
    if rest.is_empty() && !section.contains_key(key) {
        section.insert(key.clone(), value);
        return Ok(());
    }
    insert(section.entry(key).or_insert_with(empty), rest, value)
}

/// Puts `value` at `path`, whatever is there.
pub(crate) fn replace(tree: &mut Value, path: &[String], value: Value) {
    let Some((key, rest)) = path.split_first() else {
        *tree = value;
        return;
    };
    if let Value::Array(items) = tree {
        let item = key.parse::<usize>().ok().and_then(|at| items.get_mut(at));
        if let Some(item) = item {
            replace(item, rest, value);
        }
        return;
    }
    if !tree.is_object() {
        *tree = empty();
    }
    if let Some(section) = tree.as_object_mut() {
        replace(section.entry(key).or_insert_with(empty), rest, value);
    }
}

/// Moves whatever is at `old` to `new`. What `new` already holds wins.
pub(crate) fn rename(tree: &mut Value, old: &[String], new: &[String]) {
    // `log: debug` can become `log.level`, but a `log` section is already new-style.
    let nested = new.starts_with(old);
    if nested && lookup(tree, old).is_some_and(Value::is_object) {
        return;
    }
    let Some(moved) = take(tree, old) else {
        return;
    };
    let mut wrapped = moved;
    for key in new.iter().rev() {
        wrapped = Value::Object(Map::from_iter([(key.clone(), wrapped)]));
    }
    *tree = merge(wrapped, std::mem::take(tree));
}

/// Removes the value at `path`, along with sections that leaves empty.
fn take(tree: &mut Value, path: &[String]) -> Option<Value> {
    let (key, rest) = path.split_first()?;
    let section = tree.as_object_mut()?;
    if rest.is_empty() {
        return section.remove(key);
    }
    let child = section.get_mut(key)?;
    let taken = take(child, rest)?;
    if child.as_object().is_some_and(Map::is_empty) {
        section.remove(key);
    }
    Some(taken)
}

/// Removes the setting at `path` and nothing else.
pub(crate) fn remove(tree: &mut Value, path: &[String]) {
    let Some((key, parent)) = path.split_last() else {
        return;
    };
    let parent = parent.iter().try_fold(tree, |node, key| match node {
        Value::Array(items) => items.get_mut(key.parse::<usize>().ok()?),
        node => node.get_mut(key),
    });
    if let Some(section) = parent.and_then(Value::as_object_mut) {
        section.remove(key);
    }
}

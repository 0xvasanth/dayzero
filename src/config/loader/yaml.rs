//! Reading one settings file.

use std::fmt;
use std::io::ErrorKind;
use std::path::PathBuf;

use serde::Deserialize;
use serde::de::{self, DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};

use crate::config::loader::error::Mistake;
use crate::config::loader::names::Path;
use crate::config::loader::shape::Shape;
use crate::config::loader::tree::{Kind, Leaf, Leaves, Origin};

/// A settings file that could be read.
pub(crate) struct YamlFile {
    path: PathBuf,
    text: String,
    shape: Shape,
}

impl YamlFile {
    /// Reads a file, or returns `None` if it does not exist.
    pub(crate) fn read(path: PathBuf) -> Result<Option<Self>, Vec<Mistake>> {
        let fail = |problem: String| Mistake::File {
            path: path.clone(),
            line: None,
            problem,
        };
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(vec![fail(e.kind().to_string())]),
        };
        // serde_yaml treats a file with only comments as an error.
        let is_blank =
            |line: &str| matches!(line.trim(), "" | "---") || line.trim().starts_with('#');
        let shape = if text.lines().all(is_blank) {
            Shape::Value(Kind::Null)
        } else {
            // serde_yaml's messages can quote the file, so only the position is kept.
            serde_yaml::from_str(&text).map_err(|e: serde_yaml::Error| {
                vec![Mistake::File {
                    path: path.clone(),
                    line: e.location().map(|at| at.line()),
                    problem: "this is not valid YAML".into(),
                }]
            })?
        };
        let shape = match shape {
            Shape::Value(Kind::Null) => Shape::Section(Vec::new()),
            Shape::Section(_) => shape,
            _ => {
                return Err(vec![fail(
                    "the top level must be a mapping of sections".into(),
                )]);
            }
        };
        let file = Self { path, text, shape };
        let problems = file.shape.problems();
        if problems.is_empty() {
            return Ok(Some(file));
        }
        let mistake = |(place, problem): (Vec<usize>, String)| Mistake::File {
            path: file.path.clone(),
            line: file.line(&place),
            problem,
        };
        Err(problems.into_iter().map(mistake).collect())
    }

    /// The file's settings. `number` is what [`Origin::File`] calls this file.
    pub(crate) fn tree(&self, number: usize, leaves: &mut Leaves) -> Result<Value, Mistake> {
        if matches!(&self.shape, Shape::Section(entries) if entries.is_empty()) {
            return Ok(Value::Object(Map::new()));
        }
        let seed = Shaped {
            shape: &self.shape,
            leaves,
            number,
            path: Vec::new(),
        };
        seed.deserialize(serde_yaml::Deserializer::from_str(&self.text))
            .map_err(|e| Mistake::File {
                path: self.path.clone(),
                line: e.location().map(|at| at.line()),
                problem: "this is not valid YAML".into(),
            })
    }

    /// Where the file sets `path`, such as `config/base.yaml:3`.
    pub(crate) fn locate(&self, path: &[String]) -> Option<String> {
        let line = self.line(&self.shape.place(path)?)?;
        Some(format!("{}:{line}", self.path.display()))
    }

    /// The file's name, for a setting that cannot be located.
    pub(crate) fn name(&self) -> String {
        self.path.display().to_string()
    }

    /// The line of a key or list item. serde_yaml gives positions only for errors, so this
    /// reads the text once more and fails there on purpose.
    fn line(&self, place: &[usize]) -> Option<usize> {
        let document = serde_yaml::Deserializer::from_str(&self.text);
        let found = FailAt(place).deserialize(document).err()?;
        Some(found.location()?.line())
    }
}

/// Reads a document again, guided by its shape, to get each value's original text:
/// asked for any type, serde_yaml turns `1e5` into `100000.0`.
struct Shaped<'a> {
    shape: &'a Shape,
    leaves: &'a mut Leaves,
    number: usize,
    path: Path,
}

impl Shaped<'_> {
    fn child<'b>(&'b mut self, key: String, shape: &'b Shape) -> Shaped<'b> {
        Shaped {
            shape,
            leaves: self.leaves,
            number: self.number,
            path: [self.path.as_slice(), &[key]].concat(),
        }
    }
}

impl<'de> DeserializeSeed<'de> for Shaped<'_> {
    type Value = Value;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
        let kind = match self.shape {
            Shape::Section(_) => return deserializer.deserialize_map(self),
            Shape::List(_) => return deserializer.deserialize_seq(self),
            Shape::Value(kind) => kind.clone(),
            Shape::Tagged => return Err(de::Error::custom("tags are not supported")),
        };
        let text = if matches!(kind, Kind::Null) {
            IgnoredAny::deserialize(deserializer)?;
            String::new()
        } else {
            String::deserialize(deserializer)?
        };
        Ok(self.leaves.add(Leaf {
            text,
            kind,
            origin: Origin::File(self.number, self.path),
        }))
    }
}

impl<'de> Visitor<'de> for Shaped<'_> {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the same document as before")
    }

    fn visit_map<A: MapAccess<'de>>(mut self, mut map: A) -> Result<Value, A::Error> {
        let Shape::Section(entries) = self.shape else {
            return Err(de::Error::custom("the document changed shape"));
        };
        let mut out = Map::new();
        for (key, shape) in entries {
            map.next_key::<IgnoredAny>()?;
            let value = map.next_value_seed(self.child(key.clone(), shape))?;
            out.insert(key.clone(), value);
        }
        // Lets the parser see the end of the mapping.
        map.next_key::<IgnoredAny>()?;
        Ok(Value::Object(out))
    }

    fn visit_seq<A: SeqAccess<'de>>(mut self, mut seq: A) -> Result<Value, A::Error> {
        let Shape::List(items) = self.shape else {
            return Err(de::Error::custom("the document changed shape"));
        };
        let mut out = Vec::new();
        for (at, shape) in items.iter().enumerate() {
            out.extend(seq.next_element_seed(self.child(at.to_string(), shape))?);
        }
        seq.next_element::<IgnoredAny>()?;
        Ok(Value::Array(out))
    }
}

/// Walks to a key or list item and refuses it, whatever it is. At the end of the way it is a
/// visitor that accepts nothing, so the error carries the position of what it was given.
struct FailAt<'a>(&'a [usize]);

impl<'de> DeserializeSeed<'de> for FailAt<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for FailAt<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("nothing")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let Some((at, rest)) = self.0.split_first() else {
            return Err(de::Error::custom("found"));
        };
        for _ in 0..*at {
            map.next_entry::<IgnoredAny, IgnoredAny>()?;
        }
        if rest.is_empty() {
            map.next_key_seed(FailAt(&[]))?;
        }
        map.next_key::<IgnoredAny>()?;
        map.next_value_seed(FailAt(rest))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        let Some((at, rest)) = self.0.split_first() else {
            return Err(de::Error::custom("found"));
        };
        for _ in 0..*at {
            seq.next_element::<IgnoredAny>()?;
        }
        seq.next_element_seed(FailAt(rest))?;
        Ok(())
    }
}

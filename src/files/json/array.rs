//! Reading a JSON array item by item.

use std::{
    marker::PhantomData,
    pin::Pin,
    task::{Context, Poll, ready},
};

use futures::Stream;
use serde::de::{DeserializeOwned, IgnoredAny};

use crate::error::is_json;
use crate::files::json::JsonError;
use crate::files::json::error::describe;
use crate::files::json::input::{Input, Source};
use crate::files::json::phase::Phase;

/// The items of a JSON array, read one at a time. A [`Stream`] of `Result<T, JsonError>`.
pub struct JsonArray<'a, T> {
    input: Input<'a>,
    limit: usize,
    /// The field that holds the array, if the document is an object.
    wanted: Option<String>,
    found: bool,
    phase: Phase,
    /// The other fields as JSON text.
    fields: Vec<(String, Vec<u8>)>,
    fields_size: usize,
    /// The field being read.
    key: String,
    /// Of the item being read, from 1.
    item: u64,
    marker: PhantomData<fn() -> T>,
}

enum Step<T> {
    /// The phase changed.
    Next,
    /// More input is needed.
    Read,
    Item(Result<T, JsonError>),
    End,
}

impl<'a, T: DeserializeOwned> JsonArray<'a, T> {
    pub(super) fn new(source: Source<'a>, wanted: Option<String>, limit: usize) -> Self {
        Self {
            input: Input::new(source),
            limit,
            wanted,
            found: false,
            phase: Phase::Start,
            fields: Vec::new(),
            fields_size: 0,
            key: String::new(),
            item: 1,
            marker: PhantomData,
        }
    }

    /// Another field of the object that holds the array, or `None` if it has not been seen.
    /// If the document repeats a field, this is the last one.
    ///
    /// Fields before the array can be read once the first item has arrived, and those after
    /// it once the stream has ended.
    pub fn field<F: DeserializeOwned>(&self, name: &str) -> Result<Option<F>, JsonError> {
        let field = self.fields.iter().rev().find(|(key, _)| key == name);
        let Some((_, json)) = field else {
            return Ok(None);
        };
        let value = serde_json::from_slice(json);
        value.map(Some).map_err(|error| JsonError::Field {
            name: name.to_owned(),
            message: describe(&error),
        })
    }

    fn step(&mut self) -> Result<Step<T>, JsonError> {
        if let Phase::Ended = self.phase {
            return Ok(Step::End);
        }
        let Some(byte) = self.input.peek() else {
            return Ok(match self.phase {
                Phase::Tail if self.input.ended => Step::End,
                _ => Step::Read,
            });
        };
        self.phase = match (self.phase, byte) {
            (Phase::Start, _) if self.wanted.is_none() => Phase::ArrayStart,
            (Phase::Start, b'{') => self.skip(Phase::Key { first: true }),
            (Phase::Start, _) => return self.other_value(self.missing()),
            (Phase::Key { first: true } | Phase::AfterField, b'}') => {
                if !self.found {
                    return Err(self.missing());
                }
                self.skip(Phase::Tail)
            }
            (Phase::Key { .. }, b'"') => {
                let Some(length) = self.input.value(self.limit, self.item)? else {
                    return Ok(Step::Read);
                };
                let key = serde_json::from_slice(self.input.bytes(length));
                self.key = key.map_err(|error| self.input.syntax(describe(&error)))?;
                self.input.consume(length);
                Phase::Colon
            }
            (Phase::Key { .. }, _) => return Err(self.input.syntax("expected a field name")),
            (Phase::Colon, b':') => self.skip(Phase::FieldValue),
            (Phase::Colon, _) => return Err(self.input.syntax("expected `:`")),
            (Phase::FieldValue, _) if self.wanted.as_ref() == Some(&self.key) => {
                if self.found {
                    return Err(JsonError::RepeatedField(self.key.clone()));
                }
                Phase::ArrayStart
            }
            (Phase::FieldValue, _) => {
                let Some(length) = self.input.value(self.limit, self.item)? else {
                    return Ok(Step::Read);
                };
                self.keep_field(length)?;
                Phase::AfterField
            }
            (Phase::AfterField, b',') => self.skip(Phase::Key { first: false }),
            (Phase::AfterField, _) => return Err(self.input.syntax("expected `,` or `}`")),
            (Phase::ArrayStart, b'[') => {
                self.found = true;
                self.skip(Phase::Item { first: true })
            }
            (Phase::ArrayStart, _) => {
                let field = self.wanted.clone();
                return self.other_value(JsonError::NotAnArray { field });
            }
            (Phase::Item { first: true } | Phase::AfterItem, b']') => {
                let next = match self.wanted {
                    Some(_) => Phase::AfterField,
                    None => Phase::Tail,
                };
                self.skip(next)
            }
            (Phase::Item { .. }, _) => {
                let Some(length) = self.input.value(self.limit, self.item)? else {
                    return Ok(Step::Read);
                };
                let item = self.decode(length)?;
                self.input.consume(length);
                self.item += 1;
                self.phase = Phase::AfterItem;
                return Ok(Step::Item(item));
            }
            (Phase::AfterItem, b',') => self.skip(Phase::Item { first: false }),
            (Phase::AfterItem, _) => return Err(self.input.syntax("expected `,` or `]`")),
            (Phase::Tail, _) => {
                return Err(JsonError::TrailingData {
                    offset: self.input.offset,
                });
            }
            (Phase::Ended, _) => Phase::Ended,
        };
        Ok(Step::Next)
    }

    fn missing(&self) -> JsonError {
        JsonError::MissingField(self.wanted.clone().unwrap_or_default())
    }

    /// `error` says that another value is here than the wanted one. What is no value is no JSON.
    fn other_value(&self, error: JsonError) -> Result<Step<T>, JsonError> {
        match self.input.begins_value() {
            None => Ok(Step::Read),
            Some(true) => Err(error),
            Some(false) => Err(self.input.syntax("expected a value")),
        }
    }

    /// Take one byte and go on to `next`.
    fn skip(&mut self, next: Phase) -> Phase {
        self.input.consume(1);
        next
    }

    /// The outer error means that the input is not JSON, so the end of the item is not
    /// known either. The inner one is about this item only.
    fn decode(&self, length: usize) -> Result<Result<T, JsonError>, JsonError> {
        let json = self.input.bytes(length);
        let error = match serde_json::from_slice(json) {
            Ok(item) => return Ok(Ok(item)),
            Err(error) => error,
        };
        // A wrong type is reported before the rest of the item has been looked at.
        serde_json::from_slice::<IgnoredAny>(json)
            .map_err(|error| self.input.syntax(describe(&error)))?;
        Ok(Err(JsonError::Item {
            item: self.item,
            message: describe(&error),
            is_json: is_json(json),
        }))
    }

    fn keep_field(&mut self, length: usize) -> Result<(), JsonError> {
        let json = self.input.bytes(length);
        serde_json::from_slice::<IgnoredAny>(json)
            .map_err(|error| self.input.syntax(describe(&error)))?;
        self.fields_size += self.key.len() + length;
        if self.fields_size > self.limit {
            return Err(self.input.too_large(self.limit, self.item));
        }
        let field = (std::mem::take(&mut self.key), json.to_vec());
        self.fields.push(field);
        self.input.consume(length);
        Ok(())
    }
}

impl<T: DeserializeOwned> Stream for JsonArray<'_, T> {
    type Item = Result<T, JsonError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        let error = loop {
            match this.step() {
                Ok(Step::Next) => {}
                Ok(Step::Item(item)) => return Poll::Ready(Some(item)),
                Ok(Step::End) => {
                    this.phase = Phase::Ended;
                    return Poll::Ready(None);
                }
                Ok(Step::Read) if this.input.ended => {
                    let length = this.input.offset + this.input.unread().len() as u64;
                    break JsonError::Truncated { length };
                }
                Ok(Step::Read) => {
                    if let Err(error) = ready!(this.input.poll_read(cx)) {
                        let item = this.item;
                        break JsonError::Io { item, error };
                    }
                }
                Err(error) => break error,
            }
        };
        this.phase = Phase::Ended;
        Poll::Ready(Some(Err(error)))
    }
}

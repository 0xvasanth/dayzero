//! The unread part of a JSON document, and where the next value in it ends.

use std::{
    io,
    pin::Pin,
    task::{Context, Poll, ready},
};

use tokio::io::{AsyncRead, ReadBuf};

use crate::files::json::JsonError;

const READ_SIZE: usize = 16 * 1024;

pub(super) type Source<'a> = Pin<Box<dyn AsyncRead + Send + 'a>>;

/// The document as it arrives. Only the part that is still needed is in memory.
pub(super) struct Input<'a> {
    source: Source<'a>,
    data: Vec<u8>,
    /// Where the unread part of `data` begins.
    start: usize,
    /// Bytes of the document before that.
    pub(super) offset: u64,
    /// No more will arrive.
    pub(super) ended: bool,
    scan: Scan,
}

impl<'a> Input<'a> {
    pub(super) fn new(source: Source<'a>) -> Self {
        Self {
            source,
            data: Vec::new(),
            start: 0,
            offset: 0,
            ended: false,
            scan: Scan::default(),
        }
    }

    pub(super) fn poll_read(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut chunk = [0; READ_SIZE];
        let mut buffer = ReadBuf::new(&mut chunk);
        ready!(self.source.as_mut().poll_read(cx, &mut buffer))?;
        self.ended = buffer.filled().is_empty();
        self.data.drain(..self.start);
        self.start = 0;
        self.data.extend_from_slice(buffer.filled());
        Poll::Ready(Ok(()))
    }

    pub(super) fn unread(&self) -> &[u8] {
        self.data.get(self.start..).unwrap_or_default()
    }

    pub(super) fn bytes(&self, length: usize) -> &[u8] {
        self.unread().get(..length).unwrap_or_default()
    }

    pub(super) fn consume(&mut self, length: usize) {
        self.start += length;
        self.offset += length as u64;
        self.scan = Scan::default();
    }

    /// The next byte that is not white space.
    pub(super) fn peek(&mut self) -> Option<u8> {
        let is_space = |byte: &&u8| matches!(byte, b' ' | b'\t' | b'\r' | b'\n');
        let spaces = self.unread().iter().take_while(is_space).count();
        if spaces > 0 {
            self.consume(spaces);
        }
        self.unread().first().copied()
    }

    /// Whether the next bytes begin a value of any kind, or `None` if more have to arrive to tell.
    /// Files of another format often begin with a name or with `-`, such as CSV and YAML.
    pub(super) fn begins_value(&self) -> Option<bool> {
        let unread = self.unread();
        let is_word = |word: &&[u8]| {
            let next = unread.get(word.len());
            unread.starts_with(word) && !next.is_some_and(u8::is_ascii_alphanumeric)
        };
        match unread.first()? {
            b'{' | b'[' | b'"' | b'0'..=b'9' => Some(true),
            b'-' if unread.len() < 2 && !self.ended => None,
            b'-' => Some(unread.get(1).is_some_and(u8::is_ascii_digit)),
            // `false` and the byte after it.
            b't' | b'f' | b'n' if unread.len() < 6 && !self.ended => None,
            _ => Some([&b"true"[..], b"false", b"null"].iter().any(is_word)),
        }
    }

    /// The length of the value that starts here, or `None` if its end has not arrived.
    pub(super) fn value(&mut self, limit: usize, item: u64) -> Result<Option<usize>, JsonError> {
        let unread = self.data.get(self.start..).unwrap_or_default();
        let done = self.scan.run(unread);
        if self.scan.length > limit {
            return Err(self.too_large(limit, item));
        }
        if done && self.scan.length == 0 {
            return Err(self.syntax("expected a value"));
        }
        Ok(done.then_some(self.scan.length))
    }

    pub(super) fn syntax(&self, message: impl Into<String>) -> JsonError {
        JsonError::Syntax {
            offset: self.offset,
            message: message.into(),
        }
    }

    pub(super) fn too_large(&self, limit: usize, item: u64) -> JsonError {
        JsonError::TooLarge { item, limit }
    }
}

/// Finds where a value ends without decoding it, going on from where it stopped when more
/// input arrives. `serde_json` checks the value afterwards.
#[derive(Default)]
struct Scan {
    /// Bytes of the value seen so far.
    length: usize,
    /// Open brackets of either kind.
    depth: usize,
    in_string: bool,
    escaped: bool,
}

impl Scan {
    /// Whether the end was found.
    fn run(&mut self, value: &[u8]) -> bool {
        for &byte in value.get(self.length..).unwrap_or_default() {
            if self.in_string {
                self.length += 1;
                match byte {
                    _ if self.escaped => self.escaped = false,
                    b'\\' => self.escaped = true,
                    b'"' => {
                        self.in_string = false;
                        if self.depth == 0 {
                            return true;
                        }
                    }
                    _ => {}
                }
                continue;
            }
            match byte {
                b'"' => self.in_string = true,
                b'{' | b'[' => self.depth += 1,
                b'}' | b']' if self.depth > 1 => self.depth -= 1,
                b'}' | b']' if self.depth == 1 => {
                    self.length += 1;
                    return true;
                }
                // The end of a number or word.
                b',' | b':' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n' if self.depth == 0 => {
                    return true;
                }
                _ => {}
            }
            self.length += 1;
        }
        false
    }
}

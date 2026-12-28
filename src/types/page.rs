//! One page of a longer list.

use serde::{Deserialize, Serialize};

use crate::types::hex::to_hex;
use crate::types::{CursorParams, PageParams};

/// One page of results, for both kinds of pagination.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "openapi",
    derive(schemars::JsonSchema),
    schemars(rename = "PageOf{T}")
)]
pub struct Page<T> {
    /// The items on this page.
    pub items: Vec<T>,
    /// Whether there are items after this page.
    pub has_more: bool,
    /// Items on all pages. Only for numbered pages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    /// The `cursor` to ask for the next page with. Only for cursors, and only when there
    /// is a next page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

impl<T> Page<T> {
    /// A numbered page, given how many items there are in all.
    pub fn numbered<const MAX: u32, const DEFAULT: u32>(
        items: Vec<T>,
        params: &PageParams<MAX, DEFAULT>,
        total: u64,
    ) -> Self {
        let seen = params.offset() + items.len() as u64;
        Self {
            // A page past the end has nothing after it, whatever the total says.
            has_more: !items.is_empty() && seen < total,
            items,
            total: Some(total),
            next_cursor: None,
        }
    }

    /// A page from up to [`fetch_limit`](CursorParams::fetch_limit) rows. The extra row is
    /// dropped, and `cursor_of` makes the next cursor from the last one that stays.
    ///
    /// A cursor that cannot be written as JSON is a programming mistake. It is logged, and
    /// the page then has `has_more` but no `next_cursor`.
    pub fn from_cursor<C: Serialize, const MAX: u32, const DEFAULT: u32>(
        mut rows: Vec<T>,
        params: &CursorParams<C, MAX, DEFAULT>,
        cursor_of: impl FnOnce(&T) -> C,
    ) -> Self {
        let size = params.size as usize;
        let has_more = rows.len() > size;
        rows.truncate(size);
        let last = rows.last().filter(|_| has_more);
        let next_cursor = last.and_then(|last| match serde_json::to_vec(&cursor_of(last)) {
            Ok(json) => Some(to_hex(&json)),
            Err(error) => {
                tracing::error!(%error, "the pagination cursor cannot be written as JSON");
                None
            }
        });
        Self {
            items: rows,
            has_more,
            total: None,
            next_cursor,
        }
    }

    /// Convert the items, for example from database rows to a response type.
    pub fn map<U>(self, convert: impl FnMut(T) -> U) -> Page<U> {
        Page {
            items: self.items.into_iter().map(convert).collect(),
            has_more: self.has_more,
            total: self.total,
            next_cursor: self.next_cursor,
        }
    }
}

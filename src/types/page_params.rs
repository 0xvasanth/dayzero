//! Which page the caller asks for.

use serde::Deserialize;
use serde::de::{DeserializeOwned, Deserializer, Error};

use crate::types::hex::from_hex;
use crate::types::number::Number;

/// `page` and `size` query parameters, for numbered pages.
///
/// The first page is 1. A `size` above `MAX`, a zero or anything else that is not a number
/// is an error naming the limit; a missing or empty one takes its default. Set your own
/// limits as `PageParams<500, 50>`.
///
/// ```
/// use dayzero::types::{Page, PageParams};
///
/// let params: PageParams = serde_json::from_str(r#"{"page": 3, "size": 2}"#)?;
/// assert_eq!((params.limit(), params.offset()), (2, 4));
///
/// let page = Page::numbered(vec!["e"], &params, 5);
/// assert!(!page.has_more);
/// # Ok::<(), serde_json::Error>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageParams<const MAX: u32 = 100, const DEFAULT: u32 = 20> {
    page: u32,
    size: u32,
}

impl<const MAX: u32, const DEFAULT: u32> Default for PageParams<MAX, DEFAULT> {
    fn default() -> Self {
        Self::new(1, DEFAULT)
    }
}

impl<const MAX: u32, const DEFAULT: u32> PageParams<MAX, DEFAULT> {
    /// Build one in code. Values out of range are moved into it.
    pub fn new(page: u32, size: u32) -> Self {
        Self {
            page: page.max(1),
            size: size.clamp(1, MAX.max(1)),
        }
    }

    /// The page number, from 1.
    pub fn page(&self) -> u32 {
        self.page
    }

    /// Items per page, for the `limit` of a query.
    pub fn limit(&self) -> u64 {
        u64::from(self.size)
    }

    /// Items before this page, for the `offset` of a query. The largest pages stop at
    /// [`i64::MAX`], because Postgres takes no larger number. It still reads every skipped row,
    /// so prefer [`CursorParams`] for large tables.
    pub fn offset(&self) -> u64 {
        let skipped = u64::from(self.page - 1) * self.limit();
        skipped.min(i64::MAX as u64)
    }
}

/// `cursor` and `size` query parameters, for reading on from an earlier item.
///
/// `C` is your own type holding the sort key of the last item. To clients the cursor is
/// opaque text, but it is not encrypted or signed: they can read and change it. Put
/// nothing secret in it, and check permissions as for any other input.
///
/// `size` follows the same rules as in [`PageParams`]. See the [module](crate::types) for
/// an example.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CursorParams<C, const MAX: u32 = 100, const DEFAULT: u32 = 20> {
    cursor: Option<C>,
    pub(super) size: u32,
}

impl<C, const MAX: u32, const DEFAULT: u32> Default for CursorParams<C, MAX, DEFAULT> {
    fn default() -> Self {
        Self::new(None, DEFAULT)
    }
}

impl<C, const MAX: u32, const DEFAULT: u32> CursorParams<C, MAX, DEFAULT> {
    /// Build one in code. A size out of range is moved into it.
    pub fn new(cursor: Option<C>, size: u32) -> Self {
        Self {
            cursor,
            size: size.clamp(1, MAX.max(1)),
        }
    }

    /// Where to read on from, or `None` for the first page.
    pub fn cursor(&self) -> Option<&C> {
        self.cursor.as_ref()
    }

    /// One more than the page size, for the `limit` of a query. The extra item tells
    /// [`Page::from_cursor`](crate::types::Page::from_cursor) whether there is a next page.
    pub fn fetch_limit(&self) -> u64 {
        u64::from(self.size) + 1
    }
}

/// The parameters as sent. serde cannot derive for const generics, so the public types
/// are made from this one.
#[derive(Deserialize)]
struct Raw {
    #[serde(default)]
    page: Number,
    #[serde(default)]
    size: Number,
    #[serde(default)]
    cursor: String,
}

impl<'de, const MAX: u32, const DEFAULT: u32> Deserialize<'de> for PageParams<MAX, DEFAULT> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Raw::deserialize(deserializer)?;
        Ok(Self {
            page: raw.page.within("page", u32::MAX, 1)?,
            size: raw.size.within("size", MAX, DEFAULT)?,
        })
    }
}

impl<'de, C, const MAX: u32, const DEFAULT: u32> Deserialize<'de> for CursorParams<C, MAX, DEFAULT>
where
    C: DeserializeOwned,
{
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Raw::deserialize(deserializer)?;
        let cursor = (!raw.cursor.is_empty()).then(|| {
            from_hex(&raw.cursor)
                .and_then(|json| serde_json::from_slice(&json).ok())
                .ok_or_else(|| D::Error::custom("cursor is not valid, start again without one"))
        });
        Ok(Self {
            cursor: cursor.transpose()?,
            size: raw.size.within("size", MAX, DEFAULT)?,
        })
    }
}

//! Identifiers, timestamps and pagination.
//!
//! ```
//! use dayzero::types::{format_rfc3339, parse_rfc3339, random_id, time_ordered_id};
//!
//! let invite_code = random_id();
//! let order_id = time_ordered_id();
//! assert_ne!(invite_code, order_id);
//!
//! let created = parse_rfc3339("2026-12-24T10:00:00+05:30")?;
//! assert_eq!(format_rfc3339(created), "2026-12-24T04:30:00Z");
//! # Ok::<(), dayzero::types::TimeError>(())
//! ```
//!
//! # Pagination
//!
//! [`PageParams`] is for numbered pages and [`CursorParams`] for "everything after this
//! item", which stays fast and steady on large tables. Both come from query parameters
//! and both answer with a [`Page`].
//!
//! ```
//! use dayzero::types::{CursorParams, Page};
//! use serde::{Deserialize, Serialize};
//!
//! #[derive(Clone, Serialize)]
//! struct Note { id: i64, title: String }
//!
//! // The sort key of the last item seen. It must identify one item.
//! #[derive(Serialize, Deserialize)]
//! struct After { id: i64 }
//!
//! /// `GET /notes?size=50&cursor=...`
//! fn list(params: CursorParams<After>, table: &[Note]) -> Page<Note> {
//!     let after = params.cursor().map_or(0, |after| after.id);
//!     // SELECT * FROM notes WHERE id > $after ORDER BY id LIMIT $fetch_limit
//!     let rows = table.iter().filter(|note| note.id > after);
//!     let rows = rows.take(params.fetch_limit() as usize).cloned().collect();
//!     Page::from_cursor(rows, &params, |last| After { id: last.id })
//! }
//! ```

pub(crate) mod hex;
mod id;
mod number;
mod page;
mod page_params;
#[cfg(feature = "openapi")]
mod page_schema;
mod time;

pub use id::{random_id, random_id_of, time_ordered_id};
pub use page::Page;
pub use page_params::{CursorParams, PageParams};
pub use time::{TimeError, format_rfc3339, parse_rfc3339, parse_unix};

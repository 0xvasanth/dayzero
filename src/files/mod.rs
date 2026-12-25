//! Large data files, read and written one record at a time.

#[cfg(feature = "csv")]
pub mod csv;
#[cfg(any(feature = "csv", feature = "json"))]
pub(crate) mod decode;
#[cfg(any(feature = "csv", feature = "json"))]
pub(crate) mod file;
#[cfg(feature = "json")]
pub mod json;

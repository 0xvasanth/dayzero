//! Conditions for a call, and what a new object starts with.

use std::collections::BTreeMap;

use jiff::Timestamp;
use serde::Serialize;

/// Limits what a call may act on. See [`Gcs::when`](crate::storage::Gcs::when).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Conditions {
    /// Read or delete this version, instead of the live one. Not for uploads.
    pub generation: Option<i64>,
    /// Act only if this is the live version. 0 means that the object must not exist.
    pub if_generation: Option<i64>,
    /// Act only if the metadata has this version.
    pub if_metageneration: Option<i64>,
}

impl Conditions {
    pub(super) fn query(self) -> Vec<(&'static str, String)> {
        [
            ("generation", self.generation),
            ("ifGenerationMatch", self.if_generation),
            ("ifMetagenerationMatch", self.if_metageneration),
        ]
        .into_iter()
        .filter_map(|(name, value)| Some((name, value?.to_string())))
        .collect()
    }
}

/// What to store with a new object. A plain content type, such as `"image/png"`, converts
/// into this.
///
/// ```
/// use dayzero::storage::gcs::NewObject;
///
/// let new = NewObject {
///     cache_control: Some("public, max-age=3600".into()),
///     ..NewObject::from("image/png")
/// };
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NewObject {
    /// `Content-Type` to serve it with.
    pub content_type: String,
    /// `Cache-Control` to serve it with.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_control: Option<String>,
    /// `Content-Disposition` to serve it with.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_disposition: Option<String>,
    /// Your own names and values.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub metadata: BTreeMap<String, String>,
}

impl From<&str> for NewObject {
    fn from(content_type: &str) -> Self {
        Self {
            content_type: content_type.into(),
            ..Self::default()
        }
    }
}

/// Changes to an object's metadata. What is `None` or not named stays as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectUpdate {
    /// `Content-Type` to serve it with.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    /// `Cache-Control` to serve it with.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_control: Option<String>,
    /// `Content-Disposition` to serve it with.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_disposition: Option<String>,
    /// Your own names and values. A value of `None` removes the name.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub metadata: BTreeMap<String, Option<String>>,
}

/// What Cloud Storage knows about an object.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ObjectInfo {
    /// Object key.
    pub key: String,
    /// Size in bytes.
    pub size: u64,
    /// Content type.
    pub content_type: Option<String>,
    /// `Cache-Control` it is served with.
    pub cache_control: Option<String>,
    /// `Content-Disposition` it is served with.
    pub content_disposition: Option<String>,
    /// Your own names and values.
    pub metadata: BTreeMap<String, String>,
    /// Identifies this state of the object.
    pub etag: Option<String>,
    /// Version of the contents, for [`Conditions`].
    pub generation: i64,
    /// Version of the metadata, for [`Conditions`]. Some emulators leave it out.
    pub metageneration: Option<i64>,
    /// MD5 of the contents, as base64. Composite objects have none.
    pub md5: Option<String>,
    /// When the object or its metadata was last written.
    pub last_modified: Option<Timestamp>,
    pub(super) crc32c: Option<u32>,
}

/// One page of a listing.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ObjectPage {
    /// The objects, ordered by key.
    pub objects: Vec<ObjectInfo>,
    /// Pass this as `cursor` to get the next page. `None` on the last page.
    pub next: Option<String>,
}

//! What a handler can ask for, one file per kind.

mod body;
mod caller;
mod clients;
mod cookies;
mod deref;
mod extension;
mod form;
mod json;
mod parts;
mod path;
mod query;
mod start;
mod state;
mod upload;
#[cfg(feature = "validator")]
mod valid_form;
#[cfg(feature = "validator")]
mod valid_json;
#[cfg(feature = "validator")]
mod valid_params;

pub use body::BodyLimit;
pub use caller::Token;
pub(crate) use caller::{WhoIsCalling, who_is_calling};
pub use clients::HasSection;
pub use cookies::Cookies;
pub use extension::Extension;
pub use form::Form;
pub use json::Json;
pub use parts::Peer;
pub use path::Path;
pub use query::Query;
pub use state::State;
pub use upload::{FormField, FormFile, Upload};
#[cfg(feature = "validator")]
pub use valid_form::ValidForm;
#[cfg(feature = "validator")]
pub use valid_json::ValidJson;
#[cfg(feature = "validator")]
pub use valid_params::{ValidPath, ValidQuery};

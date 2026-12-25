//! Who and what the current work is for. Logs, jobs and the database read the same facts.

mod caller;
mod request_id;

pub use caller::Caller;
pub use request_id::{REQUEST_ID_HEADER, RequestId};

//! What requests and answers look like. A row of the database never leaves the app as it is, so a
//! new column is not public by accident.
//!
//! The rules of `validate` check each request, and the description of the API shows them.

pub mod notes;
pub mod users;

//! What happens at each address. A handler reads its arguments, calls a service or a client, and
//! answers.

pub mod notes;
pub mod users;

/// For everyone who opens the address of the app in a browser.
pub async fn welcome() -> &'static str {
    "This app keeps notes. What it can do is at /openapi.json."
}

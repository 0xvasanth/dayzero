//! What a test needs: the app without a port, and checks that keep an app to its own structure.

mod app;
mod databases;
#[cfg(any(feature = "seaorm", feature = "toasty"))]
mod new_database;
mod request;
mod response;
#[cfg(feature = "arch")]
pub mod structure;

pub use app::{RunningApp, TestApp};
pub use request::TestRequest;
pub use response::TestResponse;

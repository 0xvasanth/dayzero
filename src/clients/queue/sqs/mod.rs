//! Jobs in Amazon SQS.

mod calls;
mod check;
mod error;
mod lease;
mod queue;
mod send_back;

pub use queue::SqsQueue;

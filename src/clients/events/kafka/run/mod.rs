//! The loop behind [`KafkaConsumer::run`](super::KafkaConsumer::run).
//!
//! Each assigned partition has its own queue in the client and its own future here, which
//! handles one message at a time. One task drives them all, along with commits and
//! rebalances, so those cannot interleave: a partition is only given up after its future
//! has ended and its offset is committed. Handlers run as separate tasks.
//!
//! - `group`: the loop, which starts and stops partitions.
//! - `changes`: partitions that the group gives and takes.
//! - `partitions`: the partitions in work.
//! - `processor`: the messages of one partition, in order.
//! - `dead_letters`: messages that are given up on.
//! - `commits`: messages that are done.

mod changes;
mod commits;
mod dead_letters;
mod group;
mod partitions;
mod processor;

use std::time::Duration;

use futures::future::BoxFuture;

pub(super) use group::run;

use super::message::RawMessage;

/// The shortest pause of what is tried until it works. The settings can say 0 for the messages,
/// and a broker that refuses would then be asked a thousand times a second.
const SHORTEST_PAUSE: Duration = Duration::from_millis(100);

/// Starts to handle a message, or says why its payload does not decode. The future ends
/// with the text of the handler's error or panic.
pub(super) type Handle = Box<
    dyn Fn(&RawMessage) -> Result<BoxFuture<'static, Result<(), String>>, String> + Send + Sync,
>;

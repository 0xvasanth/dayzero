//! Whether the database answers Toasty.

use ::toasty::Db;

use crate::runtime::HealthCheck;

/// A health check named `database` that asks the database for an answer.
///
/// It uses a connection of the pool, so it also fails when none becomes free in time. Toasty
/// itself waits forever once the network goes silent, and the time limit of the check ends that.
pub fn health(db: &Db) -> HealthCheck {
    let db = db.clone();
    HealthCheck::new("database", move || {
        let mut db = db.clone();
        // Toasty has no function that only asks, so this is a transaction with nothing in it.
        async move { db.transaction().await?.commit().await }
    })
}

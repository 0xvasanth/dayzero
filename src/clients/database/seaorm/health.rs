//! Whether the database answers SeaORM.

use sea_orm::DbConn;

use crate::runtime::HealthCheck;

/// A health check named `database` that asks the database for an answer.
///
/// It uses a connection of the pool, so it also fails when none becomes free in time.
pub fn health(db: &DbConn) -> HealthCheck {
    let db = db.clone();
    HealthCheck::new("database", move || {
        let db = db.clone();
        async move { db.ping().await }
    })
}

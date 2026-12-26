//! Opening the database for Toasty.

use std::any::TypeId;
use std::time::Duration;

use ::toasty::{Db, schema::ModelSet};

use crate::clients::database::DatabaseError;
use crate::clients::database::ready::limit;
use crate::clients::database::toasty::driver::LazyDriver;
use crate::clients::database::toasty::health;
use crate::clients::{Connected, Planned, Unasked};
use crate::config::DatabaseConfig;

/// How often the pool asks an unused connection for an answer, so that one that went silent is
/// replaced before a request needs it.
const PING_EVERY: Duration = Duration::from_secs(15);

/// Open the database for Toasty. `models` is usually `toasty::models!(crate::*)`.
///
/// The result is a pool that Toasty shares between all its clones. Its settings are described in
/// [`DatabaseConfig`]. For up to `connect_timeout_secs`, this waits for a database that is still
/// starting. With `required: false` it does not ask the database at all, and the pool connects
/// when it is used.
///
/// Neither an error nor the result shows the password.
///
/// When the network goes silent, the next call on such a connection fails after a few seconds, and
/// the pool replaces it. A query that is already running then fails after `query_timeout_secs`. A
/// limit around the call, such as the one for requests, ends the wait sooner, but the connection
/// is only replaced after that time.
pub async fn connect(config: &DatabaseConfig, models: ModelSet) -> Result<Db, DatabaseError> {
    let driver = LazyDriver::new(config).await?;
    if config.required {
        // The pool does not say why it cannot connect, so one connection is tried before.
        drop(driver.open(config).await?);
    }
    let mut builder = Db::builder();
    builder
        .models(models)
        .max_pool_size(usize::try_from(config.pool_size).unwrap_or(usize::MAX))
        .pool_wait_timeout(Some(config.connect_timeout()))
        .pool_health_check_interval(Some(PING_EVERY))
        .pool_max_connection_idle_time(limit(config.idle_timeout_secs))
        .pool_max_connection_lifetime(limit(config.max_lifetime_secs));
    let built = builder.build(driver).await;
    // It has not connected yet, so only the models can be wrong.
    built.map_err(|error| DatabaseError::Models(error.into()))
}

/// Open it at start, if the app uses Toasty.
pub(crate) fn plan(name: &str, section: DatabaseConfig, models: Option<ModelSet>) -> Planned {
    let kinds = [TypeId::of::<Db>()];
    let planned = Planned::new("database", name, kinds, move |name| async move {
        let missing = "the app uses Toasty, which has to know its models: add \
                       `App::models(toasty::models!(crate::*))`";
        let models = models.ok_or(missing)?;
        let db = connect(&section, models).await;
        let db = db.map_err(|error| error.to_string())?;
        let check = health(&db).required(section.required);
        Ok::<_, String>(Connected::client(&name, db).health(check))
    });
    planned.unasked(Unasked::LeaveOut)
}

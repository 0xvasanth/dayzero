//! What the clients still have to do when the app stops.

use std::any::TypeId;

use crate::clients::Clients;
#[cfg(feature = "seaorm")]
use crate::clients::database::seaorm;
#[cfg(feature = "kafka")]
use crate::kafka::KafkaProducer;
use crate::runtime::Shutdown;

/// Send what is waiting and close the connections, after everything of the app's own has ended.
#[allow(unused_variables, reason = "only features have something to close")]
pub(crate) fn close_on(shutdown: &Shutdown, clients: &Clients) {
    #[cfg(feature = "seaorm")]
    seaorm::close_on(shutdown, clients);
    #[cfg(feature = "kafka")]
    for producer in clients.all::<KafkaProducer>() {
        producer.flush_on_shutdown(shutdown);
    }
}

/// The same for the client of the type `kind` that the app has just added itself. What it builds
/// from this one afterwards ends first.
#[allow(unused_variables, reason = "only features have something to close")]
pub(crate) fn close_own_on(shutdown: &Shutdown, clients: &Clients, kind: TypeId) {
    #[cfg(feature = "seaorm")]
    seaorm::close_own_on(shutdown, clients, kind);
    #[cfg(feature = "kafka")]
    if kind == TypeId::of::<KafkaProducer>() {
        let producer = clients.try_get::<KafkaProducer>();
        producer.inspect(|producer| producer.flush_on_shutdown(shutdown));
    }
}

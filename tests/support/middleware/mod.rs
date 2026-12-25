//! Sends requests to routes without a port, for the tests of what runs around them.
#![allow(dead_code, unreachable_pub, unused_imports)]

#[path = "../calls/mod.rs"]
mod calls;

pub use calls::{Reply, call, send};
use dayzero::config::{Config, Environment, ServerConfig};
use dayzero::server::routes::Service;
use dayzero::{Clients, Request, Routes};

/// The routes with the standard layers around them.
pub fn app(routes: Routes) -> Service {
    app_with(ServerConfig::default(), Clients::default(), routes)
}

pub fn app_with(server: ServerConfig, mut clients: Clients, routes: Routes) -> Service {
    clients.insert(Config {
        environment: Environment::new("test"),
        server,
        ..Default::default()
    });
    routes.connect(&clients).unwrap()
}

pub fn request(method: &str, uri: &str, headers: &[(&str, &str)], body: &str) -> Request {
    calls::request(method, uri, headers, body.to_owned())
}

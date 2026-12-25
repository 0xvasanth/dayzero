//! Settings that cannot work, and the connections to the servers.

use std::{io, time::Duration};

use ::clickhouse::{Client, Compression};
use hyper_rustls::HttpsConnectorBuilder;
use hyper_util::client::legacy::{Client as HttpClient, connect::HttpConnector};
use hyper_util::rt::TokioExecutor;

use crate::clients::analytics::clickhouse::ClickHouseError;
use crate::config::ClickHouseConfig;
use crate::config::checks::LONGEST_SECS;
use crate::config::clickhouse::check_urls;

const TCP_KEEPALIVE: Duration = Duration::from_secs(60);
/// ClickHouse closes idle connections after 3 seconds in older versions, 10 in newer ones.
const IDLE_TIMEOUT: Duration = Duration::from_secs(2);

/// The checks for settings that were written in code, and so not checked while read.
pub(super) fn check(config: &ClickHouseConfig) -> Result<(), ClickHouseError> {
    for (name, value) in [
        ("connect_timeout_secs", config.connect_timeout_secs),
        ("query_timeout_secs", config.query_timeout_secs),
        ("write_timeout_secs", config.write_timeout_secs),
    ] {
        if !(1..=LONGEST_SECS).contains(&value) {
            let message = format!("{name} must be from 1 to {LONGEST_SECS}");
            return Err(ClickHouseError::InvalidConfig(message));
        }
    }
    check_urls(&config.urls).map_err(ClickHouseError::InvalidConfig)
}

/// A client with everything that is the same for all servers.
pub(super) fn client(config: &ClickHouseConfig) -> Result<Client, ClickHouseError> {
    let compression = match config.compression {
        true => Compression::Lz4,
        false => Compression::None,
    };
    let client = http_client(config)?
        .with_database(&config.database)
        .with_user(&config.username)
        .with_password(&config.password)
        .with_compression(compression);
    let settings = config.settings.iter();
    Ok(settings.fold(client, |client, (name, value)| {
        client.with_setting(name, value)
    }))
}

fn http_client(config: &ClickHouseConfig) -> Result<Client, ClickHouseError> {
    let mut connector = HttpConnector::new();
    connector.enforce_http(false);
    connector.set_nodelay(true);
    connector.set_keepalive(Some(TCP_KEEPALIVE));
    connector.set_connect_timeout(Some(Duration::from_secs(config.connect_timeout_secs)));

    let mut builder = HttpClient::builder(TokioExecutor::new());
    builder.pool_idle_timeout(IDLE_TIMEOUT);
    // Loading certificates takes time and can fail, so only when they are needed.
    if !config.urls.iter().any(|url| url.starts_with("https://")) {
        return Ok(Client::with_http_client(builder.build(connector)));
    }
    let provider = rustls::crypto::aws_lc_rs::default_provider();
    let connector = HttpsConnectorBuilder::new()
        .with_provider_and_native_roots(provider)
        .map_err(|error: io::Error| {
            let message = format!("urls: https needs the system's certificates: {error}");
            ClickHouseError::InvalidConfig(message)
        })?
        .https_or_http()
        .enable_http1()
        .wrap_connector(connector);
    Ok(Client::with_http_client(builder.build(connector)))
}

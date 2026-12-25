//! What the settings describe, service by service.
//!
//! This is the one list of the services that connect by themselves. The database is not here,
//! because only the app knows its ORM: see
//! [`database::plan`](crate::clients::database::plan).

use std::any::TypeId;
use std::collections::BTreeMap;
use std::iter;
use std::sync::Arc;

use crate::clients::cdn::Cdn;
use crate::clients::email::Email;
use crate::clients::encryption::Encryption;
use crate::clients::queue::Queue;
use crate::clients::storage::Storage;
use crate::clients::{Connected, Planned, missing_feature};
use crate::config::{
    CdnConfig, CdnKind, Config, EmailConfig, EmailKind, EncryptionConfig, EncryptionKind,
    HttpConfig, QueueConfig, QueueKind, StorageConfig, StorageKind,
};

/// Everything the settings describe, apart from the app's database.
pub(crate) fn plan(config: &Config) -> Vec<Planned> {
    let config = &Arc::new(config.clone());
    let mut planned = Vec::new();
    planned.extend(
        config
            .queue
            .iter()
            .map(|section| queue("", section, config)),
    );
    if let Some(main) = &config.storage {
        let sections = with_named(main, &main.named);
        planned.extend(sections.map(|(name, section)| storage(name, section, config)));
    }
    planned.extend(
        config
            .email
            .iter()
            .map(|section| email("", section, config)),
    );
    planned.extend(
        config
            .encryption
            .iter()
            .map(|section| encryption("", section, config)),
    );
    planned.extend(config.cdn.iter().map(|section| cdn("", section, config)));
    #[cfg(feature = "redis")]
    planned.extend(redis::plan(config));
    #[cfg(feature = "kafka")]
    planned.extend(kafka(config));
    #[cfg(feature = "clickhouse")]
    planned.extend(clickhouse(config));
    #[cfg(feature = "http")]
    planned.push(http(config));
    #[cfg(feature = "gcp")]
    planned.push(gcp(config));
    planned.extend(left_out(config));
    planned
}

/// The sections whose clients are not part of this build.
fn left_out(config: &Config) -> impl Iterator<Item = Planned> {
    let kafka = !cfg!(feature = "kafka") && config.kafka.is_some();
    let clickhouse = !cfg!(feature = "clickhouse") && config.clickhouse.is_some();
    let http = !cfg!(feature = "http") && config.http != HttpConfig::default();
    let without_redis = !cfg!(feature = "redis");
    let sections = [
        ("redis", "redis", without_redis && config.redis.is_some()),
        ("cache", "redis", without_redis && config.cache.is_some()),
        ("kafka", "kafka", kafka),
        ("clickhouse", "clickhouse", clickhouse),
        ("http", "http", http),
    ];
    let mut left_out = Vec::from(sections);
    left_out.retain(|(.., is_left_out)| *is_left_out);
    let left_out = left_out.into_iter();
    left_out.map(|(section, feature, _)| {
        let reason = format!(
            "the settings have a section `{section}`, but dayzero was built without its feature: \
             add `{feature}`"
        );
        Planned::unknown(section, "", reason)
    })
}

/// The main section, which has no name, and then those under `named`.
pub(crate) fn with_named<'a, T>(
    main: &'a T,
    named: &'a BTreeMap<String, T>,
) -> impl Iterator<Item = (&'a str, &'a T)> {
    let named = named.iter().map(|(name, section)| (name.as_str(), section));
    iter::once(("", main)).chain(named)
}

/// A service with a choice of providers, written as
/// `section: Client, Settings, Kind { Provider: "feature" => the provider's own client }`.
macro_rules! service {
    ($section:ident: $client:ty, $settings:ty, $kind:ident {
        $($provider:ident $(: $feature:literal $(=> $own:ty)?)?,)*
    }) => {
        fn $section(name: &str, section: &$settings, config: &Arc<Config>) -> Planned {
            let left_out: Option<&str> = match section.provider {
                $($kind::$provider => None$(.or((!cfg!(feature = $feature)).then_some($feature)))?,)*
            };
            #[allow(unused_mut)] // Not every provider has a client of its own.
            let mut kinds = vec![TypeId::of::<$client>()];
            $($($(
                #[cfg(feature = $feature)]
                if section.provider == $kind::$provider {
                    kinds.push(TypeId::of::<$own>());
                }
            )?)?)*
            let (section, config) = (section.clone(), Arc::clone(config));
            let planned = Planned::new(stringify!($section), name, kinds, move |name| async move {
                let client = <$client>::connect(&section, &config).await;
                let client = client.map_err(|error| error.to_string())?;
                let check = client.health().required(section.required);
                let connected = Connected::client(&name, client.clone()).health(check);
                $($($(
                    #[cfg(feature = $feature)]
                    let connected = connected.also(&name, client.provider::<$own>());
                )?)?)*
                Ok::<_, String>(connected)
            });
            match left_out {
                None => planned,
                Some(feature) => {
                    planned.left_out(missing_feature(stringify!($section), feature))
                }
            }
        }
    };
}

service!(queue: Queue, QueueConfig, QueueKind {
    Redis: "redis",
    Sqs: "sqs",
    Memory,
});
service!(storage: Storage, StorageConfig, StorageKind {
    S3: "s3" => crate::storage::S3,
    Gcs: "gcs" => crate::storage::Gcs,
    Disk,
});
service!(email: Email, EmailConfig, EmailKind {
    Ses: "ses" => crate::email::Ses,
});
service!(encryption: Encryption, EncryptionConfig, EncryptionKind {
    AwsKms: "aws-kms" => crate::encryption::AwsKms,
    GcpKms: "gcp-kms" => crate::encryption::GcpKms,
});
service!(cdn: Cdn, CdnConfig, CdnKind {
    CloudFront: "cloudfront" => crate::cdn::CloudFront,
    GcpCdn: "gcp-cdn" => crate::cdn::GcpCdn,
});

/// Redis itself, and the cache in it.
#[cfg(feature = "redis")]
mod redis {
    use super::*;
    use crate::clients::Unasked;
    use crate::clients::cache::Cache;
    use crate::clients::providers::redis::Redis;

    pub(super) fn plan(config: &Arc<Config>) -> Vec<Planned> {
        let redis = config.redis.clone().map(|section| {
            // The cache and the queue open connections of their own.
            let (required, health) = (section.required, Redis::health);
            let connect =
                move || async move { Redis::connect_if_required(&section, required).await };
            Planned::client("redis", required, health, connect).unasked(Unasked::LeaveOut)
        });
        let cache = config.cache.clone().map(|section| {
            let config = Arc::clone(config);
            Planned::client(
                "cache",
                section.required,
                Cache::health,
                move || async move { Cache::connect(&section, &config).await },
            )
        });
        redis.into_iter().chain(cache).collect()
    }
}

#[cfg(feature = "kafka")]
fn kafka(config: &Arc<Config>) -> Option<Planned> {
    use crate::clients::events::kafka::KafkaProducer;

    let section = config.kafka.clone()?;
    let health = KafkaProducer::health;
    Some(Planned::client(
        "kafka",
        section.required,
        health,
        move || async move { KafkaProducer::connect(&section).await },
    ))
}

#[cfg(feature = "clickhouse")]
fn clickhouse(config: &Arc<Config>) -> Option<Planned> {
    use crate::clients::analytics::clickhouse::ClickHouse;

    let section = config.clickhouse.clone()?;
    let health = ClickHouse::health;
    Some(Planned::client(
        "clickhouse",
        section.required,
        health,
        move || async move { ClickHouse::connect(&section).await },
    ))
}

/// Nothing to ask: it only calls the addresses that the app gives it.
#[cfg(feature = "http")]
fn http(config: &Arc<Config>) -> Planned {
    use crate::clients::http::Http;

    let config = Arc::clone(config);
    let kinds = [TypeId::of::<Http>()];
    Planned::new("http", "", kinds, move |name| async move {
        Http::connect(&config.http).map(|http| Connected::client(&name, http))
    })
}

/// Every app with a Google service has the section `gcp`, so its presence says nothing about
/// calls of the app's own.
#[cfg(feature = "gcp")]
fn gcp(config: &Arc<Config>) -> Planned {
    use crate::clients::Unasked;
    use crate::clients::providers::gcp::Gcp;

    let section = config.gcp.clone();
    let connect = move || async move { Gcp::connect(&section).await };
    Planned::client("gcp", false, Gcp::health, connect).unasked(Unasked::LeaveOut)
}

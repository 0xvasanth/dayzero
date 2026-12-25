//! How often the same client or caller may come.

#[cfg(feature = "redis")]
#[path = "support/clients/mod.rs"]
mod clients;
#[path = "support/middleware/mod.rs"]
mod support;

use std::time::Duration;

use dayzero::prelude::*;
use dayzero::server::middleware::{Per, RateLimit, rate_limit};
use dayzero::server::routes::Service;
use support::{Reply, app, call};
use tokio::time::advance;

fn by_user() -> Per {
    Per::key(|request| {
        let user = request.headers().get("user")?;
        Some(user.to_str().ok()?.to_owned())
    })
}

fn limited(limit: RateLimit) -> Routes {
    Routes::default()
        .get("/", async || "in", Access::Public)
        .get("/other", async || "in", Access::Public)
        .layer(rate_limit("test", limit, by_user()))
}

fn per_minute(requests: u32) -> RateLimit {
    RateLimit {
        requests,
        ..Default::default()
    }
}

async fn visit(app: &Service, user: &str) -> Reply {
    call(app, "GET", "/", &[("user", user)]).await
}

#[tokio::test(start_paused = true)]
async fn requests_over_the_limit_get_429_until_time_has_passed() {
    let app = app(limited(per_minute(3)));
    for remaining in ["2", "1", "0"] {
        let reply = visit(&app, "ann").await;
        assert_eq!(reply.status, 200);
        assert_eq!(reply.header("ratelimit-limit"), "3");
        assert_eq!(reply.header("ratelimit-remaining"), remaining);
    }
    let refused = visit(&app, "ann").await;
    assert_eq!(refused.refusal(), (429, "RATE_LIMITED".into()));
    assert_eq!(refused.header("retry-after"), "20");
    assert_eq!(refused.header("ratelimit-reset"), "60");
    assert_eq!(refused.header("ratelimit-remaining"), "0");
    assert_eq!(
        visit(&app, "bob").await.status,
        200,
        "others are not affected"
    );

    // Waiting as told is enough, and refused requests did not count.
    advance(Duration::from_secs(20)).await;
    assert_eq!(visit(&app, "ann").await.status, 200);
    assert_eq!(visit(&app, "ann").await.status, 429);
    advance(Duration::from_secs(60)).await;
    assert_eq!(visit(&app, "ann").await.header("ratelimit-remaining"), "2");
}

#[tokio::test]
async fn the_routes_of_a_group_share_one_limit() {
    let app = app(limited(per_minute(1)));
    let ann = [("user", "ann")];
    assert_eq!(call(&app, "GET", "/", &ann).await.status, 200);
    assert_eq!(call(&app, "GET", "/other", &ann).await.status, 429);
}

#[tokio::test(start_paused = true)]
async fn requests_without_a_key_are_counted_together() {
    let app = app(limited(per_minute(1)));
    assert_eq!(call(&app, "GET", "/", &[]).await.status, 200);
    assert_eq!(call(&app, "GET", "/", &[]).await.status, 429);
    let reply = visit(&app, "unknown").await;
    assert_eq!(reply.status, 200, "a key cannot pose as none");
}

#[tokio::test(start_paused = true)]
async fn with_two_limits_the_headers_are_of_the_tighter_one() {
    for (inner, outer) in [(2, 100), (100, 2)] {
        let outer = rate_limit("outer", per_minute(outer), Per::client());
        let app = app(limited(per_minute(inner)).layer(outer));
        let reply = visit(&app, "ann").await;
        assert_eq!(reply.header("ratelimit-limit"), "2");
        assert_eq!(reply.header("ratelimit-remaining"), "1");
    }
}

#[tokio::test]
async fn a_limit_per_caller_needs_the_function_that_says_who_is_calling() {
    let limit = rate_limit("callers", per_minute(1), Per::caller());
    let routes = Routes::default()
        .get("/", async || {}, Access::Public)
        .layer(limit);
    let error = routes.connect(&Clients::default()).err().unwrap();
    assert!(error.message.contains("App::caller"), "{}", error.message);
}

/// Counting under the address is better than answering nobody.
#[tokio::test]
async fn requests_are_counted_by_address_while_nobody_can_say_who_is_calling() {
    let mut clients = Clients::default();
    clients.caller(async || {
        let error = Error::unauthorized("the user database is away").with_status(503);
        Err::<Option<Caller>, _>(error)
    });
    let limit = rate_limit("callers", per_minute(1), Per::caller());
    let routes = Routes::default()
        .get("/", async || "in", Access::Public)
        .layer(limit);
    let app = support::app_with(Default::default(), clients, routes);
    assert_eq!(visit(&app, "ann").await.body, "in");
    assert_eq!(visit(&app, "ann").await.status, 429);
}

#[cfg(feature = "redis")]
mod on_redis {
    use dayzero::config::{Loader, RedisConfig, ServerConfig};
    use dayzero::redis::Redis;
    use tokio::time::{Instant, sleep};

    use super::*;

    /// One of several copies of an app, which share a Redis and the name `prefix`.
    async fn copy(url: String, prefix: &str, limit: RateLimit) -> Service {
        let mut clients = Clients::default();
        clients.insert(
            Redis::connect(&RedisConfig {
                url,
                ..Default::default()
            })
            .await
            .unwrap(),
        );
        let server = ServerConfig {
            key_prefix: prefix.into(),
            ..Default::default()
        };
        support::app_with(server, clients, limited(limit))
    }

    #[tokio::test]
    async fn copies_of_an_app_count_together_and_let_requests_through_again() {
        let url = clients::redis_url();
        if !clients::available("Redis", &url).await {
            return;
        }
        let limit = RateLimit {
            requests: 5,
            period_secs: 10,
            ..Default::default()
        };
        let prefix = clients::unique("web");
        let copies = [
            copy(url.clone(), &prefix, limit.clone()).await,
            copy(url.clone(), &prefix, limit.clone()).await,
        ];
        let visits = (0..50).map(|index| visit(&copies[index % 2], "ann"));
        let replies = futures::future::join_all(visits).await;
        let allowed = replies.iter().filter(|reply| reply.status == 200).count();
        // One more may become free while the calls are on their way.
        assert!((5..=6).contains(&allowed), "{allowed}");
        let refused = replies.iter().find(|reply| reply.status == 429).unwrap();
        assert!(["1", "2"].contains(&refused.header("retry-after")));

        assert_eq!(
            visit(&copies[0], "bob").await.header("ratelimit-remaining"),
            "4"
        );
        let other = copy(url, &clients::unique("web"), limit).await;
        assert_eq!(visit(&other, "ann").await.status, 200, "another app");

        sleep(Duration::from_millis(2100)).await;
        assert_eq!(visit(&copies[1], "ann").await.status, 200);
    }

    /// Another app on the same Redis would have the same keys.
    #[tokio::test]
    async fn the_keys_of_an_app_need_its_name() {
        let url = clients::redis_url();
        if !clients::available("Redis", &url).await {
            return;
        }
        let settings = [("NOTES_ENV", "test"), ("NOTES_REDIS_URL", &url)];
        let named = settings
            .into_iter()
            .chain([("NOTES_SERVER_KEY_PREFIX", "notes")]);
        let load = |loader: Loader| loader.load_config().unwrap();
        let nameless = load(Loader::new("NOTES").vars(settings));
        let named = load(Loader::new("NOTES").vars(named));
        let mut clients = Clients::connect(&nameless).await.unwrap();
        clients.insert(
            Redis::connect(&nameless.redis.clone().unwrap())
                .await
                .unwrap(),
        );
        let routes = limited(per_minute(100));
        let error = routes.connect(&clients).err().unwrap().to_string();
        assert!(error.contains("`server.key_prefix` is empty"), "{error}");
        clients.insert(named);
        routes.connect(&clients).unwrap();
    }

    #[tokio::test]
    async fn a_redis_that_goes_silent_costs_a_second_and_recovers() {
        let url = clients::redis_url();
        if !clients::available("Redis", &url).await {
            return;
        }
        let proxy = clients::Proxy::to(clients::host_port(&url)).await;
        let url = format!("redis://{}", proxy.address);
        let strict = RateLimit {
            deny_without_store: true,
            ..per_minute(100)
        };
        let strict = copy(url.clone(), &clients::unique("web"), strict).await;
        let open = copy(url, &clients::unique("web"), per_minute(100)).await;
        assert_eq!(visit(&strict, "ann").await.status, 200);
        assert_eq!(visit(&open, "ann").await.status, 200);

        proxy.set_silent(true);
        let start = Instant::now();
        let refused = visit(&strict, "ann").await;
        assert_eq!(refused.refusal(), (503, "SERVICE_UNAVAILABLE".into()));
        assert!(!refused.body.contains("redis"), "{}", refused.body);
        assert_eq!(visit(&open, "ann").await.body, "in", "the setting decides");
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "{:?}",
            start.elapsed()
        );

        proxy.set_silent(false);
        // The connection is replaced once its own limit of 5 seconds is over.
        let recovered = async {
            while visit(&strict, "ann").await.status != 200 {
                sleep(Duration::from_millis(100)).await;
            }
        };
        let limit = Duration::from_secs(15);
        tokio::time::timeout(limit, recovered).await.unwrap();
    }
}

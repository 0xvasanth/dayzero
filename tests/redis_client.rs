//! `Redis` against a real Redis.
#![cfg(feature = "redis")]

#[path = "support/clients/mod.rs"]
mod common;

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use common::{Logs, Proxy};
use dayzero::config::RedisConfig;
use dayzero::redis::{Redis, RedisError};
use futures::StreamExt;

async fn client() -> Option<Redis> {
    let url = common::redis_url();
    if !common::available("Redis", &url).await {
        return None;
    }
    Some(
        Redis::connect(&RedisConfig {
            url,
            ..Default::default()
        })
        .await
        .expect("connect"),
    )
}

#[tokio::test]
async fn set_get_and_delete() {
    let Some(client) = client().await else { return };
    let key = common::unique("kv");
    assert_eq!(client.get(&key).await.unwrap(), None);
    client.set(&key, "hello").await.unwrap();
    assert_eq!(client.get(&key).await.unwrap().as_deref(), Some("hello"));
    assert!(client.delete(&key).await.unwrap());
    assert_eq!(client.get(&key).await.unwrap(), None);
    assert!(
        !client.delete(&key).await.unwrap(),
        "deleting a missing key reports false"
    );
}

#[tokio::test]
async fn values_expire_with_millisecond_precision() {
    let Some(client) = client().await else { return };
    let key = common::unique("ttl");
    client
        .set_ex(&key, "short", Duration::from_millis(300))
        .await
        .unwrap();
    assert_eq!(client.get(&key).await.unwrap().as_deref(), Some("short"));
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(client.get(&key).await.unwrap(), None);

    // Redis rejects a TTL of zero, so it becomes the shortest one possible.
    client.set_ex(&key, "gone", Duration::ZERO).await.unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(client.get(&key).await.unwrap(), None);
}

#[tokio::test]
async fn published_messages_reach_subscribers() {
    let Some(client) = client().await else { return };
    let channel = common::unique("channel");
    assert_eq!(client.publish(&channel, "nobody").await.unwrap(), 0);

    let mut messages = client.subscribe(&channel).await.unwrap();
    assert_eq!(client.publish(&channel, "ping").await.unwrap(), 1);
    let received = tokio::time::timeout(Duration::from_secs(2), messages.next())
        .await
        .unwrap();
    assert_eq!(received.as_deref(), Some("ping"));
}

#[tokio::test]
async fn errors_do_not_reveal_keys_or_values() {
    let Some(client) = client().await else { return };
    let key = common::unique("session-token");
    let mut set = redis::cmd("SET");
    set.arg(&key).arg(b"hidden\xff\xfe".as_slice());
    set.query_async::<()>(&mut client.connection())
        .await
        .unwrap();

    let error = client.get(&key).await.unwrap_err();
    client.delete(&key).await.unwrap();
    let text = format!("{error} {error:?}");
    assert!(
        matches!(
            error,
            RedisError::Command {
                operation: "get",
                ..
            }
        ),
        "{text}"
    );
    assert!(!text.contains(&key) && !text.contains("hidden"), "{text}");
}

#[tokio::test]
async fn failures_do_not_reveal_the_password() {
    let (logs, _guard) = Logs::capture();
    for url in [
        "redis://user:hunter2@127.0.0.1:notaport",
        "http://user:hunter2@127.0.0.1",
        "redis://user:hunter2@127.0.0.1/not-a-db",
        "hunter2",
    ] {
        let Err(error) = Redis::connect(&RedisConfig {
            url: url.into(),
            ..Default::default()
        })
        .await
        else {
            panic!("{url} was accepted");
        };
        assert!(
            matches!(error, RedisError::InvalidConfig(_)),
            "{url}: {error:?}"
        );
        assert!(
            !format!("{error} {error:?}").contains("hunter2"),
            "{error:?}"
        );
    }

    // The server refuses this login, because it has no such user.
    let url = common::redis_url();
    if common::available("Redis", &url).await {
        let url = format!("redis://nobody:hunter2@{}", common::host_port(&url));
        let Err(error) = Redis::connect(&RedisConfig {
            url,
            ..Default::default()
        })
        .await
        else {
            panic!("the login was accepted");
        };
        assert!(matches!(error, RedisError::Connect { .. }), "{error:?}");
        assert!(
            !format!("{error} {error:?}").contains("hunter2"),
            "{error:?}"
        );
    }
    assert!(!logs.text().contains("hunter2"), "{}", logs.text());
}

#[tokio::test]
async fn health_follows_the_connection() {
    let url = common::redis_url();
    if !common::available("Redis", &url).await {
        return;
    }
    let proxy = Proxy::to(common::host_port(&url)).await;
    let config = RedisConfig {
        url: format!("redis://{}", proxy.address),
        ..Default::default()
    };
    let client = Redis::connect(&config).await.unwrap();
    assert_eq!(
        common::run_check(client.health()).await,
        ("redis".into(), None)
    );

    proxy.cut();
    let (_, error) = common::run_check(client.health()).await;
    assert!(error.is_some(), "health passed with Redis gone");
}

/// Connect to an address where nothing useful answers, and return the error.
async fn connect_to_dead(address: &str) -> String {
    let (logs, _guard) = Logs::capture();
    let started = Instant::now();
    let url = format!("redis://:hunter2@{address}");
    let Err(error) = Redis::connect(&RedisConfig {
        url,
        ..Default::default()
    })
    .await
    else {
        panic!("connected to {address}");
    };
    let elapsed = started.elapsed();
    assert!(
        elapsed > Duration::from_secs(3),
        "gave up after {elapsed:?} without retrying"
    );
    // It gives up after 8. The rest is for a machine that is busy with other tests.
    assert!(elapsed < Duration::from_secs(20), "took {elapsed:?}");
    let text = format!("{error} {error:?}");
    assert!(
        text.contains(address) && !text.contains("hunter2"),
        "{text}"
    );
    let logs = logs.text();
    assert!(logs.contains("WARN") && logs.contains("retrying"), "{logs}");
    assert!(!logs.contains("hunter2"), "{logs}");
    error.to_string()
}

#[tokio::test]
async fn a_refused_connection_fails_within_seconds() {
    let error = connect_to_dead("127.0.0.1:1").await;
    assert!(error.contains("refused"), "{error}");
}

#[tokio::test]
async fn a_silent_server_fails_within_seconds() {
    let error = connect_to_dead(&common::black_hole().await).await;
    assert!(error.contains("timed out"), "{error}");
}

#[tokio::test]
async fn startup_waits_for_a_server_that_comes_up_late() {
    let url = common::redis_url();
    if !common::available("Redis", &url).await {
        return;
    }
    let mut proxy = Proxy::to(common::host_port(&url)).await;
    proxy.cut();
    let config = RedisConfig {
        url: format!("redis://{}", proxy.address),
        ..Default::default()
    };
    let connecting = tokio::spawn(async move { Redis::connect(&config).await });
    tokio::time::sleep(Duration::from_millis(600)).await;
    proxy.restore().await;
    let client = connecting
        .await
        .unwrap()
        .expect("connects once Redis is up");
    client.ping().await.unwrap();
}

#[tokio::test]
async fn commands_work_again_as_soon_as_redis_is_back() {
    let url = common::redis_url();
    if !common::available("Redis", &url).await {
        return;
    }
    let mut proxy = Proxy::to(common::host_port(&url)).await;
    let config = RedisConfig {
        url: format!("redis://{}", proxy.address),
        ..Default::default()
    };
    let client = Redis::connect(&config).await.unwrap();

    // Connections are closed, then refused.
    proxy.cut();
    for _ in 0..5 {
        let started = Instant::now();
        client.ping().await.unwrap_err();
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "a refused command waited for a time limit"
        );
    }
    proxy.restore().await;
    client
        .ping()
        .await
        .expect("the first command after a refused outage");

    // Connections stay open but go silent, as when a network link or host is lost.
    proxy.set_silent(true);
    let started = Instant::now();
    client.ping().await.unwrap_err();
    // Callers that pile up share one attempt to reconnect. In turn, they would take 20 seconds.
    let waiting: Vec<_> = (0..5)
        .map(|_| {
            let client = client.clone();
            tokio::spawn(async move { client.ping().await })
        })
        .collect();
    for ping in waiting {
        ping.await.unwrap().unwrap_err();
    }
    assert!(
        started.elapsed() < Duration::from_secs(16),
        "took {:?}",
        started.elapsed()
    );
    proxy.set_silent(false);
    client
        .ping()
        .await
        .expect("the first command after a silent outage");
}

#[tokio::test]
async fn quiet_subscriptions_stay_open_but_a_silent_server_fails() {
    let url = common::redis_url();
    if !common::available("Redis", &url).await {
        return;
    }
    let proxy = Proxy::to(common::host_port(&url)).await;
    let config = RedisConfig {
        url: format!("redis://{}", proxy.address),
        ..Default::default()
    };
    let client = Redis::connect(&config).await.unwrap();
    let channel = common::unique("quiet");
    let mut messages = client.subscribe(&channel).await.unwrap();

    // Longer than any command may take.
    tokio::time::sleep(Duration::from_millis(5500)).await;
    client.publish(&channel, "late").await.unwrap();
    let received = tokio::time::timeout(Duration::from_secs(2), messages.next())
        .await
        .unwrap();
    assert_eq!(received.as_deref(), Some("late"));

    proxy.set_silent(true);
    let started = Instant::now();
    assert!(client.subscribe(&channel).await.is_err());
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "took {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn a_silent_outage_ends_an_idle_subscription() {
    let url = common::redis_url();
    if !common::available("Redis", &url).await {
        return;
    }
    let proxy = Proxy::to(common::host_port(&url)).await;
    let config = RedisConfig {
        url: format!("redis://{}", proxy.address),
        ..Default::default()
    };
    let client = Redis::connect(&config).await.unwrap();
    let channel = common::unique("idle");
    let mut messages = client.subscribe(&channel).await.unwrap();

    // Still there after a check, which must not itself look like a message.
    let quiet = tokio::time::timeout(Duration::from_secs(11), messages.next()).await;
    assert!(quiet.is_err(), "{quiet:?}");
    client.publish(&channel, "after a check").await.unwrap();
    assert_eq!(messages.next().await.as_deref(), Some("after a check"));

    proxy.set_silent(true);
    // Up to 10 seconds until the next check, and 5 for its answer.
    let ended = tokio::time::timeout(Duration::from_secs(30), messages.next()).await;
    assert_eq!(ended.expect("the stream hung"), None);
}

#[tokio::test]
async fn from_client_connects_on_first_use_and_errors_become_responses() {
    let offline = Redis::from_client(redis::Client::open("redis://127.0.0.1:1").unwrap());
    let error = offline.ping().await.unwrap_err();
    assert!(error.is_temporary(), "{error:?}");
    assert_eq!(dayzero::Error::from(error).status, 503);

    let url = common::redis_url();
    if !common::available("Redis", &url).await {
        return;
    }
    let client = Redis::from_client(redis::Client::open(url).unwrap());
    client.ping().await.unwrap();
    let list = common::unique("list");
    let mut push = redis::cmd("LPUSH");
    push.arg(&list).arg(1);
    push.query_async::<()>(&mut client.connection())
        .await
        .unwrap();
    let error = client.get(&list).await.unwrap_err();
    client.delete(&list).await.unwrap();
    assert!(!error.is_temporary(), "{error:?}");
}

/// A TLS front for Redis, with a certificate for `localhost` signed by nobody else.
/// Returns its URL and the certificate as PEM.
async fn tls_redis(target: String) -> (String, String) {
    let certified = rcgen::generate_simple_self_signed(["localhost".to_string()]).unwrap();
    let key = certified.signing_key.serialize_der();
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certified.cert.der().clone()], key.try_into().unwrap())
        .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (acceptor, target) = (acceptor.clone(), target.clone());
            tokio::spawn(async move {
                if let Ok(mut inbound) = acceptor.accept(stream).await {
                    let mut outbound = tokio::net::TcpStream::connect(target).await.unwrap();
                    let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
                }
            });
        }
    });
    (format!("rediss://localhost:{port}"), certified.cert.pem())
}

/// Trusted certificates come from the environment, so `connect` runs in a child process.
#[tokio::test]
async fn tls_works_with_trusted_certificates_only() {
    const CHILD: &str = "DAYZERO_TEST_REDIS_TLS_URL";
    if let Ok(url) = std::env::var(CHILD) {
        let client = Redis::connect(&RedisConfig {
            url,
            ..Default::default()
        })
        .await
        .unwrap();
        client.ping().await.unwrap();
        let channel = common::unique("tls");
        let mut messages = client.subscribe(&channel).await.unwrap();
        client.publish(&channel, "encrypted").await.unwrap();
        assert_eq!(messages.next().await.as_deref(), Some("encrypted"));
        return;
    }
    let url = common::redis_url();
    if !common::available("Redis", &url).await {
        return;
    }
    let (url, pem) = tls_redis(common::host_port(&url).to_string()).await;

    let untrusted = Redis::from_client(redis::Client::open(url.as_str()).unwrap());
    let error = untrusted.ping().await.unwrap_err();
    assert!(error.to_string().contains("certificate"), "{error}");

    let certificates = redis::TlsCertificates {
        client_tls: None,
        root_cert: Some(pem.clone().into()),
    };
    let trusting = redis::Client::build_with_tls(url.as_str(), certificates).unwrap();
    Redis::from_client(trusting).ping().await.unwrap();

    let file = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(common::unique("ca"));
    std::fs::write(&file, pem).unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    child
        .args(["--exact", "tls_works_with_trusted_certificates_only"])
        .env(CHILD, &url)
        .env("SSL_CERT_FILE", &file);
    let output = tokio::task::spawn_blocking(move || child.output())
        .await
        .unwrap()
        .unwrap();
    std::fs::remove_file(&file).unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
}

/// A stand-in for a Redis that accepts connections while it still loads its data.
#[tokio::test]
async fn connect_waits_until_redis_has_loaded_its_data() {
    use std::sync::atomic::{AtomicU32, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("redis://{}", listener.local_addr().unwrap());
    let pings = Arc::new(AtomicU32::new(0));
    let seen = pings.clone();
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let seen = seen.clone();
            tokio::spawn(async move {
                let mut buffer = [0; 1024];
                while let Ok(length @ 1..) = socket.read(&mut buffer).await {
                    let text = String::from_utf8_lossy(&buffer[..length]);
                    // Each command starts with its number of parts.
                    for command in text.split_inclusive("\r\n").filter(|l| l.starts_with('*')) {
                        let is_ping = command == "*1\r\n";
                        let reply = if is_ping && seen.fetch_add(1, Ordering::SeqCst) >= 2 {
                            "+PONG\r\n"
                        } else if is_ping {
                            "-LOADING Redis is loading the dataset in memory\r\n"
                        } else {
                            "+OK\r\n"
                        };
                        socket.write_all(reply.as_bytes()).await.unwrap();
                    }
                }
            });
        }
    });

    Redis::connect(&RedisConfig {
        url,
        ..Default::default()
    })
    .await
    .unwrap();
    assert_eq!(
        pings.load(Ordering::SeqCst),
        3,
        "retried until it was ready"
    );
}

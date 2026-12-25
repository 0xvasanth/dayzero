//! Sending, streams, settings and failures of the Kafka client.
#![cfg(feature = "kafka")]

#[path = "support/kafka/mod.rs"]
mod support;

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant, SystemTime};

use dayzero::Error;
use dayzero::config::{Config, KafkaConfig, KafkaSaslMechanism, KafkaSecurity, KafkaStart, Loader};
use dayzero::kafka::{KafkaConsumer, KafkaError, KafkaProducer, KafkaRecord};
use dayzero::runtime::{Shutdown, ShutdownTimings};
use futures::StreamExt;
use rdkafka::mocking::MockCluster;
use serde_json::json;
use support::{common, fixture, odd_header};
use tokio::time::{sleep, timeout};

/// An address that refuses connections.
const CLOSED: &str = "127.0.0.1:1";

/// A producer that never reaches a broker, and is not required to.
async fn offline_producer(options: &[(&str, &str)]) -> KafkaProducer {
    let config = KafkaConfig {
        brokers: vec![CLOSED.into()],
        connect_timeout_secs: 1,
        send_timeout_secs: 1,
        options: options
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect(),
        ..Default::default()
    };
    KafkaProducer::connect(&config).await.unwrap()
}

#[tokio::test]
async fn messages_arrive_as_they_were_sent() {
    let Some(f) = fixture(1).await else { return };
    let before = SystemTime::now() - Duration::from_secs(60);
    let record = KafkaRecord::json(&f.topic, &json!({ "id": 7 }))
        .unwrap()
        .key("customer")
        .header("trace", "first")
        .header("trace", "last");
    let first = f.producer.send(record).await.unwrap();
    assert_eq!(
        (first.topic.as_str(), first.partition),
        (f.topic.as_str(), 0)
    );
    let bytes = KafkaRecord::bytes(&f.topic, vec![0_u8, 159, 146]);
    let second = f.producer.send(bytes).await.unwrap();
    assert_eq!(second.offset, first.offset + 1);
    let mut deletion = KafkaRecord::bytes(&f.topic, "").key("customer");
    deletion.payload = None;
    f.producer.send(deletion).await.unwrap();

    let consumer = f.consumer().await;
    let received: Vec<_> = timeout(
        support::LIMIT,
        consumer
            .raw_messages()
            .map(Result::unwrap)
            .take(3)
            .collect(),
    )
    .await
    .unwrap();
    assert_eq!(received[0].position, first);
    assert_eq!(received[0].payload.as_deref(), Some(&br#"{"id":7}"#[..]));
    assert_eq!(received[0].key_str(), Some("customer"));
    assert_eq!(received[0].header("trace"), Some(&b"last"[..]));
    assert_eq!(received[0].headers.len(), 2);
    assert!(received[0].timestamp.unwrap() > before);
    assert_eq!(received[1].payload, Some(vec![0, 159, 146]));
    assert_eq!(received[1].key, None);
    assert_eq!(received[2].payload, None);
}

#[tokio::test]
async fn every_compression_can_be_read() {
    let Some(f) = fixture(1).await else { return };
    let kinds = ["gzip", "snappy", "lz4", "zstd"];
    for kind in kinds {
        let config = KafkaConfig {
            options: [("compression.type".to_string(), kind.to_string())].into(),
            ..f.config.clone()
        };
        let producer = KafkaProducer::connect(&config).await.unwrap();
        let text = kind.repeat(500);
        let record = KafkaRecord::json(&f.topic, &text).unwrap();
        producer.send(record).await.unwrap();
    }
    let consumer = f.consumer().await;
    let messages = consumer.messages::<String>().map(|m| m.unwrap().payload);
    let received: Vec<_> = timeout(support::LIMIT, messages.take(4).collect())
        .await
        .unwrap();
    assert_eq!(received, kinds.map(|kind| kind.repeat(500)));
}

#[tokio::test]
async fn a_bad_message_is_reported_and_the_stream_goes_on() {
    let Some(f) = fixture(1).await else { return };
    f.send("k", [1]).await;
    for bad in ["{oops", r#""hunter2""#] {
        let record = KafkaRecord::bytes(&f.topic, bad).key("k");
        f.producer.send(record).await.unwrap();
    }
    f.send("k", [4]).await;

    let consumer = f.consumer().await;
    let items: Vec<_> = timeout(support::LIMIT, consumer.messages::<u64>().take(4).collect())
        .await
        .unwrap();
    assert_eq!(items[0].as_ref().unwrap().payload, 1);
    assert_eq!(items[3].as_ref().unwrap().payload, 4);
    for (offset, bad) in [(1, "{oops"), (2, "\"hunter2\"")] {
        let error = items[offset].as_ref().unwrap_err();
        let KafkaError::Decode { message, .. } = error else {
            panic!("{error}")
        };
        assert_eq!(message.position.offset, offset as i64);
        assert_eq!(message.payload.as_deref(), Some(bad.as_bytes()));
        let text = format!("{error} {error:?}");
        assert!(text.contains(&format!("{}/0@{offset}", f.topic)), "{text}");
        assert!(!text.contains("hunter2"), "payload leaked: {text}");
        // Skipping it is possible.
        consumer.commit(message).await.unwrap();
    }
    assert_eq!(f.committed(1).await, [Some(3)]);
}

#[tokio::test]
async fn a_header_name_that_is_not_utf8_is_left_out_of_the_stream_and_logged() {
    let Some(f) = fixture(1).await else { return };
    odd_header::send(&f.topic, "hunter2").await;
    let consumer = f.consumer().await;
    let (logs, _guard) = common::Logs::capture();
    let mut messages = consumer.raw_messages();
    let message = timeout(support::LIMIT, messages.next()).await.unwrap();
    let message = message.unwrap().unwrap();
    assert_eq!(message.payload.as_deref(), Some(&b"hunter2"[..]));
    assert_eq!(message.headers, [("trace".into(), Some(b"abc".to_vec()))]);
    let logs = logs.text();
    assert!(logs.contains(&format!("{}/0@0", f.topic)), "{logs}");
    assert!(!logs.contains("hunter2"), "{logs}");
}

#[tokio::test]
async fn only_committed_messages_are_not_redelivered() {
    let Some(f) = fixture(1).await else { return };
    f.send("k", 0..3).await;
    let first = f.consumer().await;
    let seen: Vec<_> = timeout(
        support::LIMIT,
        first
            .messages::<u64>()
            .map(Result::unwrap)
            .take(3)
            .collect(),
    )
    .await
    .unwrap();
    first.commit(&seen[0]).await.unwrap();
    drop(first);

    let second = f.consumer().await;
    let next = timeout(support::LIMIT, second.messages::<u64>().next()).await;
    assert_eq!(next.unwrap().unwrap().unwrap().payload, 1);
}

#[tokio::test]
async fn an_offset_is_not_committed_for_a_partition_that_moved() {
    let Some(f) = fixture(2).await else { return };
    // Enough keys to reach both partitions.
    for key in 0..20 {
        f.send(&key.to_string(), [key]).await;
    }
    let first = f.consumer().await;
    let received: Vec<_> = timeout(
        support::LIMIT,
        first
            .messages::<u64>()
            .map(Result::unwrap)
            .take(20)
            .collect(),
    )
    .await
    .unwrap();

    let second = f.consumer().await;
    let mut taken = second.messages::<u64>();
    let mut rest = first.messages::<u64>();
    let moved = timeout(support::LIMIT, async {
        loop {
            tokio::select! {
                message = taken.next() => return message.unwrap().unwrap().position.partition,
                _ = rest.next() => {}
            }
        }
    })
    .await
    .unwrap();

    let last_of = |partition| {
        let mut all = received.iter().rev();
        all.find(|m| m.position.partition == partition).unwrap()
    };
    let error = first.commit(last_of(moved)).await.unwrap_err();
    assert!(matches!(error, KafkaError::PartitionLost { .. }), "{error}");
    assert_eq!(f.committed(2).await[moved as usize], None);
}

#[tokio::test]
async fn a_required_broker_that_is_unreachable_fails_within_the_timeout() {
    for (address, name) in [
        (CLOSED.to_string(), "closed"),
        (common::black_hole().await, "silent"),
    ] {
        let config = KafkaConfig {
            required: true,
            brokers: vec![address.clone()],
            group_id: "g".into(),
            connect_timeout_secs: 2,
            ..Default::default()
        };
        let started = Instant::now();
        let (producer, consumer) = tokio::join!(
            KafkaProducer::connect(&config),
            KafkaConsumer::connect(&config, &["t"])
        );
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{name}: {:?}",
            started.elapsed()
        );
        for error in [producer.err().unwrap(), consumer.err().unwrap()] {
            assert!(
                matches!(error, KafkaError::Connect { .. }),
                "{name}: {error}"
            );
            assert!(error.is_temporary(), "{name}: {error}");
            assert!(error.to_string().contains(&address), "{name}: {error}");
            assert_eq!(Error::from(error).status, 503);
        }
    }
}

#[tokio::test]
async fn a_failed_login_does_not_show_the_password() {
    if !common::available("Kafka", &support::brokers()).await {
        return;
    }
    // The test broker expects no login.
    let config = KafkaConfig {
        required: true,
        brokers: vec![support::brokers()],
        security: KafkaSecurity::SaslPlaintext,
        sasl_mechanism: Some(KafkaSaslMechanism::Plain),
        username: "svc".into(),
        password: "hunter2".into(),
        connect_timeout_secs: 3,
        ..Default::default()
    };
    let error = KafkaProducer::connect(&config).await.err().unwrap();
    let text = format!("{error} {error:?} {config:?}");
    assert!(matches!(error, KafkaError::Connect { .. }), "{text}");
    assert!(!text.contains("hunter2"), "{text}");
}

#[tokio::test]
async fn sending_gives_up_after_its_timeout() {
    let producer = offline_producer(&[]).await;
    let started = Instant::now();
    let error = producer
        .send(KafkaRecord::bytes("t", "x"))
        .await
        .unwrap_err();
    assert!(matches!(error, KafkaError::Send { .. }), "{error}");
    assert!(error.is_temporary());
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn a_full_queue_is_reported_at_once() {
    let producer = offline_producer(&[("queue.buffering.max.messages", "1")]).await;
    let waiting = producer.send(KafkaRecord::bytes("t", "1"));
    let started = Instant::now();
    let error = tokio::select! {
        biased;
        first = waiting => panic!("{first:?}"),
        second = producer.send(KafkaRecord::bytes("t", "2")) => second.unwrap_err(),
    };
    assert!(matches!(error, KafkaError::QueueFull { .. }), "{error}");
    assert!(error.is_temporary());
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[tokio::test]
async fn flushing_stops_at_its_deadline() {
    let producer = offline_producer(&[]).await;
    assert!(
        producer.flush(Duration::from_secs(5)).await.is_ok(),
        "nothing to do"
    );
    let record = KafkaRecord::bytes("t", "x");
    assert!(
        timeout(Duration::from_millis(100), producer.send(record))
            .await
            .is_err()
    );

    let started = Instant::now();
    let error = producer
        .flush(Duration::from_millis(300))
        .await
        .unwrap_err();
    assert!(
        matches!(error, KafkaError::Flush { unsent: 1, .. }),
        "{error}"
    );
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[tokio::test]
async fn shutdown_flushes_messages_nobody_waits_for() {
    let Some(f) = fixture(1).await else { return };
    // Dropping the producer before then discards the message, unless it is flushed.
    let config = KafkaConfig {
        options: [("linger.ms".to_string(), "1500".to_string())].into(),
        ..f.config.clone()
    };
    let producer = KafkaProducer::connect(&config).await.unwrap();
    let shutdown = Shutdown::new(ShutdownTimings::default());
    producer.flush_on_shutdown(&shutdown);
    let record = KafkaRecord::json(&f.topic, &1).unwrap();
    assert!(
        timeout(Duration::from_millis(100), producer.send(record))
            .await
            .is_err()
    );
    shutdown.run_cleanup().await;
    drop(producer);

    let consumer = f.consumer().await;
    let arrived = timeout(Duration::from_secs(10), consumer.messages::<u64>().next()).await;
    assert_eq!(arrived.unwrap().unwrap().unwrap().payload, 1);
}

/// Hooks share one time limit, and what was registered first runs last.
#[tokio::test]
async fn a_broker_that_is_away_leaves_time_for_the_other_cleanup_hooks() {
    let cluster = MockCluster::new(1).unwrap();
    cluster.create_topic("t", 1, 1).unwrap();
    let config = KafkaConfig {
        brokers: vec![cluster.bootstrap_servers()],
        ..Default::default()
    };
    let producer = KafkaProducer::connect(&config).await.unwrap();
    for before in [Duration::ZERO, Duration::from_secs(1)] {
        let shutdown = Shutdown::new(ShutdownTimings {
            cleanup_timeout: Duration::from_secs(2),
            ..Default::default()
        });
        let ran = Arc::new(AtomicBool::new(false));
        let last = Arc::clone(&ran);
        shutdown.on_cleanup("the last traces", move || async move {
            sleep(Duration::from_millis(50)).await;
            last.store(true, Ordering::SeqCst);
        });
        producer.flush_on_shutdown(&shutdown);
        shutdown.on_cleanup("App::on_stop", move || sleep(before));

        cluster.broker_down(1).unwrap();
        let send = producer.send(KafkaRecord::json("t", &1).unwrap());
        assert!(timeout(Duration::from_millis(200), send).await.is_err());
        shutdown.run_cleanup().await;
        assert!(ran.load(Ordering::SeqCst), "{before:?}");
    }
}

#[tokio::test]
async fn health_tells_whether_a_broker_answers() {
    let offline = offline_producer(&[]).await;
    let (name, error) = common::run_check(offline.health()).await;
    assert_eq!(name, "kafka");
    assert!(error.is_some());

    let Some(f) = fixture(1).await else { return };
    assert_eq!(common::run_check(f.producer.health()).await.1, None);
    let consumer = f.consumer().await;
    let health = consumer.health();
    assert_eq!(common::run_check(health.clone()).await.1, None);
    drop(consumer);
    let error = common::run_check(health).await.1;
    assert!(error.unwrap().contains("has stopped"));
}

#[tokio::test]
async fn unknown_options_name_the_option() {
    let config = KafkaConfig {
        options: [("no.such.option".to_string(), "x".to_string())].into(),
        ..Default::default()
    };
    let error = KafkaProducer::connect(&config).await.err().unwrap();
    assert!(matches!(error, KafkaError::InvalidConfig(_)), "{error}");
    assert!(error.to_string().contains("no.such.option"), "{error}");
}

#[test]
fn settings_load_from_the_environment() {
    let config: Config = Loader::new("MYAPP")
        .vars([
            ("MYAPP_KAFKA_REQUIRED", "true"),
            ("MYAPP_KAFKA_BROKERS", "a:9092, b:9092"),
            ("MYAPP_KAFKA_SECURITY", "sasl_tls"),
            ("MYAPP_KAFKA_SASL_MECHANISM", "SCRAM-SHA-512"),
            ("MYAPP_KAFKA_PASSWORD", "0042"),
            ("MYAPP_KAFKA_GROUP_ID", "billing"),
            ("MYAPP_KAFKA_START_FROM", "latest"),
            ("MYAPP_KAFKA_CONCURRENCY", "3"),
            ("MYAPP_KAFKA_OPTIONS_CLIENT_ID", "svc"),
        ])
        .load()
        .unwrap();
    let kafka = config.kafka.unwrap();
    assert!(kafka.required);
    assert_eq!(kafka.brokers, ["a:9092", "b:9092"]);
    assert_eq!(kafka.security, KafkaSecurity::SaslTls);
    assert_eq!(kafka.sasl_mechanism, Some(KafkaSaslMechanism::ScramSha512));
    assert_eq!(kafka.password, "0042");
    assert_eq!(kafka.start_from, KafkaStart::Latest);
    assert_eq!((kafka.concurrency, kafka.tries), (3, 5));
    assert_eq!(kafka.options["client_id"], "svc");
}

/// Shows that TLS is compiled in, and that it is really used.
#[cfg(feature = "kafka-tls")]
#[tokio::test]
async fn tls_does_not_fall_back_to_plaintext() {
    if !common::available("Kafka", &support::brokers()).await {
        return;
    }
    for (security, sasl_mechanism, login) in [
        (KafkaSecurity::Tls, None, ""),
        (
            KafkaSecurity::SaslPlaintext,
            Some(KafkaSaslMechanism::ScramSha256),
            "x",
        ),
        (
            KafkaSecurity::SaslTls,
            Some(KafkaSaslMechanism::ScramSha512),
            "x",
        ),
    ] {
        let config = KafkaConfig {
            required: true,
            brokers: vec![support::brokers()],
            security,
            sasl_mechanism,
            username: login.into(),
            password: login.into(),
            connect_timeout_secs: 3,
            ..Default::default()
        };
        let error = KafkaProducer::connect(&config).await.err().unwrap();
        assert!(matches!(error, KafkaError::Connect { .. }), "{error}");
    }
}

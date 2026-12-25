//! The Kafka processing loop, on a real broker.
#![cfg(feature = "kafka")]

#[path = "support/kafka/mod.rs"]
mod support;

use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use dayzero::config::KafkaConfig;
use dayzero::kafka::{KafkaConsumer, KafkaError, KafkaMessage, KafkaProducer, KafkaRecord};
use dayzero::runtime::Shutdown;
use futures::StreamExt;
use rdkafka::mocking::MockCluster;
use rdkafka::types::{RDKafkaApiKey, RDKafkaRespErr};
use serde::{Deserialize, Deserializer};
use support::{LIMIT, Seen, committed, eventually, fixture, odd_header, shutdown_within};
use tokio::{
    sync::Notify,
    time::{sleep, timeout},
};

type Outcome = Result<(), String>;

fn long_grace() -> Shutdown {
    shutdown_within(Duration::from_secs(30))
}

#[tokio::test(flavor = "multi_thread")]
async fn failures_are_retried_and_then_dead_lettered() {
    let Some(f) = fixture(1).await else { return };
    let record = |payload: &str| {
        KafkaRecord::bytes(&f.topic, payload)
            .key("k")
            .header("trace", "abc")
            .header("dead-letter-reason", "from an earlier time")
    };
    // 1 recovers, 2 always fails, 3 always panics, then one that is not JSON.
    for payload in ["1", "2", "3", "hunter2", "5"] {
        f.producer.send(record(payload)).await.unwrap();
    }

    let (seen, shutdown) = (Seen::new(), long_grace());
    let (log, stop) = (seen.clone(), shutdown.clone());
    let consumer = f.consumer().await;
    let run = consumer.run(&shutdown, move |message: KafkaMessage<u64>| {
        let (log, stop) = (log.clone(), stop.clone());
        async move {
            log.push((message.payload, message.delivery_count));
            match (message.payload, message.delivery_count) {
                (1, 1) => Err("not yet".to_string()),
                (2, _) => Err("no such customer".to_string()),
                (3, _) => panic!("index out of range"),
                (5, _) => {
                    stop.trigger();
                    Ok(())
                }
                _ => Ok(()),
            }
        }
    });
    timeout(LIMIT, run).await.expect("run").unwrap();

    assert_eq!(
        seen.all(),
        [
            (1, 1),
            (1, 2),
            (2, 1),
            (2, 2),
            (2, 3),
            (3, 1),
            (3, 2),
            (3, 3),
            (5, 1)
        ],
        "retries hold back later messages of the partition"
    );
    assert_eq!(f.committed(1).await, [Some(5)]);

    let dead = f.dead_letters(3).await;
    let text = |message: &KafkaMessage<_>, name: &str| {
        let value = message.header(name).unwrap_or_else(|| panic!("no {name}"));
        String::from_utf8(value.to_vec()).unwrap()
    };
    for (message, (offset, payload, deliveries, reason)) in dead.iter().zip([
        (1, "2", "3", "no such customer"),
        (2, "3", "3", "index out of range"),
        (3, "hunter2", "0", "not valid JSON"),
    ]) {
        assert_eq!(message.payload.as_deref(), Some(payload.as_bytes()));
        assert_eq!(message.key_str(), Some("k"));
        assert_eq!(text(message, "trace"), "abc");
        let found = text(message, "dead-letter-reason");
        assert!(
            found.contains(reason) && !found.contains("hunter2"),
            "{found}"
        );
        assert_eq!(text(message, "dead-letter-topic"), f.topic);
        assert_eq!(text(message, "dead-letter-partition"), "0");
        assert_eq!(text(message, "dead-letter-offset"), offset.to_string());
        assert_eq!(text(message, "dead-letter-deliveries"), deliveries);
        assert_eq!(text(message, "dead-letter-group"), f.config.group_id);
        assert!(
            text(message, "dead-letter-timestamp")
                .parse::<u64>()
                .unwrap()
                > 0
        );
        let reasons = message
            .headers
            .iter()
            .filter(|(name, _)| name == "dead-letter-reason");
        assert_eq!(reasons.count(), 1, "an old reason is replaced");
    }
}

/// A type of the app with a mistake that one content reaches.
#[derive(Debug, Clone)]
struct Cents(u64);

impl<'de> Deserialize<'de> for Cents {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Ok(Self(text[..text.len() - 1].parse().unwrap()))
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_whose_decoding_panics_is_dead_lettered() {
    const EMPTY: &str = "\"\"";
    let Some(f) = fixture(1).await else { return };
    for payload in ["\"1c\"", EMPTY, "\"3c\""] {
        let record = KafkaRecord::bytes(&f.topic, payload).key("k");
        f.producer.send(record).await.unwrap();
    }
    let (seen, shutdown) = (Seen::new(), long_grace());
    let (log, stop) = (seen.clone(), shutdown.clone());
    let handler = move |message: KafkaMessage<Cents>| {
        log.push(message.payload.0);
        if message.payload.0 == 3 {
            stop.trigger();
        }
        async { Outcome::Ok(()) }
    };
    timeout(LIMIT, f.consumer().await.run(&shutdown, handler))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(seen.all(), [1, 3]);
    assert_eq!(f.committed(1).await, [Some(3)]);
    let dead = f.dead_letters(1).await;
    assert_eq!(dead[0].payload.as_deref(), Some(EMPTY.as_bytes()));
}

/// A program in another language can send such a message. It must not hold up its partition.
#[tokio::test(flavor = "multi_thread")]
async fn a_header_name_that_is_not_utf8_costs_only_that_header() {
    let Some(f) = fixture(1).await else { return };
    f.send("k", [1]).await;
    odd_header::send(&f.topic, "2").await;
    odd_header::send(&f.topic, "3").await;
    f.send("k", [4]).await;

    let (seen, shutdown) = (Seen::new(), long_grace());
    let (log, stop) = (seen.clone(), shutdown.clone());
    let handler = move |message: KafkaMessage<u64>| {
        log.push((message.payload, message.headers));
        let outcome = match message.payload {
            3 => Err("no such customer".to_string()),
            _ => Ok(()),
        };
        if message.payload == 4 {
            stop.trigger();
        }
        async { outcome }
    };
    timeout(LIMIT, f.consumer().await.run(&shutdown, handler))
        .await
        .unwrap()
        .unwrap();

    let trace = || vec![("trace".to_string(), Some(b"abc".to_vec()))];
    let given_up = (3, trace());
    assert_eq!(
        seen.all(),
        [
            (1, vec![]),
            (2, trace()),
            given_up.clone(),
            given_up.clone(),
            given_up,
            (4, vec![])
        ]
    );
    assert_eq!(f.committed(1).await, [Some(4)]);
    let dead = f.dead_letters(1).await;
    assert_eq!(dead[0].payload.as_deref(), Some(&b"3"[..]));
    assert_eq!(dead[0].header("trace"), Some(&b"abc"[..]));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dead_letter_must_be_confirmed_before_the_offset_moves() {
    let Some(mut f) = fixture(1).await else {
        return;
    };
    f.send("k", 0..2).await;
    // No broker accepts this name.
    f.config.dead_letter_topic = "not/a/topic".into();
    f.config.send_timeout_secs = 1;
    let consumer = f.consumer().await;

    let (seen, shutdown) = (Seen::new(), long_grace());
    let log = seen.clone();
    let stop = shutdown.clone();
    let run = tokio::spawn(async move {
        let handler = move |message: KafkaMessage<u64>| {
            log.push(message.payload);
            async { Outcome::Err("always".into()) }
        };
        consumer.run(&stop, handler).await
    });
    seen.wait_for(3).await;
    sleep(Duration::from_secs(2)).await;
    assert_eq!(seen.all(), [0, 0, 0], "the next message has to wait");
    assert_eq!(f.committed(1).await, [None]);

    shutdown.trigger();
    timeout(Duration::from_secs(10), run)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(f.committed(1).await, [None]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crash_before_the_commit_redelivers() {
    let Some(f) = fixture(1).await else { return };
    f.send("k", 0..3).await;
    let (seen, shutdown) = (Seen::new(), long_grace());

    let (log, consumer, stop) = (seen.clone(), f.consumer().await, shutdown.clone());
    let crashing = tokio::spawn(async move {
        let handler = move |message: KafkaMessage<u64>| {
            let log = log.clone();
            async move {
                log.push(message.payload);
                if message.payload == 1 {
                    std::future::pending::<()>().await;
                }
                Outcome::Ok(())
            }
        };
        consumer.run(&stop, handler).await
    });
    seen.wait_for(2).await;
    eventually("the first commit", || async {
        (f.committed(1).await == [Some(1)]).then_some(())
    })
    .await;
    crashing.abort();
    assert!(crashing.await.unwrap_err().is_cancelled());

    let (log, stop) = (seen.clone(), shutdown.clone());
    let handler = move |message: KafkaMessage<u64>| {
        log.push(message.payload);
        if message.payload == 2 {
            stop.trigger();
        }
        async { Outcome::Ok(()) }
    };
    timeout(LIMIT, f.consumer().await.run(&shutdown, handler))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(seen.all(), [0, 1, 1, 2]);
    assert_eq!(f.committed(1).await, [Some(3)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn partitions_run_side_by_side_and_each_in_order() {
    const COUNT: usize = 90;
    let Some(mut f) = fixture(6).await else {
        return;
    };
    f.config.concurrency = 3;
    for n in 0..COUNT as u64 {
        f.send(&(n % 15).to_string(), [n]).await;
    }
    let (seen, shutdown) = (Seen::new(), long_grace());
    let busy: Arc<[AtomicUsize; 6]> = Arc::default();
    let total = Arc::new(AtomicUsize::new(0));
    let most = Arc::new(AtomicUsize::new(0));
    let (log, stop, highest) = (seen.clone(), shutdown.clone(), Arc::clone(&most));
    let handler = move |message: KafkaMessage<u64>| {
        let (log, stop, highest) = (log.clone(), stop.clone(), Arc::clone(&highest));
        let (busy, total) = (Arc::clone(&busy), Arc::clone(&total));
        async move {
            let partition = message.position.partition as usize;
            let alone = busy[partition].fetch_add(1, Ordering::SeqCst) == 0;
            highest.fetch_max(total.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            sleep(Duration::from_millis(5 + message.payload % 4 * 10)).await;
            total.fetch_sub(1, Ordering::SeqCst);
            busy[partition].fetch_sub(1, Ordering::SeqCst);
            assert!(alone, "two messages of partition {partition} at once");
            if message.payload % 10 == 3 && message.delivery_count == 1 {
                return Err("once".to_string());
            }
            log.push(message.position.clone());
            if log.all().len() == COUNT {
                stop.trigger();
            }
            Ok(())
        }
    };
    timeout(LIMIT, f.consumer().await.run(&shutdown, handler))
        .await
        .unwrap()
        .unwrap();

    let mut next: HashMap<i32, i64> = HashMap::new();
    for position in seen.all() {
        let expected = next.entry(position.partition).or_default();
        assert_eq!(
            position.offset, *expected,
            "partition {}",
            position.partition
        );
        *expected += 1;
    }
    assert!(next.len() > 1, "keys reached only one partition");
    assert_eq!(most.load(Ordering::SeqCst), 3, "concurrency");
    for (partition, committed) in f.committed(6).await.into_iter().enumerate() {
        assert_eq!(committed, next.get(&(partition as i32)).copied());
    }
}

/// A second consumer joins while the first has work in progress on every partition.
async fn rebalance(assignor: &str) {
    const PARTITIONS: i32 = 4;
    const COUNT: usize = 200;
    let Some(mut f) = fixture(PARTITIONS).await else {
        return;
    };
    let assignment = "partition.assignment.strategy".to_string();
    f.config.options.insert(assignment, assignor.to_string());
    for n in 0..COUNT as u64 {
        f.send(&(n % 20).to_string(), [n]).await;
    }

    let (seen, shutdown) = (Seen::new(), long_grace());
    let start = |name: &'static str, consumer: KafkaConsumer| {
        let (log, stop) = (seen.clone(), shutdown.clone());
        tokio::spawn(async move {
            let handler = move |message: KafkaMessage<u64>| {
                let log = log.clone();
                async move {
                    sleep(Duration::from_millis(150)).await;
                    log.push((name, message.position));
                    Outcome::Ok(())
                }
            };
            consumer.run(&stop, handler).await
        })
    };
    let first = start("first", f.consumer().await);
    seen.wait_for(8).await;
    let second = start("second", f.consumer().await);
    let all = seen.wait_for(COUNT).await;
    shutdown.trigger();
    for run in [first, second] {
        timeout(LIMIT, run).await.unwrap().unwrap().unwrap();
    }

    assert_eq!(seen.all().len(), COUNT, "a planned move repeats nothing");
    let mut next: HashMap<i32, i64> = HashMap::new();
    let mut owner: HashMap<i32, &str> = HashMap::new();
    let mut moves = 0;
    for (name, position) in all {
        let expected = next.entry(position.partition).or_default();
        assert_eq!(
            position.offset, *expected,
            "partition {}",
            position.partition
        );
        *expected += 1;
        if owner
            .insert(position.partition, name)
            .is_some_and(|old| old != name)
        {
            moves += 1;
        }
    }
    assert!(moves > 0, "no partition moved, so nothing was tested");
    for (partition, committed) in f.committed(PARTITIONS).await.into_iter().enumerate() {
        assert_eq!(committed, next.get(&(partition as i32)).copied());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_consumer_takes_over_cleanly() {
    rebalance("range").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_consumer_takes_over_cleanly_when_cooperative() {
    rebalance("cooperative-sticky").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_partition_is_taken_from_a_handler_that_does_not_finish() {
    let Some(f) = fixture(1).await else { return };
    f.send("k", [7]).await;
    let grace = Duration::from_secs(1);
    let (seen, shutdown) = (Seen::new(), shutdown_within(grace));
    let start = |name: &'static str, consumer: KafkaConsumer| {
        let (log, stop) = (seen.clone(), shutdown.clone());
        tokio::spawn(async move {
            let handler = move |_: KafkaMessage<u64>| {
                let log = log.clone();
                async move {
                    log.push((name, "started"));
                    sleep(Duration::from_secs(4)).await;
                    log.push((name, "finished"));
                    Outcome::Ok(())
                }
            };
            consumer.run(&stop, handler).await
        })
    };
    // With one partition the group may leave it where it is, so several may have to join.
    let mut runs = vec![start("first", f.consumer().await)];
    seen.wait_for(1).await;
    for name in ["second", "third", "fourth"] {
        runs.push(start(name, f.consumer().await));
    }
    let done = eventually("one finish", || async {
        let all = seen.all();
        all.iter()
            .any(|(_, what)| *what == "finished")
            .then_some(all)
    })
    .await;
    eventually("the commit", || async {
        (f.committed(1).await == [Some(1)]).then_some(())
    })
    .await;
    let finished = done.iter().filter(|(_, what)| *what == "finished").count();
    assert_eq!(finished, 1, "{done:?}");
    assert!(
        done.len() > 2,
        "the first handler was not stopped: {done:?}"
    );
    shutdown.trigger();
    for run in runs {
        timeout(LIMIT, run).await.unwrap().unwrap().unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slow_message_is_finished_before_its_partition_moves() {
    let Some(f) = fixture(2).await else { return };
    // Enough keys to reach both partitions.
    const COUNT: usize = 12;
    for n in 0..COUNT as u64 {
        f.send(&n.to_string(), [n]).await;
    }
    let (seen, shutdown) = (Seen::new(), long_grace());
    let resume = Arc::new(Notify::new());
    let start = |name: &'static str, consumer: KafkaConsumer, wait: Option<Arc<Notify>>| {
        let (log, stop) = (seen.clone(), shutdown.clone());
        tokio::spawn(async move {
            let handler = move |message: KafkaMessage<u64>| {
                let (log, wait) = (log.clone(), wait.clone());
                async move {
                    log.push((name, "started", message.position.clone()));
                    if let Some(wait) = wait.filter(|_| message.position.offset == 0) {
                        wait.notified().await;
                    }
                    log.push((name, "finished", message.position));
                    Outcome::Ok(())
                }
            };
            consumer.run(&stop, handler).await
        })
    };
    let first = start("first", f.consumer().await, Some(Arc::clone(&resume)));
    seen.wait_for(2).await;
    let second = start("second", f.consumer().await, None);

    // Long enough for the group to ask for a partition back.
    sleep(Duration::from_secs(4)).await;
    let before = seen.all();
    assert_eq!(before.len(), 2, "the partition moved too early: {before:?}");
    assert_eq!(f.committed(2).await, [None, None]);
    resume.notify_waiters();

    let all = seen.wait_for(2 * COUNT).await;
    shutdown.trigger();
    for run in [first, second] {
        timeout(LIMIT, run).await.unwrap().unwrap().unwrap();
    }
    assert_eq!(seen.all().len(), 2 * COUNT, "nothing is handled twice");
    let by_second: Vec<_> = all.iter().filter(|(name, ..)| *name == "second").collect();
    let moved = by_second.first().expect("no partition moved").2.partition;
    let of_moved: Vec<_> = all
        .iter()
        .filter(|(.., position)| position.partition == moved)
        .map(|(_, what, position)| (*what, position.offset))
        .collect();
    let in_order: Vec<_> = (0..of_moved.len() as i64 / 2)
        .flat_map(|offset| [("started", offset), ("finished", offset)])
        .collect();
    assert_eq!(of_moved, in_order);
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_finishes_and_commits_the_current_message_only() {
    let Some(f) = fixture(1).await else { return };
    f.send("k", 0..3).await;
    let (seen, shutdown) = (Seen::new(), long_grace());
    let (log, stop) = (seen.clone(), shutdown.clone());
    let handler = move |message: KafkaMessage<u64>| {
        let (log, stop) = (log.clone(), stop.clone());
        async move {
            stop.trigger();
            sleep(Duration::from_millis(700)).await;
            log.push(message.payload);
            Outcome::Ok(())
        }
    };
    timeout(LIMIT, f.consumer().await.run(&shutdown, handler))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(seen.all(), [0]);
    assert_eq!(f.committed(1).await, [Some(1)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_does_not_wait_past_the_grace_period_or_for_retries() {
    let Some(f) = fixture(1).await else { return };
    f.send("k", [0]).await;
    for stuck in [true, false] {
        let mut config = f.config.clone();
        config.first_pause_ms = 60_000;
        config.longest_pause_ms = 60_000;
        let consumer = KafkaConsumer::connect(&config, &[&f.topic]).await.unwrap();
        let grace = Duration::from_secs(if stuck { 1 } else { 30 });
        let (shutdown, seen) = (shutdown_within(grace), Seen::new());
        let (stop, log) = (shutdown.clone(), seen.clone());
        let run = tokio::spawn(async move {
            let handler = move |_: KafkaMessage<u64>| {
                log.push(());
                async move {
                    if stuck {
                        std::future::pending::<()>().await;
                    }
                    Outcome::Err("again later".into())
                }
            };
            consumer.run(&stop, handler).await
        });
        seen.wait_for(1).await;
        sleep(Duration::from_millis(200)).await;
        let started = Instant::now();
        shutdown.trigger();
        timeout(LIMIT, run).await.unwrap().unwrap().unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(6),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(f.committed(1).await, [None], "it is delivered again");
    }
}

/// Two partitions: the handler of one never returns, by waiting or by blocking its thread.
#[tokio::test(flavor = "multi_thread")]
async fn a_handler_that_never_returns_holds_up_neither_the_stop_nor_other_partitions() {
    for blocks in [false, true] {
        let Some(f) = fixture(2).await else { return };
        // Enough keys to reach both partitions.
        for n in 0..12 {
            f.send(&n.to_string(), [n]).await;
        }
        let shutdown = shutdown_within(Duration::from_secs(2));
        let (seen, release) = (Seen::new(), Arc::new(AtomicUsize::new(0)));
        let (log, stop, released) = (seen.clone(), shutdown.clone(), Arc::clone(&release));
        let (consumer, for_run) = (f.consumer().await, shutdown.clone());
        let run = tokio::spawn(async move {
            let handler = move |message: KafkaMessage<u64>| {
                let (log, stop, released) = (log.clone(), stop.clone(), Arc::clone(&released));
                async move {
                    log.push(message.position.partition);
                    if message.position.partition == 0 {
                        while blocks && released.load(Ordering::SeqCst) == 0 {
                            std::thread::sleep(Duration::from_millis(20));
                        }
                        std::future::pending::<()>().await;
                    }
                    // Finishes after the stop began, within the grace period.
                    stop.triggered().await;
                    sleep(Duration::from_millis(500)).await;
                    Outcome::Ok(())
                }
            };
            consumer.run(&for_run, handler).await
        });
        seen.wait_for(2).await;
        let started = Instant::now();
        shutdown.trigger();
        let result = timeout(LIMIT, run).await;
        release.store(1, Ordering::SeqCst);
        result.unwrap().unwrap().unwrap();
        let took = started.elapsed();
        assert!(took < Duration::from_secs(8), "blocks: {blocks}, {took:?}");
        assert_eq!(seen.all().len(), 2, "no message was started after the stop");
        assert_eq!(f.committed(2).await, [None, Some(1)], "blocks: {blocks}");
    }
}

/// The way an app does it in `App::on_start`: the app's stop waits for the consumer.
#[tokio::test(flavor = "multi_thread")]
async fn a_consumer_can_be_a_background_task_of_the_app() {
    let Some(f) = fixture(1).await else { return };
    f.send("k", 0..2).await;
    let (seen, shutdown) = (Seen::new(), long_grace());
    let (log, consumer) = (seen.clone(), f.consumer().await);
    shutdown.spawn("numbers", move |shutdown| async move {
        let handler = move |message: KafkaMessage<u64>| {
            let log = log.clone();
            async move {
                log.push((message.payload, "started"));
                sleep(Duration::from_millis(700)).await;
                log.push((message.payload, "finished"));
                Outcome::Ok(())
            }
        };
        consumer.run(&shutdown, handler).await.unwrap();
    });
    seen.wait_for(1).await;
    timeout(LIMIT, shutdown.run_cleanup()).await.unwrap();
    assert_eq!(seen.all(), [(0, "started"), (0, "finished")]);
    assert_eq!(f.committed(1).await, [Some(1)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_near_the_size_limit_can_be_dead_lettered() {
    let Some(mut f) = fixture(1).await else {
        return;
    };
    // Allowed by the broker, but over the client's usual limit for sending.
    let size = 1_020_000;
    let mut config = f.config.clone();
    config
        .options
        .insert("message.max.bytes".into(), "2000000".into());
    let producer = KafkaProducer::connect(&config).await.unwrap();
    let record = KafkaRecord::bytes(&f.topic, vec![b'x'; size]);
    producer.send(record).await.unwrap();

    f.config.tries = 1;
    let shutdown = long_grace();
    let (consumer, stop) = (f.consumer().await, shutdown.clone());
    let run = tokio::spawn(async move {
        let handler = |_: KafkaMessage<Option<Vec<u8>>>| async { Outcome::Err("no".into()) };
        consumer.run_raw(&stop, handler).await
    });
    let dead = f.dead_letters(1).await;
    assert_eq!(dead[0].payload.as_ref().unwrap().len(), size);
    shutdown.trigger();
    timeout(LIMIT, run).await.unwrap().unwrap().unwrap();
}

/// The largest message that the topic takes: with the reasons in its headers, its dead letter is
/// larger than that. Whatever comes of it, the messages behind it must be handled.
#[tokio::test(flavor = "multi_thread")]
async fn a_dead_letter_never_holds_up_its_partition_with_its_size() {
    let text = |size| vec![b'x'; size];
    // Broker and topic count what arrives, so another service can send far more than 1 MiB.
    for (compression, largest, is_kept) in [
        ("none", text(1_048_480), true),
        ("gzip", text(3_000_000), true),
        ("none", noise(1, 1_048_480), false),
    ] {
        let Some(mut f) = fixture(1).await else {
            return;
        };
        let mut config = f.config.clone();
        config.options = [
            ("message.max.bytes".into(), "10000000".into()),
            ("compression.type".into(), compression.into()),
        ]
        .into();
        let producer = KafkaProducer::connect(&config).await.unwrap();
        for payload in [largest.clone(), b"small".to_vec()] {
            let record = KafkaRecord::bytes(&f.topic, payload).key("k");
            let record = record.header("trace", "7");
            producer.send(record).await.unwrap();
        }

        f.config.tries = 1;
        let (consumer, seen, shutdown) = (f.consumer().await, Seen::new(), long_grace());
        let (log, stop) = (seen.clone(), shutdown.clone());
        let run = tokio::spawn(async move {
            let handler = move |message: KafkaMessage<Option<Vec<u8>>>| {
                let size = message.payload.unwrap().len();
                log.push(size);
                async move { if size > 5 { Err("no") } else { Ok(()) } }
            };
            consumer.run_raw(&stop, handler).await
        });
        assert_eq!(seen.wait_for(2).await, [largest.len(), 5]);
        let dead = f.dead_letters(1).await.remove(0);
        let headers: Vec<_> = dead.headers.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(dead.payload, is_kept.then_some(largest));
        assert_eq!(dead.key.is_some(), is_kept);
        assert_eq!(headers.contains(&"trace"), is_kept, "{headers:?}");
        assert_eq!(dead.header("dead-letter-offset"), Some(&b"0"[..]));
        assert_eq!(dead.header("dead-letter-reason"), Some(&b"no"[..]));
        shutdown.trigger();
        timeout(LIMIT, run).await.unwrap().unwrap().unwrap();
    }
}

/// Each of these is small enough for the topic, but two in one batch are not.
#[tokio::test(flavor = "multi_thread")]
async fn dead_letters_that_are_sent_together_keep_their_content() {
    const COUNT: usize = 12;
    let Some(mut f) = fixture(6).await else {
        return;
    };
    f.limit_dead_letters(300_000).await;
    let too_large = KafkaRecord::bytes(format!("{}.dlq", f.topic), noise(1, 400_000));
    let refused = f.producer.send(too_large).await.unwrap_err();
    assert!(refused.to_string().contains("too large"), "{refused}");
    for n in 0..COUNT {
        let record = KafkaRecord::bytes(&f.topic, noise(n, 200_000));
        f.producer.send(record.key(n.to_string())).await.unwrap();
    }
    f.config.tries = 1;
    let shutdown = long_grace();
    let (consumer, stop) = (f.consumer().await, shutdown.clone());
    let run = tokio::spawn(async move {
        let handler = |_: KafkaMessage<Option<Vec<u8>>>| async { Outcome::Err("no".into()) };
        consumer.run_raw(&stop, handler).await
    });
    let dead = f.dead_letters(COUNT).await;
    let sizes = dead.iter().map(|dead| dead.payload.as_ref().map(Vec::len));
    let kept = sizes.filter(|size| *size == Some(200_000));
    assert_eq!(kept.count(), COUNT);
    shutdown.trigger();
    timeout(LIMIT, run).await.unwrap().unwrap().unwrap();
}

/// Bytes that no compression makes smaller, others for each `seed`.
fn noise(seed: usize, size: usize) -> Vec<u8> {
    let mut state = seed as u64 + 1;
    let next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state as u8
    };
    std::iter::repeat_with(next).take(size).collect()
}

/// An outage, acted out by the client library's own pretend broker.
#[tokio::test(flavor = "multi_thread")]
async fn an_outage_is_survived_and_does_not_block_shutdown() {
    let cluster = MockCluster::new(1).unwrap();
    cluster.create_topic("t", 1, 1).unwrap();
    let config = KafkaConfig {
        brokers: vec![cluster.bootstrap_servers()],
        group_id: "g".into(),
        request_timeout_secs: 2,
        first_pause_ms: 50,
        ..Default::default()
    };
    let producer = KafkaProducer::connect(&config).await.unwrap();
    for n in 0..2 {
        producer
            .send(KafkaRecord::json("t", &n).unwrap())
            .await
            .unwrap();
    }
    let consumer = KafkaConsumer::connect(&config, &["t"]).await.unwrap();
    let (seen, shutdown, resume) = (Seen::new(), long_grace(), Arc::new(Notify::new()));
    let (log, stop, wait) = (seen.clone(), shutdown.clone(), Arc::clone(&resume));
    let run = tokio::spawn(async move {
        let handler = move |message: KafkaMessage<u64>| {
            let (log, wait) = (log.clone(), Arc::clone(&wait));
            async move {
                log.push(message.payload);
                wait.notified().await;
                Outcome::Ok(())
            }
        };
        consumer.run(&stop, handler).await
    });

    seen.wait_for(1).await;
    cluster.broker_down(1).unwrap();
    resume.notify_one();
    sleep(Duration::from_secs(3)).await;
    assert!(!run.is_finished(), "an outage must not end the loop");
    cluster.broker_up(1).unwrap();
    producer
        .send(KafkaRecord::json("t", &2).unwrap())
        .await
        .unwrap();
    resume.notify_one();
    let all = seen.wait_for(3).await;
    assert_eq!(all, [0, 1, 2]);

    cluster.broker_down(1).unwrap();
    let started = Instant::now();
    shutdown.trigger();
    resume.notify_one();
    timeout(LIMIT, run).await.unwrap().unwrap().unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(8),
        "{:?}",
        started.elapsed()
    );
}

/// The app starts first, and the broker later.
#[tokio::test(flavor = "multi_thread")]
async fn a_broker_that_comes_up_after_the_start_is_found() {
    let cluster = MockCluster::new(1).unwrap();
    cluster.create_topic("t", 1, 1).unwrap();
    cluster.broker_down(1).unwrap();
    let mut config = KafkaConfig {
        brokers: vec![cluster.bootstrap_servers()],
        group_id: "g".into(),
        connect_timeout_secs: 1,
        ..Default::default()
    };
    let producer = KafkaProducer::connect(&config).await.unwrap();
    let consumer = KafkaConsumer::connect(&config, &["t"]).await.unwrap();
    config.required = true;
    let error = KafkaConsumer::connect(&config, &["t"]).await.err().unwrap();
    assert!(matches!(error, KafkaError::Connect { .. }), "{error}");

    let (seen, shutdown) = (Seen::new(), long_grace());
    let (log, stop) = (seen.clone(), shutdown.clone());
    let run = tokio::spawn(async move {
        let handler = move |message: KafkaMessage<u64>| {
            log.push(message.payload);
            async { Outcome::Ok(()) }
        };
        consumer.run(&stop, handler).await
    });
    sleep(Duration::from_secs(1)).await;
    assert!(!run.is_finished(), "a missing broker must not end the loop");
    cluster.broker_up(1).unwrap();
    let record = KafkaRecord::json("t", &7).unwrap();
    producer.send(record).await.unwrap();
    assert_eq!(seen.wait_for(1).await, [7]);
    shutdown.trigger();
    timeout(LIMIT, run).await.unwrap().unwrap().unwrap();
}

/// A message is given up on while no broker is there to take its dead letter.
#[tokio::test(flavor = "multi_thread")]
async fn a_dead_letter_outlasts_an_outage() {
    let cluster = MockCluster::new(1).unwrap();
    for topic in ["t", "t.dlq"] {
        cluster.create_topic(topic, 1, 1).unwrap();
    }
    let config = KafkaConfig {
        brokers: vec![cluster.bootstrap_servers()],
        group_id: "g".into(),
        send_timeout_secs: 1,
        tries: 1,
        first_pause_ms: 50,
        ..Default::default()
    };
    let producer = KafkaProducer::connect(&config).await.unwrap();
    for n in 0..2 {
        let record = KafkaRecord::json("t", &n).unwrap();
        producer.send(record).await.unwrap();
    }
    let consumer = KafkaConsumer::connect(&config, &["t"]).await.unwrap();
    let (seen, shutdown, resume) = (Seen::new(), long_grace(), Arc::new(Notify::new()));
    let (log, stop, wait) = (seen.clone(), shutdown.clone(), Arc::clone(&resume));
    let run = tokio::spawn(async move {
        let handler = move |message: KafkaMessage<u64>| {
            let (log, wait) = (log.clone(), Arc::clone(&wait));
            async move {
                log.push(message.payload);
                if message.payload == 0 {
                    wait.notified().await;
                    return Err("no such customer".to_string());
                }
                Ok(())
            }
        };
        consumer.run(&stop, handler).await
    });
    seen.wait_for(1).await;
    cluster.broker_down(1).unwrap();
    resume.notify_one();
    sleep(Duration::from_secs(3)).await;
    assert_eq!(seen.all(), [0], "the next message has to wait");
    cluster.broker_up(1).unwrap();
    assert_eq!(seen.wait_for(2).await, [0, 1]);
    shutdown.trigger();
    timeout(LIMIT, run).await.unwrap().unwrap().unwrap();

    let reader = KafkaConfig {
        group_id: "reader".into(),
        ..config
    };
    let reader = KafkaConsumer::connect(&reader, &["t.dlq"]).await.unwrap();
    let dead = timeout(LIMIT, reader.messages::<u64>().next()).await;
    let dead = dead.unwrap().unwrap().unwrap();
    assert_eq!(dead.payload, 0);
    assert_eq!(dead.header("dead-letter-offset"), Some(&b"0"[..]));
}

/// A commit and a dead letter are tried until they work, so a pause of 0 is not for them. Someone
/// who may not write to a topic would otherwise fill the log, and keep the brokers busy.
#[tokio::test]
async fn a_broker_that_refuses_is_not_asked_without_a_pause() {
    for (request, says) in [
        (RDKafkaApiKey::OffsetCommit, "offsets were not committed"),
        (RDKafkaApiKey::Produce, "dead letter was not confirmed"),
    ] {
        let cluster = MockCluster::new(1).unwrap();
        for topic in ["t", "t.dlq"] {
            cluster.create_topic(topic, 1, 1).unwrap();
        }
        let config = KafkaConfig {
            brokers: vec![cluster.bootstrap_servers()],
            group_id: "g".into(),
            tries: 1,
            longest_pause_ms: 0,
            ..Default::default()
        };
        let producer = KafkaProducer::connect(&config).await.unwrap();
        let record = KafkaRecord::json("t", &0).unwrap();
        producer.send(record).await.unwrap();
        let refused = RDKafkaRespErr::RD_KAFKA_RESP_ERR_TOPIC_AUTHORIZATION_FAILED;
        cluster.request_errors(request, &[refused; 10_000]);

        let consumer = KafkaConsumer::connect(&config, &["t"]).await.unwrap();
        let (logs, _guard) = support::common::Logs::capture();
        let is_commit = request == RDKafkaApiKey::OffsetCommit;
        let handler = move |_: KafkaMessage<u64>| async move {
            is_commit
                .then_some(())
                .ok_or("no such customer".to_string())
        };
        let count = || logs.text().matches(says).count();
        let a_second_of_it = async {
            eventually("the first refusal", async || (count() > 0).then_some(())).await;
            sleep(Duration::from_secs(1)).await;
        };
        let shutdown = long_grace();
        tokio::select! {
            ended = consumer.run(&shutdown, handler) => panic!("{ended:?}"),
            () = a_second_of_it => {}
        }
        assert!(count() < 40, "{says}: {} times in a second", count());
    }
}

/// The usual pause after a refusal is longer here than all the time there is for the last commit.
#[tokio::test]
async fn shutdown_commits_what_was_refused_before_but_does_not_wait_for_ever() {
    // Once while the consumer runs and once more at the end, or always.
    for (refusals, expected) in [(2, Some(1)), (10_000, None)] {
        let cluster = MockCluster::new(1).unwrap();
        cluster.create_topic("t", 1, 1).unwrap();
        let config = KafkaConfig {
            brokers: vec![cluster.bootstrap_servers()],
            group_id: "g".into(),
            request_timeout_secs: 3,
            first_pause_ms: 30_000,
            ..Default::default()
        };
        let producer = KafkaProducer::connect(&config).await.unwrap();
        let record = KafkaRecord::json("t", &0).unwrap();
        producer.send(record).await.unwrap();
        let refused = RDKafkaRespErr::RD_KAFKA_RESP_ERR_TOPIC_AUTHORIZATION_FAILED;
        cluster.request_errors(RDKafkaApiKey::OffsetCommit, &vec![refused; refusals]);

        let consumer = KafkaConsumer::connect(&config, &["t"]).await.unwrap();
        let (logs, _guard) = support::common::Logs::capture();
        let count = || logs.text().matches("not committed, trying again").count();
        let shutdown = long_grace();
        let run = consumer.run(&shutdown, |_: KafkaMessage<u64>| async { Outcome::Ok(()) });
        let stop = async {
            eventually("the first refusal", async || (count() > 0).then_some(())).await;
            shutdown.trigger();
            Instant::now()
        };
        let (ended, stopping) = timeout(LIMIT, async { tokio::join!(run, stop) })
            .await
            .unwrap();
        ended.unwrap();
        let took = stopping.elapsed();
        assert!(took < Duration::from_secs(5), "{refusals}: {took:?}");
        assert!(count() <= 20, "{refusals}: {} tries", count());

        assert_eq!(committed(&config, "t", 1).await, [expected], "{refusals}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn raw_payloads_can_be_handled_after_a_stream() {
    let Some(f) = fixture(1).await else { return };
    f.producer
        .send(KafkaRecord::bytes(&f.topic, vec![0_u8, 255]))
        .await
        .unwrap();
    let consumer = f.consumer().await;
    // Read, but not committed, so `run` gets it again.
    let first = timeout(LIMIT, consumer.raw_messages().next())
        .await
        .unwrap();
    assert_eq!(first.unwrap().unwrap().position.offset, 0);

    let (seen, shutdown) = (Seen::new(), long_grace());
    let (log, stop) = (seen.clone(), shutdown.clone());
    let handler = move |message: KafkaMessage<Option<Vec<u8>>>| {
        log.push(message.payload);
        stop.trigger();
        async { Outcome::Ok(()) }
    };
    timeout(LIMIT, consumer.run_raw(&shutdown, handler))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(seen.all(), [Some(vec![0, 255])]);
    assert_eq!(f.committed(1).await, [Some(1)]);
}

#[tokio::test]
async fn a_consumer_needs_topics_and_a_group() {
    let config = KafkaConfig::default();
    for (topics, word) in [(&["t"][..], "group_id"), (&[][..], "topics")] {
        let error = KafkaConsumer::connect(&config, topics).await.err().unwrap();
        assert!(matches!(error, KafkaError::InvalidConfig(_)), "{error}");
        assert!(error.to_string().contains(word), "{error}");
    }
}

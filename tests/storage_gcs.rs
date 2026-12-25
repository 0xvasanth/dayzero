//! Cloud Storage against fake-gcs-server, and against a local server for failures.
#![cfg(feature = "gcs")]

#[path = "support/gcp/mod.rs"]
mod gcp;
#[path = "support/http/mod.rs"]
mod server;
#[path = "support/clients/mod.rs"]
mod support;

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use base64::{Engine, engine::general_purpose::STANDARD};
use bytes::Bytes;
use crc32c::crc32c;
use dayzero::config::{Config, GcpConfig, HttpConfig, StorageConfig, StorageKind};
use dayzero::gcp::{Gcp, GcpError};
use dayzero::http::HttpError;
use dayzero::storage::gcs::{Conditions, NewObject, ObjectUpdate};
use dayzero::storage::{Gcs, Storage, StorageError};
use futures::{StreamExt, TryStreamExt, stream};
use serde_json::json;
use server::{Recorded, Reply, Server};

const PIECE: usize = 8 * 1024 * 1024;

/// A client and a new bucket, or `None` if the emulator is not running.
async fn emulator() -> Option<(Gcs, String)> {
    let url = gcp::storage_url();
    if !support::available("fake-gcs-server", &url).await {
        return None;
    }
    let google = gcp::client(&url).await;
    let bucket = gcp::new_bucket(&google).await;
    Some((Gcs::new(&google), bucket))
}

/// Bytes that differ from place to place, so that mixed-up pieces are noticed.
fn pattern(size: usize) -> Bytes {
    (0..size).map(|at| (at * 31 % 251) as u8).collect()
}

fn if_generation(generation: i64) -> Conditions {
    Conditions {
        if_generation: Some(generation),
        ..Default::default()
    }
}

#[tokio::test]
async fn keys_of_every_kind_make_the_round_trip() {
    let Some((storage, bucket)) = emulator().await else {
        return;
    };
    let keys = [
        "plain.txt",
        "a/b/c.txt",
        "with space & more?#.txt",
        "ünï/日本語.txt",
        "100%25+x=1",
        "x//y",
    ];
    for key in keys {
        let info = storage
            .put_object(&bucket, key, key.as_bytes().to_vec(), "text/plain")
            .await
            .unwrap();
        assert_eq!(info.key, key);
        assert_eq!(info.size, key.len() as u64);
        let contents = storage.get_object(&bucket, key, 1000).await.unwrap();
        assert_eq!(contents, key.as_bytes());
        let info = storage.object_info(&bucket, key).await.unwrap();
        assert_eq!(info.key, key);
        assert_eq!(info.content_type.as_deref(), Some("text/plain"));
        assert!(info.last_modified.is_some() && info.md5.is_some());
    }
    let page = storage.list_objects(&bucket, "", None, 100).await.unwrap();
    assert_eq!(page.objects.len(), keys.len());

    for key in keys {
        storage.delete_object(&bucket, key).await.unwrap();
        storage.delete_object(&bucket, key).await.unwrap();
        let error = storage.object_info(&bucket, key).await.unwrap_err();
        assert!(error.is_not_found(), "{error}");
        assert!(
            storage
                .get_object(&bucket, key, 1)
                .await
                .unwrap_err()
                .is_not_found()
        );
    }
}

#[tokio::test]
async fn large_streams_are_uploaded_in_pieces() {
    let Some((storage, bucket)) = emulator().await else {
        return;
    };
    // Around the piece size, where the last piece is decided.
    for size in [
        0,
        1,
        PIECE - 1,
        PIECE,
        PIECE + 1,
        2 * PIECE,
        2 * PIECE + 12345,
    ] {
        let contents = pattern(size);
        let chunks: Vec<_> = contents
            .chunks(1_000_003)
            .map(|chunk| Ok::<_, String>(Bytes::copy_from_slice(chunk)))
            .collect();
        let info = storage
            .put_stream(&bucket, "big", stream::iter(chunks), "video/mp4")
            .await
            .unwrap();
        assert_eq!(info.size, size as u64);
        assert_eq!(info.content_type.as_deref(), Some("video/mp4"));

        let stream = storage.get_stream(&bucket, "big").await.unwrap();
        let chunks: Vec<_> = stream.try_collect().await.unwrap();
        assert!(chunks.concat() == contents, "{size}");
    }
    // One large buffer takes the same way.
    let contents = pattern(PIECE + 7);
    storage
        .put_object(&bucket, "big", contents.clone(), "video/mp4")
        .await
        .unwrap();
    let back = storage.get_object(&bucket, "big", contents.len()).await;
    assert!(back.unwrap() == contents);
}

#[tokio::test]
async fn a_failing_source_leaves_no_object() {
    let Some((storage, bucket)) = emulator().await else {
        return;
    };
    for good in [10, 2 * PIECE] {
        let source = stream::iter([Ok(pattern(good)), Err("disk on fire")]);
        let error = storage
            .put_stream(&bucket, "k", source, "text/plain")
            .await
            .unwrap_err();
        assert!(matches!(error, GcpError::Source { .. }));
        assert!(error.to_string().contains("disk on fire"));
        assert!(
            storage
                .object_info(&bucket, "k")
                .await
                .unwrap_err()
                .is_not_found()
        );
    }
}

#[tokio::test]
async fn downloads_into_memory_have_a_limit() {
    let Some((storage, bucket)) = emulator().await else {
        return;
    };
    storage
        .put_object(&bucket, "k", "12345", "text/plain")
        .await
        .unwrap();
    assert_eq!(storage.get_object(&bucket, "k", 5).await.unwrap(), b"12345");
    let error = storage.get_object(&bucket, "k", 4).await.unwrap_err();
    assert!(matches!(error, GcpError::TooLarge { max_bytes: 4, .. }));
}

#[tokio::test]
async fn the_download_limit_holds_when_the_size_is_not_announced() {
    let server = Server::start(|_, _| Reply::status(200).body("12345").unknown_length()).await;
    let storage = storage(&server).await;
    // Also shows that calls can be made from spawned tasks.
    let (result, stored) = tokio::spawn(async move {
        let source = stream::iter([Ok::<_, String>(Bytes::from("x"))]);
        (
            storage.get_object("bucket", "k", 4).await,
            storage
                .put_stream("bucket", "k", source, "text/plain")
                .await,
        )
    })
    .await
    .unwrap();
    assert!(matches!(
        result,
        Err(GcpError::TooLarge { max_bytes: 4, .. })
    ));
    assert!(stored.is_err(), "the reply is not an object");
}

#[tokio::test]
async fn metadata_is_stored_and_merged() {
    let Some((storage, bucket)) = emulator().await else {
        return;
    };
    let new = NewObject {
        cache_control: Some("no-store".into()),
        metadata: BTreeMap::from([("a".into(), "1".into()), ("b".into(), "2".into())]),
        ..NewObject::from("text/plain")
    };
    let info = storage.put_object(&bucket, "k", "x", new).await.unwrap();
    assert_eq!(info.cache_control.as_deref(), Some("no-store"));
    assert_eq!(info.metadata["b"], "2");

    let update = ObjectUpdate {
        content_type: Some("text/html".into()),
        metadata: BTreeMap::from([("b".into(), Some("3".into()))]),
        ..Default::default()
    };
    storage.update_object(&bucket, "k", &update).await.unwrap();
    let info = storage.object_info(&bucket, "k").await.unwrap();
    assert_eq!(info.content_type.as_deref(), Some("text/html"));
    assert_eq!(info.metadata["a"], "1");
    assert_eq!(info.metadata["b"], "3");
}

#[tokio::test]
async fn conditions_guard_against_other_writers() {
    let Some((storage, bucket)) = emulator().await else {
        return;
    };
    let create = storage.when(if_generation(0));
    create
        .put_object(&bucket, "k", "1", "text/plain")
        .await
        .unwrap();
    let error = create
        .put_object(&bucket, "k", "2", "text/plain")
        .await
        .unwrap_err();
    assert!(error.is_condition_failed(), "{error}");
    assert_eq!(storage.get_object(&bucket, "k", 9).await.unwrap(), b"1");

    let seen = storage.object_info(&bucket, "k").await.unwrap().generation;
    let update = storage.when(if_generation(seen));
    update
        .put_object(&bucket, "k", "3", "text/plain")
        .await
        .unwrap();
    assert!(
        update
            .put_object(&bucket, "k", "4", "text/plain")
            .await
            .unwrap_err()
            .is_condition_failed()
    );
}

#[tokio::test]
async fn listings_are_split_into_pages() {
    let Some((storage, bucket)) = emulator().await else {
        return;
    };
    for number in 0..5 {
        storage
            .put_object(&bucket, &format!("logs/{number}"), "x", "text/plain")
            .await
            .unwrap();
    }
    storage
        .put_object(&bucket, "other", "x", "text/plain")
        .await
        .unwrap();

    let mut keys = Vec::new();
    let mut cursor: Option<String> = None;
    let mut pages = 0;
    loop {
        let page = storage
            .list_objects(&bucket, "logs/", cursor.as_deref(), 2)
            .await
            .unwrap();
        assert!(page.objects.len() <= 2);
        keys.extend(page.objects.into_iter().map(|object| object.key));
        pages += 1;
        cursor = page.next;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(keys, ["logs/0", "logs/1", "logs/2", "logs/3", "logs/4"]);
    assert!(pages >= 3);
}

// From here on a local server plays Cloud Storage, to act out failures.

fn resource(contents: &[u8]) -> serde_json::Value {
    json!({
        "name": "k", "bucket": "bucket", "size": contents.len().to_string(),
        "generation": "7", "metageneration": "1",
        "crc32c": STANDARD.encode(crc32c(contents).to_be_bytes()),
    })
}

async fn storage(server: &Server) -> Gcs {
    Gcs::new(&gcp::client(&server.url).await)
}

#[tokio::test]
async fn requests_look_as_google_documents_them() {
    let server = Server::start(|request, _| match request.method.as_str() {
        "DELETE" => Reply::status(204),
        _ => Reply::json(resource(b"hi")),
    })
    .await;
    let storage = storage(&server).await.when(Conditions {
        generation: None,
        if_generation: Some(5),
        if_metageneration: Some(2),
    });
    storage
        .put_object("bucket", "a/b", "hi", "text/plain")
        .await
        .unwrap();
    let update = ObjectUpdate {
        metadata: BTreeMap::from([("gone".into(), None)]),
        ..Default::default()
    };
    storage
        .update_object("bucket", "a/b", &update)
        .await
        .unwrap();
    let old = storage.when(Conditions {
        generation: Some(3),
        ..Default::default()
    });
    old.object_info("bucket", "a/b").await.unwrap();
    old.delete_object("bucket", "a/b").await.unwrap();
    assert!(
        old.put_object("bucket", "a/b", "hi", "text/plain")
            .await
            .is_err()
    );

    let requests = server.requests();
    let targets: Vec<_> = requests.iter().map(|r| r.target.as_str()).collect();
    assert_eq!(
        targets,
        [
            "/upload/storage/v1/b/bucket/o?uploadType=multipart&ifGenerationMatch=5&ifMetagenerationMatch=2",
            "/storage/v1/b/bucket/o/a%2Fb?ifGenerationMatch=5&ifMetagenerationMatch=2",
            "/storage/v1/b/bucket/o/a%2Fb?generation=3",
            "/storage/v1/b/bucket/o/a%2Fb?generation=3",
        ]
    );
    let body = requests[0].text();
    let checksum = STANDARD.encode(crc32c(b"hi").to_be_bytes());
    assert!(
        body.contains(&format!("\"crc32c\":\"{checksum}\"")),
        "{body}"
    );
    assert!(body.contains("\"name\":\"a/b\""));
    assert!(body.contains("content-type: text/plain\r\n\r\nhi\r\n--"));
    assert_eq!(requests[1].json(), json!({ "metadata": { "gone": null } }));
}

#[tokio::test]
async fn a_damaged_download_is_an_error() {
    let reply = |hash: &'static str| {
        Server::start(move |_, _| Reply::status(200).header("x-goog-hash", hash).body("hello"))
    };
    let good = reply("crc32c=mnG7TA==,md5=XUFAKrxLKna5cZ2REBfFkg==").await;
    let contents = storage(&good).await.get_object("bucket", "k", 10).await;
    assert_eq!(contents.unwrap(), b"hello");
    assert_eq!(good.requests()[0].header("accept-encoding"), Some("gzip"));

    let bad = reply("crc32c=AAAAAA==").await;
    let storage = storage(&bad).await;
    let error = storage.get_object("bucket", "k", 10).await.unwrap_err();
    assert!(matches!(error, GcpError::Corrupt { .. }), "{error}");
    let stream = storage.get_stream("bucket", "k").await.unwrap();
    let items: Vec<_> = stream.collect().await;
    assert!(items.last().unwrap().is_err());
}

/// `Cargo.toml` turns on the feature `gzip` of `reqwest` for all tests, which any crate in an app
/// can do. Unpacked, a file has neither the checksum nor the length that Google names.
#[tokio::test]
async fn a_compressed_file_arrives_as_it_is_stored() {
    let packed = "H4sIAAAAAAAC/8tIzcnJBwCGphA2BQAAAA==";
    let packed = STANDARD.decode(packed).unwrap();
    let hash = STANDARD.encode(crc32c(&packed).to_be_bytes());
    let body = packed.clone();
    let server = Server::start(move |_, _| {
        Reply::status(200)
            .header("content-encoding", "gzip")
            .header("x-goog-hash", format!("crc32c={hash}"))
            .body(body.clone())
    })
    .await;
    let other = reqwest::get(&server.url).await.unwrap();
    assert_eq!(other.bytes().await.unwrap(), "hello", "nothing unpacks");

    let storage = storage(&server).await;
    let contents = storage.get_object("bucket", "k", 100).await;
    assert_eq!(contents.unwrap(), packed);
    let files = Storage::new(storage.in_bucket("bucket"));
    assert_eq!(files.get("k", 100).await.unwrap(), packed);
    let length = files.read("k").await.unwrap().length();
    assert_eq!(length, Some(packed.len() as u64));
}

#[tokio::test]
async fn a_damaged_upload_is_deleted() {
    let server = Server::start(|request, _| match request.method.as_str() {
        "DELETE" => Reply::status(204),
        _ => Reply::json(resource(b"something else")),
    })
    .await;
    let error = storage(&server)
        .await
        .put_object("bucket", "k", "hi", "text/plain")
        .await
        .unwrap_err();
    assert!(matches!(error, GcpError::Corrupt { .. }), "{error}");
    let last = server.requests().pop().unwrap();
    assert_eq!(last.method, "DELETE");
    assert!(last.target.ends_with("?generation=7"), "only what we wrote");
}

#[tokio::test]
async fn a_missing_bucket_is_not_a_successful_delete() {
    let server = Server::start(|_, _| {
        Reply::json(json!({ "error": {
            "code": 404, "message": "The specified bucket does not exist.",
            "errors": [{ "reason": "notFound" }]
        }}))
        .with_status(404)
    })
    .await;
    let error = storage(&server)
        .await
        .delete_object("bucket", "k")
        .await
        .unwrap_err();
    assert!(error.is_not_found());
    assert!(error.to_string().contains("delete 'bucket/k'"), "{error}");
}

/// A resumable upload server that keeps what it is sent.
struct Session {
    stored: Arc<Mutex<Vec<u8>>>,
    server: Server,
}

/// `disturb` gets the number of each `PUT` and may return a failure, after storing this
/// many of the bytes sent.
async fn session(
    total: usize,
    disturb: impl Fn(usize) -> Option<(usize, Reply)> + Send + Sync + 'static,
) -> Session {
    let stored: Arc<Mutex<Vec<u8>>> = Arc::default();
    let data = Arc::clone(&stored);
    let puts = Mutex::new(0);
    let server = Server::start(move |request: &Recorded, _| {
        if request.method == "POST" {
            let host = request.header("host").unwrap();
            let url = format!("http://{host}/session?upload_id=s3cret");
            return Reply::status(200).header("location", url);
        }
        let mut puts = puts.lock().unwrap();
        let put = *puts;
        *puts += 1;
        let mut data = data.lock().unwrap();
        let range = request.header("content-range").unwrap();
        let first = range.strip_prefix("bytes ").unwrap();
        let disturbed = disturb(put);
        if let Some((start, _)) = first.split_once('-') {
            assert_eq!(
                start.parse::<usize>().unwrap(),
                data.len(),
                "a gap or a repeat"
            );
            let keep = disturbed
                .as_ref()
                .map_or(request.body.len(), |(keep, _)| *keep);
            data.extend_from_slice(&request.body[..keep]);
        }
        if let Some((_, reply)) = disturbed {
            return reply;
        }
        if data.len() == total {
            return Reply::json(resource(&data));
        }
        let reply = Reply::status(308);
        match data.len() {
            0 => reply,
            length => reply.header("range", format!("bytes=0-{}", length - 1)),
        }
    })
    .await;
    Session { stored, server }
}

#[tokio::test]
async fn an_interrupted_upload_resumes_where_it_stopped() {
    let contents = pattern(2 * PIECE + 100);
    let session = session(contents.len(), |put| match put {
        // Part of the first piece arrives, then the server fails.
        0 => Some((1000, Reply::status(503))),
        // The connection breaks after all of a piece arrived.
        3 => Some((PIECE, Reply::hang_up())),
        // Even the question may fail.
        4 => Some((0, Reply::status(500))),
        _ => None,
    })
    .await;
    let info = storage(&session.server)
        .await
        .put_object("bucket", "k", contents.clone(), "text/plain")
        .await
        .unwrap();
    assert_eq!(info.size, contents.len() as u64);
    assert!(*session.stored.lock().unwrap() == contents);

    let requests = session.server.requests();
    let ranges: Vec<_> = requests[1..]
        .iter()
        .map(|request| request.header("content-range").unwrap().to_owned())
        .collect();
    let (one, two, end) = (PIECE, 2 * PIECE, contents.len());
    assert_eq!(
        ranges,
        [
            format!("bytes 0-{}/*", one - 1),
            "bytes */*".into(),
            format!("bytes 1000-{}/*", one - 1),
            format!("bytes {one}-{}/*", two - 1),
            "bytes */*".into(),
            "bytes */*".into(),
            format!("bytes {two}-{}/{end}", end - 1),
        ]
    );
    // The session URL is enough; it gets no token.
    assert!(requests[0].header("authorization").is_some());
    assert!(
        requests[1..]
            .iter()
            .all(|r| r.header("authorization").is_none())
    );
}

#[tokio::test]
async fn a_lost_upload_fails_without_revealing_the_session() {
    let contents = pattern(PIECE + 1);
    let session = session(contents.len(), |_| Some((0, Reply::status(410)))).await;
    let storage = storage(&session.server).await;
    let error = storage
        .put_object("bucket", "k", contents, "text/plain")
        .await
        .unwrap_err();
    assert_eq!(error.status(), Some(410));
    assert!(!format!("{error} {error:?}").contains("s3cret"));
    assert_eq!(session.server.count(), 2, "no point in trying again");
}

/// The session is gone, and the bucket is still there.
#[tokio::test]
async fn a_lost_upload_is_not_taken_for_a_missing_bucket() {
    let session = session(PIECE + 1, |_| Some((0, Reply::status(404)))).await;
    let files = Storage::new(storage(&session.server).await.in_bucket("bucket"));
    let error = files.put("k", pattern(PIECE + 1)).await.unwrap_err();
    assert!(matches!(error, StorageError::Failed { .. }), "{error:?}");
    assert!(error.to_string().contains("lost track"), "{error}");
}

#[tokio::test]
async fn nothing_waits_forever() {
    let server = Server::start(|_, _| Reply::status(200).delay(Duration::from_secs(60))).await;
    let config = GcpConfig {
        http: HttpConfig {
            timeout_secs: 1,
            ..Default::default()
        },
        ..gcp::config(&server.url)
    };
    let storage = Gcs::new(&gcp::fake_token(Gcp::connect(&config).await.unwrap()));
    let error = storage.get_object("bucket", "k", 10).await.unwrap_err();
    assert!(
        matches!(
            &error,
            GcpError::Http {
                error: HttpError::Timeout { .. },
                ..
            }
        ),
        "{error}"
    );
    let silent = stream::pending::<Result<Bytes, String>>();
    let error = storage
        .put_stream("bucket", "k", silent, "text/plain")
        .await
        .unwrap_err();
    assert!(matches!(error, GcpError::Source { .. }), "{error}");
}

#[tokio::test]
async fn bad_names_are_refused_before_anything_is_sent() {
    let server = Server::start(|_, _| Reply::status(200)).await;
    let storage = storage(&server).await;
    let long = "k".repeat(1025);
    for (bucket, key) in [
        ("..", "k"),
        ("a/b", "k"),
        ("", "k"),
        ("bucket", ""),
        ("bucket", ".."),
        ("bucket", "a\nb"),
        ("bucket", long.as_str()),
    ] {
        let error = storage.object_info(bucket, key).await.unwrap_err();
        assert!(matches!(error, GcpError::InvalidInput(_)), "{bucket} {key}");
    }
    assert!(storage.list_objects("a?b", "", None, 1).await.is_err());
    assert_eq!(server.count(), 0);
}

/// What Google's answers mean to code that does not know the provider.
#[tokio::test]
async fn failures_have_the_same_meaning_as_at_the_other_providers() {
    let google_says = |status: u16, message: &'static str| async move {
        let server = Server::start(move |_, _| {
            Reply::json(json!({ "error": { "code": status, "message": message } }))
                .with_status(status)
        })
        .await;
        let files = Storage::new(storage(&server).await.in_bucket("bucket"));
        files.get("k", 9).await.unwrap_err()
    };
    let error = google_says(403, "no access").await;
    assert!(matches!(error, StorageError::Refused { .. }), "{error:?}");
    assert!(error.to_string().contains("get 'bucket/k' was refused"));
    let error = google_says(404, "No such object: bucket/k").await;
    assert!(matches!(error, StorageError::NotFound(_)), "{error:?}");
    let error = google_says(404, "The specified bucket does not exist.").await;
    assert!(matches!(error, StorageError::MissingBucket(_)), "{error:?}");
    let error = google_says(503, "busy").await;
    assert!(error.is_temporary(), "{error:?}");

    let nobody = Gcp::connect(&gcp::config("http://127.0.0.1:1"))
        .await
        .unwrap();
    let files = Storage::new(Gcs::new(&gcp::fake_token(nobody)).in_bucket("bucket"));
    let error = files.check().await.unwrap_err();
    assert!(
        matches!(error, StorageError::Unavailable { .. }),
        "{error:?}"
    );
}

/// A download is the one call that Google does not answer in JSON when it refuses it.
#[tokio::test]
async fn a_refused_download_is_explained_in_plain_text() {
    let google_says = |status: u16, text: &'static str| async move {
        let server = Server::start(move |_, _| {
            Reply::status(status)
                .header("content-type", "text/html; charset=UTF-8")
                .body(text)
        })
        .await;
        let files = Storage::new(storage(&server).await.in_bucket("bucket"));
        files.get("k", 9).await.unwrap_err()
    };
    let error = google_says(404, "The specified bucket does not exist.").await;
    assert!(
        matches!(&error, StorageError::MissingBucket(bucket) if bucket == "bucket"),
        "{error:?}"
    );
    let error = google_says(404, "No such object: bucket/k").await;
    assert!(
        matches!(&error, StorageError::NotFound(key) if key == "k"),
        "{error:?}"
    );
    let error = google_says(403, "app@p1 does not have storage.objects.get access").await;
    assert!(matches!(error, StorageError::Refused { .. }), "{error:?}");
    assert!(error.to_string().contains("storage.objects.get"), "{error}");
    // What a proxy writes can hold anything.
    let error = google_says(500, "<html>s3cret</html>").await;
    assert!(error.is_temporary(), "{error:?}");
    assert!(!format!("{error} {error:?}").contains("s3cret"), "{error}");
}

#[tokio::test]
async fn a_client_without_a_bucket_says_how_to_choose_one() {
    let server = Server::start(|_, _| Reply::status(200)).await;
    let files = Storage::new(storage(&server).await);
    let error = files.put("k", "x").await.unwrap_err();
    assert!(error.to_string().contains("in_bucket"), "{error}");
    assert_eq!(server.count(), 0);
}

#[tokio::test]
async fn public_addresses_follow_the_settings() {
    let google = gcp::client("https://storage.googleapis.com").await;
    let files = Storage::new(Gcs::new(&google).in_bucket("pics"));
    assert_eq!(
        files.public_url("a b/1.png").unwrap(),
        "https://storage.googleapis.com/pics/a%20b/1.png"
    );
    let section = StorageConfig {
        bucket: "pics".into(),
        public_base_url: "https://cdn.example.com".into(),
        ..StorageConfig::new(StorageKind::Gcs)
    };
    let files = Gcs::connect(&section, &Config::default()).await.unwrap();
    assert_eq!(
        Storage::new(files).public_url("a").unwrap(),
        "https://cdn.example.com/a"
    );
}

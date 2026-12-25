//! One suite for every provider of `Storage`, so that all of them give the same answers.
//!
//! A new provider joins in `places`.

#[cfg(feature = "gcs")]
#[path = "support/gcp/mod.rs"]
mod gcp;
#[cfg(feature = "gcs")]
#[path = "support/http/mod.rs"]
mod server;
#[path = "support/storage/mod.rs"]
mod storage;
#[path = "support/clients/mod.rs"]
mod support;

use std::time::Duration;

use bytes::Bytes;
use dayzero::config::{Config, StorageConfig, StorageKind};
use dayzero::error::ErrorCode;
use dayzero::server::routes::Handler;
use dayzero::storage::{Content, Disk, Storage, StorageError};
use dayzero::{Access, Body, Clients, Error, IntoResponse, Name, Request, Routes, Upload};
use futures::{StreamExt, TryStreamExt, stream};
use storage::{all_keys, http};

const MIB: usize = 1024 * 1024;

/// One provider under test.
struct Place {
    name: &'static str,
    /// New and empty.
    files: Storage,
    /// Whose bucket or folder does not exist.
    missing: Storage,
    signs: bool,
    /// What has to run as long as the test does.
    _keep: Option<Box<dyn std::any::Any>>,
}

async fn places() -> Vec<Place> {
    #[allow(unused_mut)] // Without a feature, the disk is the only one.
    let mut places = vec![disk()];
    #[cfg(feature = "s3")]
    places.extend(s3().await);
    #[cfg(feature = "gcs")]
    places.extend(gcs().await);
    places
}

fn disk() -> Place {
    let gone = tempfile::tempdir().unwrap();
    let missing = Storage::new(Disk::new(gone.path()).unwrap());
    gone.close().unwrap();
    Place {
        name: "disk",
        files: Storage::temporary(),
        missing,
        signs: false,
        _keep: None,
    }
}

#[cfg(feature = "s3")]
async fn s3() -> Option<Place> {
    let files = storage::s3(&support::unique("suite")).await?;
    files.ensure_bucket().await.unwrap();
    Some(Place {
        name: "s3",
        files: Storage::new(files),
        missing: Storage::new(storage::s3(&support::unique("missing")).await?),
        signs: true,
        _keep: None,
    })
}

#[cfg(feature = "gcs")]
async fn gcs() -> Option<Place> {
    let url = gcp::storage_url();
    if !support::available("fake-gcs-server", &url).await {
        return None;
    }
    // With a key, so that addresses are signed here. The token for it comes from this server.
    let tokens = server::Server::start(|_, _| {
        server::Reply::json(serde_json::json!({ "access_token": "fake", "expires_in": 3600 }))
    })
    .await;
    let config = dayzero::config::GcpConfig {
        credentials_json: gcp::key_json(&tokens.url),
        // Shorter than the pause that `Storage` allows, so that this client notices it first.
        http: dayzero::config::HttpConfig {
            timeout_secs: 20,
            ..Default::default()
        },
        ..gcp::config(&url)
    };
    let google = dayzero::gcp::Gcp::connect(&config).await.unwrap();
    let bucket = gcp::new_bucket(&google).await;
    let missing = support::unique("missing");
    Some(Place {
        name: "gcs",
        files: Storage::new(dayzero::storage::Gcs::new(&google).in_bucket(bucket)),
        missing: Storage::new(dayzero::storage::Gcs::new(&google).in_bucket(missing)),
        signs: true,
        _keep: Some(Box::new(tokens)),
    })
}

/// Bytes that differ from place to place, so that parts out of order are noticed.
fn sample(len: usize) -> Bytes {
    (0..len).map(|at| (at / 1000 % 251) as u8).collect()
}

fn in_pieces(data: &Bytes, size: usize) -> Content {
    let pieces: Vec<_> = data
        .chunks(size)
        .map(|piece| Ok::<_, String>(Bytes::copy_from_slice(piece)))
        .collect();
    Content::stream(stream::iter(pieces))
}

#[tokio::test]
async fn a_file_can_be_stored_replaced_read_and_deleted() {
    for place in places().await {
        let Place { name, files, .. } = &place;
        files.put("a/b", "first").await.unwrap();
        let second = Content::from(vec![0, 159, 1]).with_type("image/png");
        files.put("a/b", second).await.unwrap();

        assert_eq!(
            files.get("a/b", 9).await.unwrap()[..],
            [0, 159, 1],
            "{name}"
        );
        let read = files.read("a/b").await.unwrap();
        assert_eq!(read.content_type(), "image/png", "{name}");
        assert_eq!(read.length(), Some(3), "{name}");
        let info = files.info("a/b").await.unwrap();
        assert_eq!((info.key.as_str(), info.size), ("a/b", 3), "{name}");
        assert_eq!(info.content_type.as_deref(), Some("image/png"), "{name}");
        let age = jiff::Timestamp::now().duration_since(info.last_modified.unwrap());
        assert!(age.as_secs().abs() < 60, "{name}: {age:?}");

        files.delete("a/b").await.unwrap();
        files.delete("a/b").await.expect("deleting twice is fine");
        assert_eq!(all_keys(files, "", 10).await.0, [""; 0], "{name}");
    }
}

#[tokio::test]
async fn text_and_bytes_get_a_type_of_their_own() {
    for place in places().await {
        let Place { name, files, .. } = &place;
        files.put("text", "é").await.unwrap();
        files.put("bytes", vec![1]).await.unwrap();
        for (key, expected) in [
            ("text", "text/plain; charset=utf-8"),
            ("bytes", "application/octet-stream"),
        ] {
            let info = files.info(key).await.unwrap();
            assert_eq!(info.content_type.as_deref(), Some(expected), "{name}");
            let read = files.read(key).await.unwrap();
            assert_eq!(read.content_type(), expected, "{name}");
        }
    }
}

#[tokio::test]
async fn a_file_that_is_not_there_is_not_found() {
    for place in places().await {
        let Place { name, files, .. } = &place;
        files.put("here", "x").await.unwrap();
        for error in [
            files.get("her", 9).await.unwrap_err(),
            files.read("here/not").await.unwrap_err(),
            files.info("HERE").await.unwrap_err(),
        ] {
            assert!(
                matches!(&error, StorageError::NotFound(_)),
                "{name}: {error:?}"
            );
            assert!(!error.is_temporary());
        }
    }
}

#[tokio::test]
async fn a_missing_bucket_is_named() {
    for place in places().await {
        let Place { name, missing, .. } = &place;
        let mut errors = vec![
            missing.check().await.unwrap_err(),
            missing.put("k", "x").await.unwrap_err(),
            missing.list("", None, 9).await.unwrap_err(),
        ];
        // The fake server does not say which of the two is missing. Google does, and
        // `storage_gcs.rs` covers it.
        if *name != "gcs" {
            errors.push(missing.get("k", 9).await.unwrap_err());
            errors.push(missing.delete("k").await.unwrap_err());
        }
        for error in errors {
            assert!(
                matches!(&error, StorageError::MissingBucket(_)),
                "{name}: {error:?}"
            );
        }
        let (check, error) = support::run_check(missing.health()).await;
        assert_eq!(check, "storage");
        let error = error.expect("the bucket does not exist");
        assert!(
            error.contains("does not exist: create it"),
            "{name}: {error}"
        );
    }
}

#[tokio::test]
async fn a_storage_with_a_name_reports_its_health_under_it() {
    struct Avatars;
    impl Name for Avatars {
        const NAME: &'static str = "avatars";
    }
    for place in places().await {
        let avatars: Storage<Avatars> = place.files.clone().named();
        let result = support::run_check(avatars.health()).await;
        assert_eq!(result, ("storage.named.avatars".into(), None));
    }
}

#[tokio::test]
async fn an_empty_file_is_a_file() {
    for place in places().await {
        let Place { name, files, .. } = &place;
        files.put("empty", "").await.unwrap();
        let nothing = Content::stream(stream::empty::<Result<Bytes, String>>());
        files.put("empty stream", nothing).await.unwrap();
        for key in ["empty", "empty stream"] {
            assert!(files.get(key, 0).await.unwrap().is_empty(), "{name}");
            assert_eq!(files.info(key).await.unwrap().size, 0, "{name}");
        }
        assert_eq!(all_keys(files, "", 9).await.0.len(), 2, "{name}");
    }
}

/// Around the 8 MiB that S3 and Google take at once, with pieces that do not line up with it.
#[tokio::test]
async fn streams_of_any_size_arrive_intact() {
    for place in places().await {
        let Place { name, files, .. } = &place;
        for len in [10, 8 * MIB, 8 * MIB + 1, 17 * MIB] {
            let data = sample(len);
            // Once without and once with a known length, and in one piece as well.
            for content in [
                in_pieces(&data, 700_001).with_type("video/mp4"),
                in_pieces(&data, usize::MAX)
                    .with_type("video/mp4")
                    .with_length(len as u64),
            ] {
                files.put("big", content).await.unwrap();
                let pieces: Vec<Bytes> = files
                    .read("big")
                    .await
                    .unwrap()
                    .try_collect()
                    .await
                    .unwrap();
                assert!(pieces.concat() == data, "{name}: {len} bytes");
                let info = files.info("big").await.unwrap();
                assert_eq!(info.size, len as u64, "{name}");
                assert_eq!(info.content_type.as_deref(), Some("video/mp4"), "{name}");
            }
        }
    }
}

#[tokio::test]
async fn content_that_breaks_off_changes_nothing() {
    for place in places().await {
        let Place { name, files, .. } = &place;
        files.put("k", "old").await.unwrap();
        for good in [10, 17 * MIB] {
            let fails = stream::iter([Ok(sample(good)), Err("the client went away")]);
            let error = files.put("k", Content::stream(fails)).await.unwrap_err();
            assert!(matches!(error, StorageError::Content(_)), "{name}: {error}");
            assert_eq!(
                error.to_string(),
                "could not read the content to store: the client went away",
                "{name}"
            );
            let short = in_pieces(&sample(good), MIB).with_length(good as u64 + 1);
            let error = files.put("k", short).await.unwrap_err();
            assert!(
                error.to_string().ends_with("it ended too early"),
                "{name}: {error}"
            );
            assert!(files.info("new").await.is_err());
            assert_eq!(files.get("k", 9).await.unwrap(), "old", "{name}");
        }
    }
}

/// A form with the start of one file. `--X--` on a line of its own ends it.
const FORM: &str = "--X\r\ncontent-disposition: form-data; name=\"f\"; filename=\"f\"\r\n\r\n";

/// What an app answers to this form if `add` handles it.
async fn upload<Args: 'static>(
    files: &Storage,
    add: impl Handler<Request, Args, Output: IntoResponse + 'static>,
    form: Body,
) -> u16 {
    let mut clients = Clients::default();
    clients.insert(files.clone());
    let routes = Routes::new("/").post("/", add, Access::Public);
    let request = http::Request::post("/")
        .header("content-type", "multipart/form-data; boundary=X")
        .body(form)
        .unwrap();
    let app = routes.connect(&clients).unwrap();
    app.handle(request).await.status().as_u16()
}

/// What is wrong with a request is the matter of its caller, whichever provider notices it.
#[tokio::test]
async fn an_upload_that_is_too_large_is_a_413_everywhere() {
    async fn add(files: Storage, mut form: Upload) -> dayzero::Result<()> {
        Ok(files
            .put("k", form.file("f").await?.limit(10 * MIB))
            .await?)
    }
    for place in places().await {
        let Place { name, files, .. } = &place;
        for (size, status) in [(10 * MIB, 200), (10 * MIB + 1, 413)] {
            let form = [FORM.as_bytes(), &sample(size), b"\r\n--X--\r\n"].concat();
            assert_eq!(upload(files, add, form.into()).await, status, "{name}");
        }
        assert_eq!(files.info("k").await.unwrap().size, 10 * MIB as u64);
    }
}

/// An app that counts or hashes the bytes on their way makes a new stream of the file.
#[tokio::test]
async fn an_upload_that_is_too_large_is_a_413_also_when_it_was_looked_at() {
    async fn as_a_stream(files: Storage, mut form: Upload) -> dayzero::Result<()> {
        let file = form.file("f").await?.limit(10);
        let content = Content::stream(file.inspect_ok(|_| {}));
        Ok(files.put("k", content).await?)
    }
    async fn as_content(files: Storage, mut form: Upload) -> dayzero::Result<()> {
        let content = Content::from(form.file("f").await?.limit(10));
        let content = Content::stream(content.inspect_ok(|_| {}));
        Ok(files.put("k", content).await?)
    }
    let files = Storage::temporary();
    for (size, status) in [(10, 200), (11, 413)] {
        let form = || Body::from(format!("{FORM}{}\r\n--X--\r\n", "a".repeat(size)));
        assert_eq!(upload(&files, as_a_stream, form()).await, status);
        assert_eq!(upload(&files, as_content, form()).await, status);
    }
    assert_eq!(files.info("k").await.unwrap().size, 10);
}

/// A phone that loses its network, for example. The app has done nothing wrong.
#[tokio::test]
async fn an_upload_that_stops_arriving_is_a_400_everywhere() {
    async fn add(files: Storage, mut form: Upload) -> dayzero::Result<()> {
        Ok(files.put("k", form.file("f").await?).await?)
    }
    for place in places().await {
        let Place { name, files, .. } = &place;
        let start = Ok::<_, std::io::Error>(Bytes::from(format!("{FORM}start")));
        let form = Body::from_stream(stream::iter([start]).chain(stream::pending()));
        // Nothing is sent to the service before the first pieces are there.
        tokio::time::pause();
        let status = upload(files, add, form).await;
        tokio::time::resume();
        assert_eq!(status, 400, "{name}");
        assert!(files.info("k").await.is_err(), "{name}");
    }
}

/// The app has the length from the caller, because nobody else knows it.
#[tokio::test]
async fn an_upload_that_does_not_have_the_length_that_was_announced_is_a_400() {
    async fn add<const LENGTH: u64>(files: Storage, mut form: Upload) -> dayzero::Result<()> {
        let content = Content::from(form.file("f").await?);
        Ok(files.put("k", content.with_length(LENGTH)).await?)
    }
    let files = Storage::temporary();
    let form = || Body::from(format!("{FORM}abc\r\n--X--\r\n"));
    assert_eq!(upload(&files, add::<2>, form()).await, 400);
    assert_eq!(upload(&files, add::<4>, form()).await, 400);
    assert!(files.info("k").await.is_err());
    assert_eq!(upload(&files, add::<3>, form()).await, 200);
}

/// So that whoever asked learns whether trying again can help.
#[tokio::test]
async fn an_error_of_the_storage_in_the_content_stays_what_it_is() {
    for place in places().await {
        let Place { name, files, .. } = &place;
        let error = StorageError::Timeout {
            operation: "get 'a/b'".into(),
        };
        let content = Content::stream(stream::iter([Ok(sample(10)), Err(error)]));
        let error = files.put("k", content).await.unwrap_err();
        assert!(error.is_temporary(), "{name}: {error:?}");
        assert_eq!(error.to_string(), "get 'a/b' took too long", "{name}");

        // In a handler, `?` has turned it into the error of the crate before.
        for (code, is_temporary) in [
            (ErrorCode::ServiceUnavailable, true),
            (ErrorCode::InternalServerError, false),
        ] {
            let error = stream::iter([Err(Error::new(code, "no answer"))]);
            let error = files.put("k", Content::stream(error)).await.unwrap_err();
            assert_eq!(error.is_temporary(), is_temporary, "{name}: {error:?}");
        }
    }
}

#[tokio::test]
async fn one_file_can_be_passed_on_to_another_place() {
    let places = places().await;
    let data = sample(9 * MIB);
    places[0].files.put("k", data.clone()).await.unwrap();
    for pair in places.windows(2) {
        let content = pair[0].files.read("k").await.unwrap();
        pair[1].files.put("k", content).await.unwrap();
    }
    let last = &places.last().unwrap().files;
    assert!(last.get("k", data.len()).await.unwrap() == data);
}

#[tokio::test]
async fn reading_into_memory_has_a_limit() {
    for place in places().await {
        let Place { name, files, .. } = &place;
        files.put("k", "12345").await.unwrap();
        assert_eq!(files.get("k", 5).await.unwrap(), "12345", "{name}");
        let error = files.get("k", 4).await.unwrap_err();
        assert!(
            matches!(error, StorageError::TooLarge { max_bytes: 4, .. }),
            "{name}: {error:?}"
        );
    }
}

/// `a` is a file, and does not stand in the way of `a/b`.
#[tokio::test]
async fn a_file_can_have_the_name_of_a_folder() {
    for place in places().await {
        let Place { name, files, .. } = &place;
        // The fake server keeps its files on disk under their keys, so it cannot do this.
        if *name == "gcs" {
            continue;
        }
        let keys = ["a", "a/", "a//b", "a/b", "a/b/c"];
        for key in keys {
            files.put(key, key).await.unwrap();
        }
        for key in keys {
            assert_eq!(files.get(key, 9).await.unwrap(), key, "{name}");
        }
        assert_eq!(all_keys(files, "a", 2).await.0, keys, "{name}");
    }
}

#[tokio::test]
async fn keys_of_every_kind_make_the_round_trip() {
    let mut keys = [
        "a",
        "A",
        "b/c",
        "b/c.d/e.txt",
        "a+",
        "a b&c?#d.txt",
        "%2F%",
        "100%25+x=1",
        "ünï/日本語.txt",
        "u\u{308}nï/日本語.txt",
        ".hidden",
        "..a/b..",
        "quote'\"<>|*:\\.txt",
    ];
    for place in places().await {
        let Place { name, files, .. } = &place;
        for key in keys {
            files.put(key, key).await.unwrap();
        }
        for key in keys {
            let stored = files.get(key, 100).await;
            assert_eq!(stored.unwrap(), key, "{name}: {key}");
            assert_eq!(files.info(key).await.unwrap().key, key, "{name}");
        }
        // Everybody orders by bytes, so capital letters come first and `ü` late.
        keys.sort_unstable();
        assert_eq!(all_keys(files, "", 100).await.0, keys, "{name}");
        for key in keys {
            files.delete(key).await.unwrap();
        }
        assert!(all_keys(files, "", 100).await.0.is_empty(), "{name}");
    }
}

#[tokio::test]
async fn keys_that_some_provider_cannot_take_are_refused_by_all() {
    let long = "k".repeat(1025);
    for place in places().await {
        let Place { name, files, .. } = &place;
        for key in ["", "/etc/passwd", "../a", "a/../b", "a/.", "a\nb", &long] {
            for error in [
                files.put(key, "x").await.unwrap_err(),
                files.get(key, 9).await.unwrap_err(),
                files.info(key).await.unwrap_err(),
                files.delete(key).await.unwrap_err(),
                files.public_url(key).unwrap_err(),
            ] {
                assert!(
                    matches!(error, StorageError::InvalidInput(_)),
                    "{name}: {key:?} {error:?}"
                );
            }
        }
        for content_type in ["", "text/plain\r\nx: y"] {
            let content = Content::from("x").with_type(content_type);
            assert!(files.put("k", content).await.is_err(), "{name}");
        }
    }
}

#[tokio::test]
async fn listings_page_through_a_prefix() {
    for place in places().await {
        let Place { name, files, .. } = &place;
        for key in ["b/1", "a/3", "a/1", "a/5", "a/2/x", "a/4", "a-1"] {
            files.put(key, "abc").await.unwrap();
        }
        let (keys, sizes) = all_keys(files, "a/", 2).await;
        assert_eq!(keys, ["a/1", "a/2/x", "a/3", "a/4", "a/5"], "{name}");
        assert_eq!(sizes, [2, 2, 1], "{name}");
        // A prefix is any start of a key, not a folder.
        assert_eq!(all_keys(files, "a", 100).await.0.len(), 6, "{name}");
        // A full last page is the last one.
        assert_eq!(all_keys(files, "a/", 5).await.1, [5], "{name}");

        let page = files.list("a/", None, 0).await.unwrap();
        assert_eq!(page.files.len(), 1, "{name}: at least one at a time");
        let file = &page.files[0];
        assert_eq!((file.size, &file.content_type), (3, &None), "{name}");
        assert!(file.last_modified.is_some(), "{name}");

        // Paging goes on where it was, also when files have gone meanwhile.
        files.delete("a/1").await.unwrap();
        files.delete("a/2/x").await.unwrap();
        let rest = files.list("a/", page.next.as_deref(), 9).await.unwrap();
        assert_eq!(rest.files.len(), 3, "{name}");
        let none = files.list("none/", None, 9).await.unwrap();
        assert!(none.files.is_empty() && none.next.is_none(), "{name}");
    }
}

#[tokio::test]
async fn signed_addresses_work_without_credentials() {
    let minute = Duration::from_secs(60);
    for place in places().await {
        let Place {
            name, files, signs, ..
        } = &place;
        let key = "reports/a b+c?#é.txt";
        let upload = files.upload_url(key, "text/x-report", minute).await;
        if !signs {
            for result in [upload, files.download_url(key, minute).await] {
                assert!(
                    matches!(result, Err(StorageError::Unsupported { .. })),
                    "{name}: {result:?}"
                );
            }
            continue;
        }
        let headers = "Content-Type: text/x-report\r\n";
        let response = http(&upload.unwrap(), "PUT", headers, "uploaded").await;
        assert!(response.contains("200 OK"), "{name}: {response}");
        assert_eq!(files.get(key, 100).await.unwrap(), "uploaded", "{name}");

        let url = files.download_url(key, minute).await.unwrap();
        let response = http(&url, "GET", "", "").await;
        assert!(
            response.contains("200 OK") && response.ends_with("uploaded"),
            "{name}: {response}"
        );

        for wrong in [Duration::ZERO, Duration::from_secs(8 * 24 * 60 * 60)] {
            let error = files.download_url(key, wrong).await.unwrap_err();
            assert!(matches!(error, StorageError::InvalidInput(_)), "{name}");
        }
    }
}

#[tokio::test]
async fn the_provider_itself_can_be_reached() {
    let files = Storage::temporary();
    assert!(files.provider::<Disk>().is_some());
    #[cfg(feature = "s3")]
    assert!(files.provider::<dayzero::storage::S3>().is_none());
}

#[tokio::test]
async fn settings_choose_the_provider() {
    let folder = tempfile::tempdir().unwrap();
    let config = Config::default();
    let section = StorageConfig {
        path: folder.path().to_str().unwrap().into(),
        public_base_url: "https://cdn.example.com/".into(),
        ..StorageConfig::new(StorageKind::Disk)
    };
    let files = Storage::connect(&section, &config).await.unwrap();
    files.put("a b", "x").await.unwrap();
    assert!(folder.path().join("files/a%20b").is_file());
    assert_eq!(
        files.public_url("a b").unwrap(),
        "https://cdn.example.com/a%20b"
    );

    for (kind, setting) in [
        (StorageKind::S3, "`bucket`"),
        (StorageKind::Gcs, "`bucket`"),
        (StorageKind::Disk, "`path`"),
    ] {
        let error = Storage::connect(&StorageConfig::new(kind), &config).await;
        let error = error.unwrap_err();
        assert!(matches!(error, StorageError::InvalidConfig(_)));
        assert!(error.to_string().contains(setting), "{error}");
    }
}

/// Web handlers need futures and content to be `Send`. This only has to compile.
#[allow(dead_code)]
fn usable_in_handlers(files: Storage) {
    tokio::spawn(async move {
        let content = files.read("k").await.unwrap();
        files
            .put("k2", content.with_type("text/plain"))
            .await
            .unwrap();
        let file = Content::file("path").await.unwrap();
        files.put("k3", file).await.unwrap();
        files.read("k").await.unwrap().next().await;
    });
}

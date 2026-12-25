//! What is special about S3. What it has in common with the others is in
//! `storage_providers.rs`.
#![cfg(feature = "s3")]

#[path = "support/aws/limits.rs"]
mod limits;
#[path = "support/http/mod.rs"]
mod server;
#[path = "support/storage/mod.rs"]
mod storage;
#[path = "support/clients/mod.rs"]
mod support;

use std::{path::Path, process::Command, time::Duration};

use aws_sdk_s3::config::RequestChecksumCalculation;
use bytes::Bytes;
use dayzero::config::{AwsOverride, Config, StorageConfig, StorageKind};
use dayzero::storage::{Content, S3, Storage, StorageError, StorageProvider};
use futures::{StreamExt, stream};
use limits::{Limits, of_the_app};
use server::{Recorded, Reply, Server};
use storage::{http, s3_section};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const CHILD: &str = "DAYZERO_TEST_S3_CHILD_KEY_ID";
const CHILD_ENDPOINT: &str = "DAYZERO_TEST_S3_CHILD_ENDPOINT";
const MIB: usize = 1024 * 1024;

/// A new bucket, or `None` if the test server is not running.
async fn bucket() -> Option<(S3, Storage)> {
    let s3 = storage::s3(&support::unique("s3")).await?;
    s3.ensure_bucket().await.unwrap();
    Some((s3.clone(), Storage::new(s3)))
}

/// A client for a server that is not S3.
async fn at(endpoint: &str) -> Storage {
    let section = s3_section(endpoint, "b");
    Storage::connect(&section, &Config::default())
        .await
        .unwrap()
}

#[tokio::test]
async fn public_addresses_work_for_keys_that_need_encoding() {
    let Some((s3, files)) = bucket().await else {
        return;
    };
    s3.allow_public_read().await.unwrap();
    let key = "avatars/a b?#é%20.png";
    files.put(key, "image").await.unwrap();

    let response = http(&files.public_url(key).unwrap(), "GET", "", "").await;
    assert!(
        response.contains("200 OK") && response.ends_with("image"),
        "{response}"
    );
}

#[tokio::test]
async fn ensure_bucket_can_repeat_and_works_outside_the_default_region() {
    let endpoint = support::aws_endpoint();
    if !support::available("S3", &endpoint).await {
        return;
    }
    // S3 refuses to create a bucket here unless the request names the region. It comes from
    // the shared section.
    let mut shared = Config::default();
    shared.aws.region = "eu-west-1".into();
    let section = s3_section(&endpoint, &support::unique("region"));
    let s3 = S3::connect(&section, &shared).await.unwrap();
    s3.ensure_bucket().await.unwrap();
    s3.ensure_bucket().await.unwrap();
    Storage::new(s3).check().await.unwrap();
}

#[tokio::test]
async fn failures_explain_themselves_without_credentials() {
    let Some(missing) = storage::s3(&support::unique("missing")).await else {
        return;
    };
    let put = Storage::new(missing).put("k", "x").await.unwrap_err();
    assert!(matches!(put, StorageError::MissingBucket(_)), "{put:?}");

    let offline = at("http://127.0.0.1:1").await.check().await.unwrap_err();
    assert!(
        matches!(offline, StorageError::Unavailable { .. }),
        "{offline:?}"
    );

    let answer = "HTTP/1.1 403 Forbidden\r\nContent-Length: 61\r\n\r\n\
                  <Error><Code>AccessDenied</Code><Message>no</Message></Error>";
    let refusing = format!("http://{}", one_answer(answer).await);
    let refused = at(&refusing).await.get("k", 9).await.unwrap_err();
    assert!(
        matches!(refused, StorageError::Refused { .. }),
        "{refused:?}"
    );
    assert!(
        refused
            .to_string()
            .contains("get 'b/k' was refused: AccessDenied"),
        "{refused}"
    );

    for error in [put, offline, refused] {
        let text = format!("{error} {error:?}");
        assert!(
            !text.contains("hunter2") && !text.contains("test-key-id"),
            "{text}"
        );
    }
}

/// The address of a server that gives every request the same answer and then goes quiet.
async fn one_answer(answer: &'static str) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut request = [0; 4096];
            let _ = socket.read(&mut request).await;
            let _ = socket.write_all(answer.as_bytes()).await;
            held.push(socket);
        }
    });
    address
}

#[tokio::test]
async fn unusable_settings_are_rejected() {
    let good = s3_section("http://127.0.0.1:1", "b");
    let mut no_region = Config::default();
    no_region.aws.region.clear();
    assert!(S3::connect(&good, &no_region).await.is_err());

    // Must not quietly run as whoever the machine is signed in as.
    for (access_key, secret_key) in [("id", ""), ("", "secret")] {
        let mut section = good.clone();
        section.aws.access_key = access_key.into();
        section.aws.secret_key = secret_key.into();
        let result = S3::connect(&section, &Config::default()).await;
        assert!(matches!(result, Err(StorageError::InvalidConfig(_))));
    }
}

#[tokio::test]
async fn public_addresses_follow_the_settings() {
    let cases = [
        (
            "https://assets.example.com/",
            true,
            "http://localhost:9000",
            "https://assets.example.com/a/1.png",
        ),
        (
            "",
            true,
            "http://localhost:9000/",
            "http://localhost:9000/pics/a/1.png",
        ),
        (
            "",
            false,
            "https://s3.example.com",
            "https://pics.s3.example.com/a/1.png",
        ),
        (
            "",
            false,
            "",
            "https://pics.s3.us-east-1.amazonaws.com/a/1.png",
        ),
    ];
    for (public_base_url, path_style, endpoint, expected) in cases {
        let section = StorageConfig {
            bucket: "pics".into(),
            public_base_url: public_base_url.into(),
            path_style,
            aws: AwsOverride {
                endpoint: endpoint.into(),
                ..AwsOverride::default()
            },
            ..StorageConfig::new(StorageKind::S3)
        };
        let s3 = S3::connect(&section, &Config::default()).await.unwrap();
        assert_eq!(s3.public_url("a/1.png").unwrap(), expected);
    }

    let section = StorageConfig {
        bucket: "pics".into(),
        ..StorageConfig::new(StorageKind::S3)
    };
    for (region, domain) in [
        ("cn-north-1", "amazonaws.com.cn"),
        ("eusc-de-east-1", "amazonaws.eu"),
    ] {
        let s3 = in_region(&section, region).await;
        assert_eq!(
            s3.public_url("a/1.png").unwrap(),
            format!("https://pics.s3.{region}.{domain}/a/1.png")
        );
    }
}

/// The shared section names the region.
async fn in_region(section: &StorageConfig, region: &str) -> S3 {
    let mut shared = Config::default();
    shared.aws.region = region.into();
    S3::connect(section, &shared).await.unwrap()
}

/// S3 refuses a policy whose resource is in another partition than the bucket.
#[tokio::test]
async fn a_public_bucket_is_named_as_its_partition_does() {
    let server = Server::start(|_, _| Reply::status(204)).await;
    let section = s3_section(&server.url, "pics");
    for (region, partition) in [
        ("eu-west-1", "aws"),
        ("us-gov-west-1", "aws-us-gov"),
        ("eusc-de-east-1", "aws-eusc"),
        ("us-isob-east-1", "aws-iso-b"),
    ] {
        let s3 = in_region(&section, region).await;
        s3.allow_public_read().await.unwrap();
        let policy = server.requests().pop().unwrap().json();
        assert_eq!(
            policy["Statement"][0]["Resource"][0],
            format!("arn:{partition}:s3:::pics/*")
        );
    }
}

/// The credential chain reads the environment, so it runs in a child process with its own.
#[tokio::test]
async fn an_empty_access_key_uses_the_aws_credential_chain() {
    if let Ok(key_id) = std::env::var(CHILD) {
        let mut section = s3_section(&support::aws_endpoint(), &support::unique("chain"));
        section.aws.access_key.clear();
        section.aws.secret_key.clear();
        let s3 = S3::connect(&section, &Config::default()).await.unwrap();
        s3.ensure_bucket().await.unwrap();
        let files = Storage::new(s3);
        files.put("k", "v").await.unwrap();
        // The signature names the key that was used.
        let minute = Duration::from_secs(60);
        let url = files.download_url("k", minute).await.unwrap();
        assert!(
            url.contains(&format!("X-Amz-Credential={key_id}%2F")),
            "{url}"
        );
        assert!(url.contains("X-Amz-Expires=60"), "{url}");
        return;
    }
    if !support::available("S3", &support::aws_endpoint()).await {
        return;
    }

    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join(support::unique("credentials"));
    let profile = "[default]\naws_access_key_id = from-profile\naws_secret_access_key = x\n";
    std::fs::write(&file, profile).unwrap();
    let missing = file.with_extension("missing");
    let child = |key_id: &str, credentials_file: &Path| {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "an_empty_access_key_uses_the_aws_credential_chain",
            ])
            .env(CHILD, key_id)
            .env("AWS_SHARED_CREDENTIALS_FILE", credentials_file)
            .env("AWS_CONFIG_FILE", &missing)
            // Must not redirect requests away from the configured endpoint.
            .env("AWS_ENDPOINT_URL", "http://127.0.0.1:1");
        for name in ["AWS_PROFILE", "AWS_ACCESS_KEY_ID", "AWS_SECRET_ACCESS_KEY"] {
            command.env_remove(name);
        }
        command
    };
    let from_env = child("from-env", &missing)
        .env("AWS_ACCESS_KEY_ID", "from-env")
        .env("AWS_SECRET_ACCESS_KEY", "x")
        .output()
        .unwrap();
    let from_profile = child("from-profile", &file).output().unwrap();
    std::fs::remove_file(&file).unwrap();
    for output in [from_env, from_profile] {
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
    }
}

/// Whoever sets it means a stand-in, and would get the real AWS without a word.
#[tokio::test]
async fn an_endpoint_that_only_the_aws_tools_read_is_warned_about_once() {
    const STAND_IN: &str = "http://hunter2:4566";
    if let Ok(endpoint) = std::env::var(CHILD_ENDPOINT) {
        let (logs, _guard) = support::Logs::capture();
        // Only makes the clients. They send nothing before they are used.
        for _ in 0..3 {
            at(&endpoint).await;
        }
        let logs = logs.text();
        let warnings = logs.lines().filter(|line| line.contains(" WARN dayzero"));
        println!("warnings: {:?}", warnings.collect::<Vec<_>>());
        return;
    }
    let warnings = |variables: &[(&str, &str)], endpoint: &str| {
        let mut command = Command::new(std::env::current_exe().unwrap());
        let test = "an_endpoint_that_only_the_aws_tools_read_is_warned_about_once";
        command.args(["--exact", test, "--nocapture"]);
        let inherited = std::env::vars_os().map(|(name, _)| name);
        for name in inherited.filter(|name| name.to_string_lossy().starts_with("AWS_")) {
            command.env_remove(name);
        }
        command.envs(variables.iter().copied());
        let output = command.env(CHILD_ENDPOINT, endpoint).output().unwrap();
        let output = String::from_utf8(output.stdout).unwrap();
        let line = output.lines().find(|line| line.starts_with("warnings: "));
        line.expect(&output).to_owned()
    };

    let general = ("AWS_ENDPOINT_URL", STAND_IN);
    let of_s3 = ("AWS_ENDPOINT_URL_S3", STAND_IN);
    for variables in [&[general][..], &[of_s3], &[general, of_s3]] {
        let warned = warnings(variables, "");
        assert_eq!(warned.matches(" WARN ").count(), 1, "{warned}");
        for (name, _) in variables {
            assert!(warned.contains(name), "{warned}");
        }
        assert!(warned.contains("`aws.endpoint`"), "{warned}");
        assert!(!warned.contains("hunter2"), "{warned}");
    }
    let none = "warnings: []";
    assert_eq!(warnings(&[general, of_s3], "http://127.0.0.1:1"), none);
    // An empty one names no stand-in. The other is for a service that dayzero has no client for,
    // so it is meant for a client that the app builds itself.
    let others = [
        ("AWS_ENDPOINT_URL", ""),
        ("AWS_ENDPOINT_URL_DYNAMODB", STAND_IN),
    ];
    assert_eq!(warnings(&others, ""), none);
    assert_eq!(warnings(&[], ""), none);
}

/// Three attempts of 10 seconds each, plus short pauses.
#[tokio::test]
async fn a_silent_server_does_not_hang() {
    let files = at(&format!("http://{}", support::black_hole().await)).await;
    let s3 = files.provider::<S3>().unwrap();
    let requests = async {
        tokio::join!(
            s3.ensure_bucket(),
            s3.allow_public_read(),
            files.put("k", "x"),
            files.delete("k"),
        )
    };
    let (ensure, policy, put, delete) = tokio::time::timeout(Duration::from_secs(40), requests)
        .await
        .expect("a request hung");
    for result in [ensure, policy, put, delete] {
        let error = result.unwrap_err();
        assert!(matches!(error, StorageError::Timeout { .. }), "{error:?}");
    }
}

async fn unfinished_uploads(s3: &S3) -> usize {
    let request = s3.client().list_multipart_uploads().bucket(s3.bucket());
    request.send().await.unwrap().uploads().len()
}

#[tokio::test]
async fn a_file_on_this_machine_is_uploaded_and_a_missing_one_reported() {
    let Some((s3, files)) = bucket().await else {
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("sample");
    let data: Vec<u8> = (0..9 * MIB + 5).map(|at| (at / 1000 % 251) as u8).collect();
    std::fs::write(&path, &data).unwrap();
    let content = Content::file(&path).await.unwrap();
    files.put("k", content.with_type("text/csv")).await.unwrap();
    assert!(files.get("k", data.len()).await.unwrap() == data);
    assert_eq!(unfinished_uploads(&s3).await, 0);

    let missing = Content::file(directory.path().join("no")).await;
    assert!(matches!(missing, Err(StorageError::Content(_))));
}

#[tokio::test]
async fn failed_and_dropped_uploads_leave_nothing_behind() {
    let Some((s3, files)) = bucket().await else {
        return;
    };
    let start = || stream::iter((0..9).map(|_| Ok(Bytes::from(vec![1; MIB]))));

    let failing = start().chain(stream::iter([Err("client went away")]));
    let error = files.put("k", Content::stream(failing)).await.unwrap_err();
    assert!(error.to_string().contains("client went away"), "{error}");
    assert_eq!(unfinished_uploads(&s3).await, 0);

    // A stream that stalls, and a caller that gives up on it.
    let stalled = start().chain(stream::pending::<Result<_, &str>>());
    let mut upload = Box::pin(files.put("k", Content::stream(stalled)));
    while unfinished_uploads(&s3).await == 0 {
        let _ = tokio::time::timeout(Duration::from_millis(100), &mut upload).await;
    }
    drop(upload);
    let gone = async {
        while unfinished_uploads(&s3).await > 0 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), gone)
        .await
        .expect("parts were left behind");
    let info = files.info("k").await;
    assert!(matches!(info, Err(StorageError::NotFound(_))), "{info:?}");
}

/// Answers as S3 does to an upload in parts.
fn upload_in_parts(request: &Recorded) -> Reply {
    let answer = |name: &str, fields: &str| {
        let xml = format!("<{name}><Bucket>b</Bucket><Key>k</Key>{fields}</{name}>");
        Reply::status(200).body(xml)
    };
    match request.method.as_str() {
        "PUT" => {
            let stored = Reply::status(200).header("etag", "\"part\"");
            match request.header("x-amz-checksum-crc32") {
                Some(checksum) => stored.header("x-amz-checksum-crc32", checksum),
                None => stored,
            }
        }
        "POST" if request.target.contains("uploadId=") => {
            answer("CompleteMultipartUploadResult", "<ETag>whole</ETag>")
        }
        "POST" => answer("InitiateMultipartUploadResult", "<UploadId>id-1</UploadId>"),
        _ => Reply::status(204),
    }
}

/// S3 documents that the parts have the checksum that the upload was started with. The test server
/// that stands in for S3 does not insist on it.
#[tokio::test]
async fn an_upload_in_parts_announces_the_checksum_of_its_parts() {
    let server = Server::start(|request, _| upload_in_parts(request)).await;
    let section = s3_section(&server.url, "b");
    let usual = S3::connect(&section, &Config::default()).await.unwrap();
    // As `AWS_REQUEST_CHECKSUM_CALCULATION` does it, for stores that know no checksums.
    let without = usual.client().config().to_builder();
    let without = without.request_checksum_calculation(RequestChecksumCalculation::WhenRequired);
    let without = aws_sdk_s3::Client::from_conf(without.build());
    let without = S3::from_client(without, &section, &Config::default());

    for (s3, announced) in [(usual, Some("CRC32")), (without, None)] {
        let before = server.count();
        let content = Content::from(vec![1; 9 * MIB]);
        Storage::new(s3).put("k", content).await.unwrap();
        let requests = &server.requests()[before..];
        let [start, first, second, complete] = requests else {
            panic!("{} requests", requests.len());
        };
        assert_eq!(start.header("x-amz-checksum-algorithm"), announced);
        for part in [first, second] {
            let checksum = part.header("x-amz-checksum-crc32");
            assert_eq!(checksum.is_some(), announced.is_some());
            let checksum = checksum.unwrap_or("ChecksumCRC32");
            assert_eq!(complete.text().contains(checksum), announced.is_some());
        }
    }
}

/// What takes long gets more time on top of what the app allows, and never less.
#[tokio::test]
async fn an_sdk_client_that_the_app_built_keeps_its_time_limits() {
    let server = Server::start(|request, _| match request.header("x-amz-copy-source") {
        Some(_) => Reply::status(200).body("<CopyObjectResult><ETag>e</ETag></CopyObjectResult>"),
        None => upload_in_parts(request),
    })
    .await;
    let section = s3_section(&server.url, "b");
    let usual = S3::connect(&section, &Config::default()).await.unwrap();
    let limits = Limits::default();
    let sdk = usual.client().config().to_builder();
    let sdk = sdk.timeout_config(of_the_app()).interceptor(limits.clone());
    let sdk = aws_sdk_s3::Client::from_conf(sdk.build());
    let s3 = S3::from_client(sdk, &section, &Config::default());
    let files = Storage::new(s3.clone());
    files.put("small", "x").await.unwrap();
    s3.copy("small", "b", "copy").await.unwrap();
    // Four requests: to start, for two parts, and to join them.
    files.put("large", vec![1; 9 * MIB]).await.unwrap();
    files.delete("small").await.unwrap();

    let parts = [120 + 8 * 16, 120 + 16];
    let expected = [120, 120 + 50, 120, parts[0], parts[1], 120 + 300, 120];
    assert_eq!(limits.attempts(), expected);
}

/// The caller can also leave while the parts of a failed upload are being removed.
#[tokio::test]
async fn a_clean_up_that_is_interrupted_is_done_again() {
    let server = Server::start(|request, _| match request.method.as_str() {
        "DELETE" => Reply::status(204).delay(Duration::from_secs(60)),
        _ => upload_in_parts(request),
    })
    .await;
    let files = at(&server.url).await;
    let clean_ups = || {
        let requests = server.requests().into_iter();
        requests
            .filter(|request| request.method == "DELETE")
            .count()
    };
    let pieces = (0..9).map(|_| Ok(Bytes::from(vec![1; MIB])));
    let failing = stream::iter(pieces.chain([Err("client went away")]));
    let mut upload = Box::pin(files.put("k", Content::stream(failing)));
    while clean_ups() == 0 {
        let waited = tokio::time::timeout(Duration::from_millis(20), &mut upload).await;
        assert!(waited.is_err(), "ended before the parts were removed");
    }
    drop(upload);
    let again = async {
        while clean_ups() < 2 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), again)
        .await
        .expect("the parts were left behind");
}

#[tokio::test]
async fn copies_keep_contents_for_keys_that_need_encoding() {
    let Some((from, files)) = bucket().await else {
        return;
    };
    let Some((to, copies)) = bucket().await else {
        return;
    };
    let key = "a b+c?%20é/1.txt";
    let report = Content::from("copied").with_type("text/x-report");
    files.put(key, report).await.unwrap();
    from.copy(key, to.bucket(), "new").await.unwrap();
    assert_eq!(copies.get("new", 100).await.unwrap(), "copied");
    let info = copies.info("new").await.unwrap();
    assert_eq!(info.content_type.as_deref(), Some("text/x-report"));

    let missing = from.copy("no", to.bucket(), "new").await;
    assert!(matches!(missing, Err(StorageError::NotFound(key)) if key == "no"));
}

/// S3 says that a bucket is missing, but not which of the two.
#[tokio::test]
async fn a_copy_that_misses_a_bucket_names_both() {
    let Some((here, files)) = bucket().await else {
        return;
    };
    files.put("k", "x").await.unwrap();
    let gone = support::unique("gone");
    let missing = storage::s3(&gone).await.unwrap();
    for (from, to) in [(&here, gone.as_str()), (&missing, here.bucket())] {
        let error = from.copy("k", to, "new").await.unwrap_err();
        let copy = format!("copy '{}/k' to '{to}/new' failed: ", from.bucket());
        assert!(error.to_string().starts_with(&copy), "{error}");
        assert!(error.to_string().contains("NoSuchBucket"), "{error}");
    }
}

/// The type is part of the signature, so S3 refuses a different one.
#[tokio::test]
async fn an_address_to_upload_to_is_signed_with_its_type() {
    let files = at("http://127.0.0.1:1").await;
    let minute = Duration::from_secs(60);
    let url = files.upload_url("k", "image/png", minute).await.unwrap();
    assert!(url.contains("content-type"), "{url}");
}

#[tokio::test]
async fn a_download_that_stalls_ends_with_an_error() {
    let answer = "HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nstart";
    let files = at(&format!("http://{}", one_answer(answer).await)).await;
    let result = tokio::time::timeout(Duration::from_secs(40), files.get("k", 1000))
        .await
        .expect("hung");
    let error = result.unwrap_err();
    assert!(error.is_temporary(), "{error:?}");
}

//! What handlers can ask for, and what the caller hears when it cannot be read.

#[path = "support/calls/mod.rs"]
mod calls;

use std::time::Duration;

use bytes::Bytes;
use calls::{JSON, Reply, call, connect, request, send};
use dayzero::prelude::*;
use dayzero::runtime::Shutdown;
use dayzero::server::middleware::{Next, body_limit};
use dayzero::server::routes::{BodyLimit, Cookies, Extension, FormField, HeaderMap, Method, Uri};
use dayzero::storage::Storage;
use dayzero::{Argument, Start, config::Config};
use futures::{Stream, StreamExt, stream};
use serde::{Deserialize, Serialize};
use tokio::time::{sleep, timeout};

#[derive(Serialize, Deserialize)]
struct Note {
    text: String,
}

#[derive(Deserialize)]
struct Page {
    page: u32,
    #[serde(default)]
    tag: Vec<String>,
}

const FORM: (&str, &str) = ("content-type", "application/x-www-form-urlencoded");
const TEXT: (&str, &str) = ("content-type", "text/plain");

async fn small_bodies(mut request: Request, next: Next) -> Response {
    request.extensions_mut().insert(BodyLimit(50));
    next.run(request).await
}

fn notes() -> dayzero::server::routes::Service {
    async fn json(Json(note): Json<Note>) -> Json<Note> {
        Json(note)
    }
    async fn maybe(note: Option<Json<Note>>) -> String {
        note.map_or("none".into(), |note| note.0.text)
    }
    async fn query(Query(page): Query<Page>) -> String {
        format!("{} {}", page.page, page.tag.join("+"))
    }
    async fn form(form: Form<Page>) -> String {
        format!("{} {}", form.page, form.tag.join("+"))
    }
    async fn text(text: String) -> String {
        text
    }
    async fn bytes(bytes: Bytes) -> Bytes {
        bytes
    }
    async fn id(Path(id): Path<u32>) -> String {
        id.to_string()
    }
    async fn mistake(_: Path<(u32, u32)>) {}
    let routes = Routes::new("/")
        .post("/json", json, Access::Public)
        .post("/maybe", maybe, Access::Public)
        .get("/query", query, Access::Public)
        .post("/form", form, Access::Public)
        .post("/text", text, Access::Public)
        .post("/bytes", bytes, Access::Public)
        .get("/path/{id}", id, Access::Public)
        .get("/mistake/{id}", mistake, Access::Public)
        .layer(small_bodies);
    connect(routes)
}

const ID: (&str, &str) = ("x-request-id", "req-1");

async fn post(path: &str, headers: &[(&str, &str)], body: &str) -> Reply {
    let headers = [headers, &[ID]].concat();
    send(&notes(), request("POST", path, &headers, body.to_owned())).await
}

async fn get(path: &str) -> Reply {
    call(&notes(), "GET", path, &[ID]).await
}

#[tokio::test]
async fn good_input_reaches_the_handler() {
    let note = r#"{"text":"hi"}"#;
    assert_eq!(post("/json", &[JSON], note).await.body, note);
    let problem = ("content-type", "Application/Problem+JSON; charset=utf-8");
    assert_eq!(post("/json", &[problem], note).await.body, note);
    assert_eq!(post("/maybe", &[], "").await.body, "none");
    assert_eq!(post("/maybe", &[JSON], note).await.body, "hi");
    assert_eq!(get("/query?page=2").await.body, "2 ");
    assert_eq!(get("/query?tag=a&page=2&tag=b%20c").await.body, "2 a+b c");
    assert_eq!(
        post("/form", &[FORM], "tag=a&page=2&tag=b+c").await.body,
        "2 a+b c"
    );
    assert_eq!(post("/text", &[], "grüße").await.body, "grüße");
    assert_eq!(post("/bytes", &[], "raw").await.body, "raw");
    assert_eq!(get("/path/7").await.body, "7");
}

#[tokio::test]
async fn each_failure_has_its_status_and_the_shape_of_every_error() {
    let long = format!(r#"{{"text":"{}"}}"#, "a".repeat(100));
    for (reply, status, code, text) in [
        (
            post("/json", &[JSON], "{").await,
            400,
            "INVALID_FORMAT",
            "EOF",
        ),
        (
            post("/json", &[JSON], "{}").await,
            422,
            "VALIDATION_ERROR",
            "missing field `text`",
        ),
        (
            post("/maybe", &[JSON], "{}").await,
            422,
            "VALIDATION_ERROR",
            "missing field `text`",
        ),
        (
            post("/maybe", &[TEXT], "{}").await,
            415,
            "UNSUPPORTED_MEDIA_TYPE",
            "Content-Type",
        ),
        (
            post("/json", &[], "{}").await,
            415,
            "UNSUPPORTED_MEDIA_TYPE",
            "Content-Type",
        ),
        (
            post("/json", &[JSON], &long).await,
            413,
            "PAYLOAD_TOO_LARGE",
            "larger than 50 bytes",
        ),
        (
            post("/text", &[], &long).await,
            413,
            "PAYLOAD_TOO_LARGE",
            "larger than 50 bytes",
        ),
        (
            post("/form", &[FORM], "tag=a").await,
            422,
            "VALIDATION_ERROR",
            "missing field `page`",
        ),
        (
            post("/form", &[JSON], "page=1").await,
            415,
            "UNSUPPORTED_MEDIA_TYPE",
            "urlencoded",
        ),
        (
            get("/query").await,
            422,
            "VALIDATION_ERROR",
            "missing field `page`",
        ),
        (get("/path/x").await, 422, "VALIDATION_ERROR", "x"),
        (
            get("/path/%FF").await,
            400,
            "INVALID_FORMAT",
            "`id` is not valid UTF-8",
        ),
    ] {
        let error = reply.error();
        assert_eq!(
            (reply.status, &error["code"]),
            (status, &code.into()),
            "{error}"
        );
        assert!(error["message"].as_str().unwrap().contains(text), "{error}");
        assert_eq!(error["request_id"], "req-1");
    }
    let not_text = request("POST", "/text", &[], vec![0xFF]);
    assert_eq!(send(&notes(), not_text).await.status, 400);
}

#[tokio::test]
async fn a_body_without_a_length_is_limited_too() {
    let endless = stream::repeat(Bytes::from_static(b"aaaaaaaaaa")).map(Ok::<_, std::io::Error>);
    let request = request("POST", "/bytes", &[], "").map(|_| Body::from_stream(endless));
    assert_eq!(send(&notes(), request).await.status, 413);
}

#[tokio::test]
async fn a_mistake_in_the_code_is_a_500_without_details() {
    async fn no_layer(_: Extension<u8>) {}
    for reply in [
        get("/mistake/7").await,
        call(&calls::get(no_layer), "GET", "/", &[]).await,
    ] {
        assert_eq!(
            reply.refusal_message(),
            (500, "Something went wrong".into())
        );
    }
}

#[tokio::test]
async fn the_parts_of_a_request_and_what_a_layer_added() {
    async fn sign(mut request: Request, next: Next) -> Response {
        request.extensions_mut().insert(7_u8);
        next.run(request).await
    }
    async fn parts(
        method: Method,
        uri: Uri,
        headers: HeaderMap,
        cookies: Cookies,
        Extension(added): Extension<u8>,
        whole: Request,
    ) -> String {
        assert_eq!(whole.headers(), &headers);
        assert_eq!(whole.extensions().get(), Some(&added));
        let session = cookies.get("session").unwrap_or("none");
        format!("{method} {uri} {session} {added}")
    }
    let routes = Routes::new("/x")
        .get("/", parts, Access::Public)
        .layer(sign);
    let headers = [("cookie", "a=1; session=s")];
    let reply = call(&connect(routes), "GET", "/x?y=1", &headers).await;
    assert_eq!(reply.body, "GET /x?y=1 s 7");
}

#[tokio::test]
async fn functions_at_start_get_the_settings_and_the_stop() {
    async fn port(config: Config, shutdown: Shutdown) -> u16 {
        shutdown.trigger();
        config.server.port
    }
    let mut clients = Clients::default();
    let shutdown = Shutdown::new(Default::default());
    clients.insert(shutdown.clone());
    clients.insert(Config::default());
    let start = &mut Start::default();
    let config = Config::take(start, &clients).await.unwrap();
    let stop = Shutdown::take(start, &clients).await.unwrap();
    assert_eq!(port(config, stop).await, 8080);
    assert!(shutdown.is_triggered());
    // `App::provide` takes such a function.
    let _ = App::new("notes").provide(async |config: Config, _: Shutdown| Ok(config.server.port));
}

#[cfg(feature = "validator")]
#[tokio::test]
async fn valid_json_lists_every_failed_field_and_not_the_values() {
    use validator::Validate;

    #[derive(Deserialize, schemars::JsonSchema, Validate)]
    struct SignUp {
        #[validate(email)]
        email: String,
        #[validate(length(min = 8))]
        password: String,
    }
    async fn sign_up(ValidJson(form): ValidJson<SignUp>) -> String {
        form.email + &form.password
    }
    let app = calls::post(sign_up);
    let body = r#"{"email":"nope","password":"hunter2"}"#;
    let reply = send(&app, request("POST", "/", &[JSON], body)).await;
    let error = reply.error();
    assert_eq!(
        (reply.status, &error["code"]),
        (422, &"VALIDATION_ERROR".into())
    );
    let fields = error["validation_errors"].as_array().unwrap();
    let fields: Vec<_> = fields.iter().map(|error| &error["field"]).collect();
    assert_eq!(fields, ["email", "password"]);
    assert!(!reply.body.contains("hunter2"), "{}", reply.body);

    // Malformed input fails the same way as with `Json`.
    let reply = send(&app, request("POST", "/", &[JSON], "{}")).await;
    assert_eq!(reply.status, 422);
    let body = r#"{"email":"a@b.co","password":"long enough"}"#;
    let reply = send(&app, request("POST", "/", &[JSON], body)).await;
    assert_eq!(reply.body, "a@b.colong enough");
}

/// The part of a form that holds one field.
fn field(name: &str, file: Option<&str>, content: &str) -> String {
    let file = file.map_or(String::new(), |file| {
        format!("; filename=\"{file}\"\r\ncontent-type: image/png")
    });
    format!("--X\r\ncontent-disposition: form-data; name=\"{name}\"{file}\r\n\r\n{content}\r\n")
}

const UPLOAD: (&str, &str) = ("content-type", "multipart/form-data; boundary=X");

/// Send a form. It arrives in chunks of `size` bytes.
async fn upload(app: &dayzero::server::routes::Service, fields: &[String], size: usize) -> Reply {
    let form = fields.concat() + "--X--\r\n";
    let chunks: Vec<_> = form
        .as_bytes()
        .chunks(size)
        .map(Bytes::copy_from_slice)
        .collect();
    let chunks = stream::iter(chunks).map(Ok::<_, std::io::Error>);
    let request = request("POST", "/", &[UPLOAD], "").map(|_| Body::from_stream(chunks));
    let answer = tokio::time::timeout(std::time::Duration::from_secs(10), send(app, request));
    answer.await.expect("the upload hangs")
}

async fn add_picture(mut form: Upload) -> Result<String> {
    let picture = form.file("picture").await?;
    let kind = picture.content_type().unwrap_or("none").to_owned();
    let name = picture.file_name().to_owned();
    let content = picture.bytes().await?;
    let title = form.text("title").await?;
    Ok(format!("{title}: {name} {kind} {}", content.len()))
}

#[tokio::test]
async fn a_form_is_read_in_the_order_it_arrives_and_text_in_any() {
    let app = calls::post(add_picture);
    let picture = field("picture", Some("C:\\me\\a.png"), "\r\n--Y\r\n-\r\n--");
    let title = field("title", None, "Cat");
    // Also when the boundary is cut into pieces, or everything comes at once.
    for size in [1, 7, 10_000] {
        for fields in [
            [title.clone(), picture.clone()],
            [picture.clone(), title.clone()],
        ] {
            let reply = upload(&app, &fields, size).await;
            assert_eq!(reply.body, "Cat: a.png image/png 12", "{size}");
        }
    }
}

#[tokio::test]
async fn a_form_that_lacks_something_is_a_422_that_names_it() {
    let app = calls::post(add_picture);
    let title = field("title", None, "Cat");
    let picture = field("picture", Some("a.png"), "abc");
    let text = "picture".to_owned();
    for (fields, status, message) in [
        (vec![title.clone()], 422, "The form has no file `picture`"),
        // A file field in which nobody chose a file, and a text of the same name.
        (
            vec![field("picture", Some(""), "")],
            422,
            "The form has no file `picture`",
        ),
        (
            vec![field("picture", None, &text)],
            422,
            "The form has no file `picture`",
        ),
        (vec![picture.clone()], 422, "The form has no field `title`"),
        // Nothing is wrong with these values, but the form cannot be read in this order.
        (
            vec![field("other", Some("b.png"), "abc"), picture.clone()],
            400,
            "In the form, `picture` has to come before the file `other`",
        ),
    ] {
        let reply = upload(&app, &fields, 9).await;
        assert_eq!(reply.refusal_message(), (status, message.into()));
    }
    let broken = request("POST", "/", &[UPLOAD], picture);
    let (status, message) = send(&app, broken).await.refusal_message();
    assert_eq!(status, 400, "{message}");
    let json = request("POST", "/", &[JSON], "{}");
    assert_eq!(send(&app, json).await.status, 415);
    let no_boundary = [("content-type", "multipart/form-data")];
    let no_boundary = request("POST", "/", &no_boundary, "");
    assert_eq!(send(&app, no_boundary).await.status, 400);
}

#[tokio::test]
async fn text_behind_a_file_that_is_not_used_yet_is_a_400_and_does_not_hang() {
    async fn holds_the_file(mut form: Upload) -> Result<String> {
        let picture = form.file("picture").await?;
        let title = form.text("title").await?;
        Ok(format!("{title} {}", picture.bytes().await?.len()))
    }
    async fn reads_by_chunk(mut form: Upload) -> Result<String> {
        let mut picture = form.file("picture").await?;
        let mut size = 0;
        while let Some(chunk) = picture.next().await {
            size += chunk?.len();
        }
        // The file is used up, although the handler still has it.
        Ok(format!("{} {size}", form.text("title").await?))
    }
    let picture = field("picture", Some("a.png"), &"a".repeat(5000));
    let title = field("title", None, "Cat");
    let (before, after) = ([title.clone(), picture.clone()], [picture, title]);
    let app = calls::post(holds_the_file);
    assert_eq!(upload(&app, &before, 100).await.body, "Cat 5000");
    let message = "In the form, `title` has to come before the file `picture`";
    let reply = upload(&app, &after, 100).await;
    assert_eq!(reply.refusal_message(), (400, message.into()));
    assert_eq!(
        upload(&calls::post(reads_by_chunk), &after, 100).await.body,
        "Cat 5000"
    );
}

#[tokio::test]
async fn all_fields_can_be_gone_through_and_files_skipped() {
    async fn list(mut form: Upload) -> Result<String> {
        let last = form.optional_text("c").await?;
        assert_eq!(last.as_deref(), Some("3"));
        let mut names = Vec::new();
        while let Some(field) = form.next().await? {
            names.push(match field {
                FormField::Text { name, value } => format!("{name}={value}"),
                FormField::File(file) => format!("{}:{}", file.field(), file.file_name()),
                _ => unreachable!(),
            });
        }
        Ok(names.join(" "))
    }
    let long = "a".repeat(200_000);
    let fields = [
        field("a", None, "1"),
        field("b", None, ""),
        field("c", None, "3"),
        field("none", Some(""), ""),
        field("x", Some("1.png"), &long),
        field("x", Some("2.png"), &long),
        field("d", None, "4"),
    ];
    let reply = upload(&calls::post(list), &fields, 1000).await;
    assert_eq!(reply.body, "a=1 b= x:1.png x:2.png d=4");
}

#[tokio::test]
async fn a_form_cannot_fill_the_memory() {
    async fn small_file(mut form: Upload) -> Result<String> {
        Ok(form
            .file("f")
            .await?
            .limit(1000)
            .bytes()
            .await?
            .len()
            .to_string())
    }
    async fn any_file(mut form: Upload) -> Result<String> {
        Ok(form.file("f").await?.bytes().await?.len().to_string())
    }
    let file = |size| [field("f", Some("f"), &"a".repeat(size))];
    let app = calls::post(small_file);
    assert_eq!(upload(&app, &file(1000), 300).await.body, "1000");
    let reply = upload(&app, &file(1001), 300).await;
    let message = "The file `f` is larger than 1000 bytes";
    assert_eq!(reply.refusal_message(), (413, message.into()));

    let small = connect(
        Routes::new("/")
            .post("/", any_file, Access::Public)
            .layer(small_bodies),
    );
    assert_eq!(upload(&small, &file(51), 10).await.status, 413);
    let text = [field("text", None, &"a".repeat(51))];
    assert_eq!(upload(&small, &text, 10).await.status, 413);

    // Headers that never end.
    let start = "--X\r\ncontent-disposition: form-data; name=\"".to_owned();
    let endless = stream::iter([Bytes::from(start)])
        .chain(stream::repeat(Bytes::from("a".repeat(1000))))
        .map(Ok::<_, std::io::Error>);
    let endless = request("POST", "/", &[UPLOAD], "").map(|_| Body::from_stream(endless));
    let (status, message) = send(&calls::post(any_file), endless)
        .await
        .refusal_message();
    assert_eq!(status, 400);
    assert!(message.contains("headers of a field"), "{message}");
}

/// A handler drops what it does not want, or refuses a file, and the form goes on.
#[tokio::test]
async fn a_file_that_was_not_read_to_its_end_does_not_get_in_the_way() {
    async fn list(mut form: Upload) -> Result<String> {
        let mut seen = Vec::new();
        while let Some(field) = form.next().await? {
            seen.push(match field {
                FormField::Text { name, value } => format!("{name}={value}"),
                FormField::File(file) if file.field() == "small" => {
                    let refused = file.limit(1000).bytes().await.unwrap_err();
                    format!("small: {}", refused.status)
                }
                FormField::File(mut file) if file.field() == "held" => {
                    // One chunk of it, and the rest is dropped.
                    let chunk = file.next().await.unwrap()?;
                    format!("held: {}", !chunk.is_empty())
                }
                FormField::File(file) => format!("{}: dropped", file.field()),
                _ => unreachable!(),
            });
        }
        Ok(seen.join(", "))
    }
    let long = "a".repeat(300_000);
    let fields = ["any", "small", "held"].map(|name| {
        let file = field(name, Some("f"), &long);
        file + &field("t", None, name)
    });
    let reply = upload(&calls::post(list), &fields, 5000).await;
    let expected = "any: dropped, t=any, small: 413, t=small, held: true, t=held";
    assert_eq!(reply.body, expected);
}

/// A handler that does something else while it waits, and so asks for the same field again.
#[tokio::test(start_paused = true)]
async fn nothing_is_lost_when_a_handler_gives_up_waiting() {
    async fn impatient(mut form: Upload) -> Result<String> {
        let mut seen = Vec::new();
        loop {
            let next = timeout(Duration::from_millis(3), form.next()).await;
            seen.push(match next {
                Err(_) => continue,
                Ok(Ok(None)) => return Ok(seen.join(", ")),
                Ok(Ok(Some(FormField::Text { name, value }))) => format!("{name}={value}"),
                Ok(Ok(Some(FormField::File(file)))) => format!("{}: dropped", file.field()),
                Ok(Ok(Some(_))) => unreachable!(),
                Ok(Err(error)) => error.status.to_string(),
            });
        }
    }
    let app = |limit| {
        let routes = Routes::new("/").post("/", impatient, Access::Public);
        connect(routes.layer(body_limit(limit)))
    };
    let texts = [field("amount", None, "100"), field("to", None, "ada")];
    let long = "a".repeat(200_000);
    let files = [
        texts[0].clone(),
        field("file", Some("f"), &long),
        field("nobody chose one", Some(""), &long),
        texts[1].clone(),
    ];
    let large = [field("large", None, &long), texts[1].clone()];
    for (fields, limit, size, expected) in [
        // Cut after each byte. All text just fits, so each byte of it counts once.
        (&texts[..], 110, 1, "amount=100, to=ada"),
        (&texts, 109, 1, "amount=100, 413"),
        (&files, 1000, 30_000, "amount=100, file: dropped, to=ada"),
        // What is left of a text that is too long is not taken for one that fits.
        (&large, 150_000, 40_000, "413, to=ada"),
        (&large, 1000, 40_000, "413, to=ada"),
    ] {
        let form = fields.concat() + "--X--\r\n";
        let chunks: Vec<_> = form.as_bytes().chunks(size).collect();
        let chunks: Vec<_> = chunks.into_iter().map(Bytes::copy_from_slice).collect();
        let chunks = stream::iter(chunks).then(async |chunk| {
            sleep(Duration::from_millis(10)).await;
            Ok::<_, std::io::Error>(chunk)
        });
        let request = request("POST", "/", &[UPLOAD], "").map(|_| Body::from_stream(chunks));
        let reply = send(&app(limit), request).await;
        assert_eq!(reply.body, expected, "chunks of {size}");
    }
}

#[tokio::test(start_paused = true)]
async fn the_headers_of_a_field_have_one_limit_however_often_a_handler_asks() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    async fn impatient(mut form: Upload) -> Result<()> {
        loop {
            let next = timeout(Duration::from_millis(3), form.next()).await;
            if let Ok(next) = next {
                next?;
            }
        }
    }
    let sent = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&sent);
    let endless = stream::repeat(Bytes::from("a".repeat(1000))).take(300);
    let endless = endless.then(move |chunk| {
        let count = Arc::clone(&count);
        async move {
            sleep(Duration::from_millis(10)).await;
            count.fetch_add(chunk.len(), Ordering::Relaxed);
            chunk
        }
    });
    let form = stream::iter([Bytes::from("--X\r\nx-endless: ")]).chain(endless);
    let form = Body::from_stream(form.map(Ok::<_, std::io::Error>));
    let request = request("POST", "/", &[UPLOAD], "").map(|_| form);
    let (status, message) = send(&calls::post(impatient), request)
        .await
        .refusal_message();
    assert_eq!(status, 400);
    assert!(message.contains("headers of a field"), "{message}");
    let sent = sent.load(Ordering::Relaxed);
    assert!(sent < 100_000, "{sent} bytes were taken into memory");
}

/// Asking for what comes after a file is a mistake, but the file is still good.
#[tokio::test]
async fn a_file_can_be_read_after_a_question_in_the_wrong_order() {
    async fn caption(mut form: Upload) -> Result<String> {
        let picture = form.file("picture").await?;
        let caption = form.optional_text("caption").await.unwrap_or_default();
        Ok(format!("{caption:?} {}", picture.bytes().await?.len()))
    }
    let fields = [
        field("picture", Some("a.png"), &"a".repeat(200_000)),
        field("caption", None, "Cat"),
    ];
    let reply = upload(&calls::post(caption), &fields, 5000).await;
    assert_eq!(reply.body, "None 200000");
}

/// A layer that collects the body, such as `idempotency`, hands it on as one chunk.
#[tokio::test]
async fn a_large_form_can_arrive_in_one_piece() {
    async fn sizes(mut form: Upload) -> Result<String> {
        let first = form.file("a").await?.bytes().await?.len();
        let text = form.text("t").await?;
        let second = form.file("b").await?.bytes().await?.len();
        Ok(format!("{first} {text} {second}"))
    }
    let fields = [
        field("a", Some("a"), &"a".repeat(300_000)),
        field("t", None, "between"),
        field("b", Some("b"), &"b".repeat(200_000)),
    ];
    for size in [65_536, 70_000, usize::MAX] {
        let reply = upload(&calls::post(sizes), &fields, size).await;
        assert_eq!(reply.body, "300000 between 200000", "chunks of {size}");
    }
}

#[tokio::test]
async fn the_headers_after_a_file_that_nobody_wants_have_a_limit_too() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static SENT: AtomicUsize = AtomicUsize::new(0);

    async fn skip(mut form: Upload) -> Result<()> {
        while form.next().await?.is_some() {}
        Ok(())
    }
    let start = field("a", Some("a"), "abc") + "--X\r\nx-endless: ";
    let rest = (0..200).map(|_| {
        SENT.fetch_add(10_000, Ordering::Relaxed);
        Bytes::from("a".repeat(10_000))
    });
    let form = stream::iter([Bytes::from(start)]).chain(stream::iter(rest));
    let form = Body::from_stream(form.map(Ok::<_, std::io::Error>));
    let request = request("POST", "/", &[UPLOAD], "").map(|_| form);
    let (status, message) = send(&calls::post(skip), request).await.refusal_message();
    let sent = SENT.load(Ordering::Relaxed);
    assert!(sent < 200_000, "{sent} bytes were taken into memory");
    assert_eq!(status, 400);
    assert!(message.contains("headers of a field"), "{message}");
}

fn stores_the_file(limit: Option<usize>) -> (dayzero::server::routes::Service, Storage) {
    let handler = move |files: Storage, mut form: Upload| async move {
        let file = form.file("f").await?;
        let file = match limit {
            Some(limit) => file.limit(limit),
            None => file,
        };
        Ok::<_, Error>(files.put("f", file).await?)
    };
    let files = Storage::temporary();
    let mut clients = Clients::default();
    clients.insert(files.clone());
    let routes = Routes::new("/").post("/", handler, Access::Public);
    let service = routes.layer(small_bodies).connect(&clients).unwrap();
    (service, files)
}

#[tokio::test]
async fn a_file_that_goes_into_storage_has_a_limit_too() {
    // The limit of the route is 50 bytes.
    for (limit, most) in [(None, 50), (Some(10), 10), (Some(5000), 5000)] {
        let (app, files) = stores_the_file(limit);
        let file = |size| [field("f", Some("f"), &"a".repeat(size))];
        assert_eq!(upload(&app, &file(most), 300).await.status, 200);
        let reply = upload(&app, &file(most + 1), 300).await;
        let message = format!("The file `f` is larger than {most} bytes");
        assert_eq!(reply.refusal_message(), (413, message));
        let stored = files.info("f").await.unwrap();
        assert_eq!(stored.size, most as u64, "the file before is still there");
    }
    // A client that sends half a form made a mistake, and not the storage.
    let (app, files) = stores_the_file(None);
    let half = request("POST", "/", &[UPLOAD], field("f", Some("f"), "abc"));
    assert_eq!(send(&app, half).await.status, 400);
    assert!(files.info("f").await.is_err());
}

#[tokio::test]
async fn a_stored_file_keeps_only_a_type_that_a_browser_does_not_run() {
    let binary = "application/octet-stream";
    for (sent, stored) in [
        ("image/png", "image/png"),
        ("Image/JPEG", "image/jpeg"),
        ("application/pdf", "application/pdf"),
        ("text/html", binary),
        ("image/svg+xml", binary),
        ("text/xml", binary),
        // A browser that records sound names its codec, and an old one the encoding of a text.
        ("audio/webm;codecs=opus", "audio/webm"),
        ("text/plain;Charset=UTF-8", "text/plain; charset=utf-8"),
        ("text/plain; charset=utf-8,text/html", "text/plain"),
        ("text/plain; charset=latin1", "text/plain"),
        ("text/html; charset=utf-8", binary),
        // A browser takes the last type of such a list, so nothing of it may stay.
        ("image/png,text/html", binary),
        ("image/png;,text/html", "image/png"),
        ("made/up", binary),
    ] {
        let (app, files) = stores_the_file(None);
        let form = field("f", Some("f"), "<script>").replace("image/png", sent);
        assert_eq!(upload(&app, &[form], 300).await.status, 200, "{sent}");
        let info = files.info("f").await.unwrap();
        assert_eq!(info.content_type.as_deref(), Some(stored), "{sent}");
    }
}

#[tokio::test]
async fn a_large_file_is_used_while_it_arrives() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static SENT: AtomicUsize = AtomicUsize::new(0);

    async fn count(mut form: Upload) -> Result<String> {
        let mut file = form.file("f").await?;
        // As a client for storage takes it.
        fn storable(_: &(impl Stream<Item = Result<Bytes>> + Send + 'static)) {}
        storable(&file);
        let mut seen = 0;
        while let Some(chunk) = file.next().await {
            seen += chunk?.len();
            let waiting = SENT.load(Ordering::Relaxed) * 1000 - seen;
            assert!(waiting <= 2000, "{waiting} bytes are waiting in memory");
        }
        Ok(seen.to_string())
    }
    let head = "--X\r\ncontent-disposition: form-data; name=\"f\"; filename=\"f\"\r\n\r\n";
    let chunks = stream::iter(0..1000).map(|_| {
        SENT.fetch_add(1, Ordering::Relaxed);
        Bytes::from("a".repeat(1000))
    });
    let form = stream::iter([Bytes::from(head)])
        .chain(chunks)
        .chain(stream::iter([Bytes::from("\r\n--X--\r\n")]))
        .map(Ok::<_, std::io::Error>);
    let request = request("POST", "/", &[UPLOAD], "").map(|_| Body::from_stream(form));
    assert_eq!(send(&calls::post(count), request).await.body, "1000000");
}

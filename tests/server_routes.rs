//! Routes without a port: who may call them, what their handlers get, and what they answer.

#[path = "support/calls/mod.rs"]
mod calls;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use bytes::Bytes;
use dayzero::prelude::*;
use dayzero::server::adapters::Plain;
use dayzero::server::middleware::{IntoLayer, Next};
use dayzero::server::routes::{Redirect, Service};
use dayzero::testing::TestApp;
use http::{Method, StatusCode, header};
use http_body_util::BodyExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tower_http::set_header::SetResponseHeaderLayer;
use tower_http::timeout::TimeoutLayer;

#[derive(Clone)]
struct Greeting(&'static str);

#[derive(Serialize, Deserialize)]
struct Note {
    title: String,
}

async fn greet(State(greeting): State<Greeting>, Path(name): Path<String>) -> String {
    format!("{} {name}", greeting.0)
}

async fn create(caller: Caller, Json(note): Json<Note>) -> Result<Json<Value>> {
    if note.title.is_empty() {
        return Err(Error::not_found("title"));
    }
    Ok(Json(json!({ "title": note.title, "by": caller.id() })))
}

async fn who(caller: Option<Caller>) -> String {
    caller.map_or("nobody".into(), |caller| caller.id().to_owned())
}

/// The token is the user's id, and a writer may write.
async fn who_is_calling(token: Token) -> Result<Option<Caller>> {
    Ok(token.0.map(|id| match id.as_str() {
        "writer" => Caller::new(id).permissions(["notes:write"]),
        _ => Caller::new(id),
    }))
}

fn app(routes: Routes) -> Result<Service> {
    let mut clients = Clients::default();
    clients.insert(Greeting("hello"));
    clients.caller(who_is_calling);
    routes.connect(&clients)
}

fn notes() -> Routes {
    Routes::new("/notes")
        .get("/greet/{name}", greet, Access::Public)
        .get("/who", who, Access::Public)
        .get("/mine", who, Access::SignedIn)
        .post("/", create, Access::needs("notes:write"))
}

async fn call(
    service: &Service,
    method: Method,
    path: &str,
    token: &str,
    body: &str,
) -> (u16, String) {
    let mut request = http::Request::builder().method(method).uri(path);
    if !token.is_empty() {
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    if !body.is_empty() {
        request = request.header(header::CONTENT_TYPE, "application/json");
    }
    let request = request.body(Body::from(body.to_owned())).unwrap();
    let response = service.handle(request).await;
    let status = response.status().as_u16();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8(body.to_vec()).unwrap())
}

#[tokio::test]
async fn a_handler_gets_what_it_asks_for() {
    let service = app(notes()).unwrap();
    let answer = call(&service, Method::GET, "/notes/greet/ada%20l", "", "").await;
    assert_eq!(answer, (200, "hello ada l".into()));
    let answer = call(
        &service,
        Method::POST,
        "/notes",
        "writer",
        r#"{"title":"x"}"#,
    )
    .await;
    assert_eq!(answer, (200, r#"{"by":"writer","title":"x"}"#.into()));
    let (status, body) = call(
        &service,
        Method::POST,
        "/notes",
        "writer",
        r#"{"title":""}"#,
    )
    .await;
    assert_eq!(status, 404);
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["error"]["message"], "title not found");
}

#[tokio::test]
async fn only_callers_who_may_get_through() {
    let service = app(notes()).unwrap();
    for (method, path, token, status) in [
        (Method::POST, "/notes", "", 401),
        (Method::POST, "/notes", "reader", 403),
        (Method::GET, "/notes/mine", "", 401),
        (Method::GET, "/notes/mine", "reader", 200),
        (Method::GET, "/notes/who", "", 200),
        (Method::GET, "/nothing", "", 404),
        (Method::DELETE, "/notes", "writer", 405),
    ] {
        let answer = call(&service, method.clone(), path, token, "").await;
        assert_eq!(answer.0, status, "{method} {path} as `{token}`");
    }
}

#[tokio::test]
async fn layers_of_tower_and_functions_run_around_handlers() {
    async fn shout(
        State(greeting): State<Greeting>,
        request: Request,
        next: Next,
    ) -> Result<Response> {
        let mut response = next.run(request).await;
        response
            .headers_mut()
            .insert("x-greeting", greeting.0.parse().unwrap());
        Ok(response)
    }
    let header = SetResponseHeaderLayer::overriding(
        header::SERVER,
        http::HeaderValue::from_static("dayzero"),
    );
    let limit = TimeoutLayer::with_status_code(StatusCode::REQUEST_TIMEOUT, Duration::from_secs(5));
    let routes = notes().layer(shout).layer(header).layer(limit);
    assert_eq!(
        routes.table()[1].to_string(),
        "GET /notes/who public [shout, SetResponseHeaderLayer, TimeoutLayer]"
    );
    let service = app(routes).unwrap();
    let request = http::Request::builder()
        .uri("/notes/who")
        .body(Body::default());
    let response = service.handle(request.unwrap()).await;
    assert_eq!(response.headers()["x-greeting"], "hello");
    assert_eq!(response.headers()["server"], "dayzero");
}

#[test]
fn every_mistake_in_a_list_of_routes_is_reported_at_once() {
    async fn twice(_: Json<Note>, _: Json<Note>) {}
    async fn numbers(_: State<u64>) {}
    let routes = Routes::new("/notes")
        .get("/", numbers, Access::Public)
        .get("/", who, Access::Public)
        .post("/", twice, Access::Public)
        .get("/{id}", who, Access::Public)
        .get("/{name}", who, Access::Public)
        .get("/greet", greet, Access::Public)
        .get("/:id", who, Access::Public);
    let error = app(routes).err().unwrap().to_string();
    let lines: Vec<_> = error.lines().collect();
    assert_eq!(
        lines,
        [
            "route GET /notes is in the list twice",
            "route POST /notes reads the body more than once, with `Json<Note>` and `Json<Note>`",
            "route GET /notes/{name} and /notes/{id} match the same requests: the names of parameters make no difference",
            "route GET /notes/greet asks for `Path`, but its address has no parameter such as `{id}`",
            "route GET /notes/:id: an address starts with `/`, and writes parameters as `{name}`",
            "route GET /notes asks for `State<u64>`, which the app does not add: use `App::provide` or `App::settings`",
        ]
    );
}

/// Everything wrong with routes at these addresses, one line for each mistake.
fn mistakes(paths: &[&str]) -> Vec<String> {
    let add = |routes: Routes, path: &&str| routes.get(path, async || (), Access::Public);
    let routes = paths.iter().fold(Routes::default(), add);
    let error = app(routes).err().map(|error| error.to_string());
    let lines = error.iter().flat_map(|error| error.lines());
    lines.map(str::to_owned).collect()
}

/// The address of the route that answers, and what its parameter `x` is.
async fn found(paths: &[&str], uri: &str) -> Option<String> {
    async fn show(route: dayzero::server::routes::Extension<String>, request: Request) -> String {
        drop(request);
        route.0
    }
    let routes = paths.iter().fold(Routes::default(), |routes, path| {
        let path = path.to_string();
        let name = path.clone();
        let note = move |mut request: Request, next: Next| {
            request.extensions_mut().insert(name.clone());
            next.run(request)
        };
        routes.nest(Routes::new("").get(&path, show, Access::Public).layer(note))
    });
    let reply = calls::call(&app(routes).unwrap(), "GET", uri, &[]).await;
    (reply.status == 200).then_some(reply.body)
}

#[tokio::test]
async fn a_parameter_fills_one_part_and_a_rest_fills_all_that_follow() {
    let paths = ["/a/{x}", "/a/{x}/b", "/a/new", "/files/{*rest}", "/files"];
    for (uri, route) in [
        ("/a/7", Some("/a/{x}")),
        ("/a/7/b", Some("/a/{x}/b")),
        // The fixed address wins, whatever the order.
        ("/a/new", Some("/a/new")),
        ("/a/new/b", Some("/a/{x}/b")),
        ("/a/b%2Fc", Some("/a/{x}")),
        ("/a/7/c", None),
        ("/a", None),
        ("/a/", None),
        ("/files/a.txt", Some("/files/{*rest}")),
        ("/files/a/b/c", Some("/files/{*rest}")),
        ("/files", Some("/files")),
        ("/files/", None),
    ] {
        assert_eq!(found(&paths, uri).await.as_deref(), route, "{uri}");
    }
}

#[tokio::test]
async fn an_address_matches_exactly_as_it_is_written() {
    let paths = [
        "/list/",
        "/.well-known/app.json",
        "/caf%C3%A9",
        "/v1.2/x",
        "/{{x}}",
    ];
    for (uri, matches) in [
        ("/list/", true),
        ("/list", false),
        ("/List/", false),
        ("//list/", false),
        ("/.well-known/app.json", true),
        ("/.well-known/appxjson", false),
        ("/caf%C3%A9", true),
        ("/v1.2/x", true),
        ("/v1.2/x/", false),
        ("/v1.2/y/../x", false),
        ("/v1.2/x?y=1", true),
        ("/{x}", true),
    ] {
        assert_eq!(found(&paths, uri).await.is_some(), matches, "{uri}");
    }
}

#[test]
fn an_address_that_can_never_work_is_a_mistake() {
    let slash = "an address starts with `/`, and writes parameters as `{name}`";
    let braces = "a parameter is written as `{name}`";
    let encoded = "never arrives like this in an address, so write it percent-encoded";
    for (path, text) in [
        ("a", slash),
        ("/:id", slash),
        ("/a/*rest", slash),
        ("/{id", braces),
        ("/{}", braces),
        (
            "/{*rest}/a",
            "a parameter such as `{*rest}` can only stand at the end",
        ),
        ("/{id}.json", "a parameter fills everything between two `/`"),
        ("/{a}-{b}", "a parameter fills everything between two `/`"),
        ("/caf\u{e9}", encoded),
        ("/a b", encoded),
        ("/a?b=1", encoded),
        ("/a#b", encoded),
    ] {
        let lines = mistakes(&[path]);
        assert_eq!(lines.len(), 1, "{path}: {lines:?}");
        assert!(lines[0].ends_with(text), "{path}: {lines:?}");
    }
    assert_eq!(
        mistakes(&["/", "/a/", "/a", "/.a/b.c", "/{{a}}", "/a%20b"]),
        [""; 0]
    );
}

#[test]
fn a_part_without_its_slash_does_not_become_another_address() {
    let routes =
        Routes::new("/v1").nest(Routes::new("notes").get("/", async || (), Access::Public));
    let error = app(routes).err().unwrap().to_string();
    assert!(
        error.starts_with("route GET /v1notes: an address starts with `/`"),
        "{error}"
    );
    let routes = Routes::new("/notes").get("list", async || (), Access::Public);
    assert!(app(routes).is_err());
}

/// Notes below projects below workspaces, with a layer on each group.
fn four_levels() -> Routes {
    async fn show(
        caller: Caller,
        Path((workspace, project, id)): Path<(String, i64, i64)>,
    ) -> String {
        format!("{} {workspace} {project} {id}", caller.id())
    }
    #[derive(Deserialize)]
    struct Place {
        workspace: String,
        project: i64,
    }
    async fn list(Path(place): Path<Place>) -> String {
        format!("{} {}", place.workspace, place.project)
    }
    async fn inner(request: Request, next: Next) -> Response {
        pass("inner", request, next).await
    }
    async fn middle(request: Request, next: Next) -> Response {
        pass("middle", request, next).await
    }
    async fn outer(request: Request, next: Next) -> Response {
        pass("outer", request, next).await
    }
    /// Adds its name to the answer on the way out, so the innermost comes first.
    async fn pass(name: &'static str, request: Request, next: Next) -> Response {
        let mut response = next.run(request).await;
        let name = http::HeaderValue::from_static(name);
        response.headers_mut().append("x-layer", name);
        response
    }
    let notes = Routes::new("/notes")
        .get("/", list, Access::Public)
        .get("/{id}", show, Access::needs("notes:write"))
        .layer(inner);
    let projects = Routes::new("/projects/{project}")
        .get("/", list, Access::SignedIn)
        .nest(notes)
        .layer(middle);
    let workspaces = Routes::new("/workspaces/{workspace}")
        .nest(projects)
        .layer(outer)
        // Added after the layer, so outside of it.
        .get("/", async |Path(name): Path<String>| name, Access::Public);
    Routes::new("/v1").nest(workspaces)
}

#[test]
fn groups_nest_to_any_depth_and_the_table_shows_each_route_in_full() {
    let table = four_levels().table();
    let table: Vec<_> = table.iter().map(ToString::to_string).collect();
    let project = "/v1/workspaces/{workspace}/projects/{project}";
    assert_eq!(
        table,
        [
            format!("GET {project} signed in [middle, outer]"),
            format!("GET {project}/notes public [inner, middle, outer]"),
            format!("GET {project}/notes/{{id}} needs notes:write [inner, middle, outer]"),
            "GET /v1/workspaces/{workspace} public".to_owned(),
        ]
    );
}

#[tokio::test]
async fn a_nested_route_keeps_its_access_and_reads_the_parameters_of_every_group() {
    let service = app(four_levels()).unwrap();
    let project = "/v1/workspaces/acme/projects/7";
    for (path, token, status, body) in [
        (project.to_owned(), "", 401, None),
        (project.to_owned(), "reader", 200, Some("acme 7")),
        (format!("{project}/notes"), "", 200, Some("acme 7")),
        (format!("{project}/notes/3"), "", 401, None),
        (format!("{project}/notes/3"), "reader", 403, None),
        (
            format!("{project}/notes/3"),
            "writer",
            200,
            Some("writer acme 7 3"),
        ),
        ("/v1/workspaces/acme".to_owned(), "", 200, Some("acme")),
        // No group answers below another address, nor for its own prefix alone.
        ("/projects/7/notes".to_owned(), "", 404, None),
        ("/v1".to_owned(), "", 404, None),
    ] {
        let answer = call(&service, Method::GET, &path, token, "").await;
        assert_eq!(answer.0, status, "{path} as `{token}`");
        if let Some(body) = body {
            assert_eq!(answer.1, body, "{path} as `{token}`");
        }
    }
    let reply = calls::call(&service, "GET", &format!("{project}/notes"), &[]).await;
    let ran: Vec<_> = reply.headers.get_all("x-layer").iter().collect();
    assert_eq!(ran, ["inner", "middle", "outer"]);
    let reply = calls::call(&service, "GET", "/v1/workspaces/acme", &[]).await;
    assert!(!reply.headers.contains_key("x-layer"));
}

/// Read by name, only one of the two values could reach the handler.
#[test]
fn a_parameter_name_that_two_groups_share_is_a_mistake() {
    let posts = Routes::new("/posts/{id}").get("/", async || (), Access::Public);
    let error = app(Routes::new("/users/{id}").nest(posts)).err().unwrap();
    assert_eq!(
        error.to_string(),
        "route GET /users/{id}/posts/{id} has the parameter `{id}` more than once: \
         give each its own name"
    );
    assert_eq!(mistakes(&["/{id}/{*id}", "/a/{id}/{id}/{id}"]).len(), 2);
    // Neither of these is one name twice.
    assert_eq!(
        mistakes(&["/b/{id}/{ids}", "/c/{{id}}/{id}", "/d/id/{id}"]),
        [""; 0]
    );
}

#[test]
fn addresses_that_match_the_same_requests_are_a_mistake() {
    let same = "route GET /a/{name}/b and /a/{id}/b match the same requests: \
                the names of parameters make no difference";
    assert_eq!(mistakes(&["/a/{id}/b", "/a/{name}/b"]), [same]);
    assert_eq!(
        mistakes(&["/a", "/a"]),
        ["route GET /a is in the list twice"]
    );
    // These only look alike.
    assert_eq!(mistakes(&["/a/{id}", "/a/{id}/b", "/a/b", "/a"]), [""; 0]);
}

#[test]
fn only_the_route_itself_may_read_the_body() {
    async fn reads(_: Bytes, request: Request, next: Next) -> Response {
        next.run(request).await
    }
    let routes = Routes::new("/a")
        .post("/", async || (), Access::Public)
        .layer(reads);
    let error = app(routes).err().unwrap().to_string();
    let text = "route POST /a: layer reads reads the body with `Bytes`, \
                and leaves nothing for the route";
    assert_eq!(error, text);

    async fn who_is_calling(_: String) -> Result<Option<Caller>> {
        Ok(None)
    }
    let mut clients = Clients::default();
    clients.caller(who_is_calling);
    let error = Routes::default()
        .connect(&clients)
        .err()
        .unwrap()
        .to_string();
    assert!(
        error.contains("`App::caller` reads the body with `String`"),
        "{error}"
    );
}

/// A closure has no name.
#[tokio::test]
async fn a_layer_without_a_name_is_found_by_its_place() {
    let passes = async |request: Request, next: Next| next.run(request).await;
    let asks = async |_: State<u8>, request: Request, next: Next| next.run(request).await;
    let reads = async |_: Bytes, request: Request, next: Next| next.run(request).await;
    let asked = "layer 2 asks for `State<u8>`, which the app does not add: \
                 use `App::provide` or `App::settings`";
    let read = "reads the body with `Bytes`, and leaves nothing for the route";
    let routes = || Routes::new("/a").post("/", async || (), Access::Public);

    let error = app(routes().layer(passes).layer(reads)).err().unwrap();
    assert_eq!(error.to_string(), format!("route POST /a: layer 2 {read}"));

    let layers = [passes.into_layer(), asks.into_layer(), reads.into_layer()];
    let error = routes().connect_with(&Clients::default(), &layers).err();
    let expected = format!("{asked}\nlayer 3 {read}");
    assert_eq!(error.unwrap().to_string(), expected);

    let app = App::new("notes").server(Plain).routes(routes());
    let app = app.layer(passes).layer(asks).layer(reads);
    let error = TestApp::new(app).start().await.err();
    let error = error.unwrap().to_string();
    assert!(error.starts_with(&expected), "{error}");
}

#[tokio::test]
async fn methods_at_one_address_have_their_own_access() {
    let routes = Routes::new("/notes")
        .get("/", async || "list", Access::Public)
        .post("/", async || "made", Access::SignedIn)
        .on(Method::OPTIONS, "/", async || "options", Access::Public);
    let service = app(routes).unwrap();
    for (method, token, answer) in [
        (Method::GET, "", (200, "list")),
        (Method::HEAD, "", (200, "")),
        (Method::OPTIONS, "", (200, "options")),
        (Method::POST, "me", (200, "made")),
    ] {
        let reply = call(&service, method.clone(), "/notes", token, "").await;
        assert_eq!(reply, (answer.0, answer.1.to_owned()), "{method}");
    }
    assert_eq!(call(&service, Method::POST, "/notes", "", "").await.0, 401);
    let reply = calls::call(&service, "DELETE", "/notes", &[]).await;
    assert_eq!(
        (reply.status, reply.header("allow")),
        (405, "GET,POST,OPTIONS,HEAD")
    );
}

#[tokio::test]
async fn head_is_checked_like_the_get_it_comes_with() {
    let service = app(notes()).unwrap();
    assert_eq!(
        call(&service, Method::HEAD, "/notes/mine", "", "").await.0,
        401
    );
    let reply = calls::call(&service, "GET", "/notes/mine", &[]).await;
    assert_eq!(reply.header("www-authenticate"), "Bearer");
}

#[tokio::test]
async fn a_refusal_carries_the_request_id() {
    let service = app(notes()).unwrap();
    let id = [("x-request-id", "req-1")];
    let reply = calls::call(&service, "GET", "/notes/mine", &id).await;
    assert_eq!(reply.error()["request_id"], "req-1");
}

#[tokio::test]
async fn refused_callers_do_not_reach_the_layers_and_the_last_layer_runs_first() {
    let calls = Arc::new(AtomicUsize::new(0));
    // Each layer notes at which position it ran.
    let layer = |position: usize| {
        let calls = Arc::clone(&calls);
        move |request: Request, next: Next| {
            assert_eq!(calls.fetch_add(1, Ordering::SeqCst), position);
            next.run(request)
        }
    };
    let routes = Routes::new("/")
        .get("/", async || (), Access::SignedIn)
        .layer(layer(2))
        .layer(layer(1));
    let service = app(Routes::default().nest(routes).layer(layer(0))).unwrap();
    assert_eq!(call(&service, Method::GET, "/", "", "").await.0, 401);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(call(&service, Method::GET, "/", "me", "").await.0, 200);
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn a_layer_can_read_the_body_and_hand_it_on_or_answer_itself() {
    async fn signed(request: Request, next: Next) -> Result<Response> {
        let (parts, body) = request.into_parts();
        let body = body.collect().await.unwrap().to_bytes();
        if body.is_empty() {
            return Ok(Redirect::to("/in").into_response());
        }
        if !body.starts_with(b"signed:") {
            return Err(Error::unauthorized("bad signature"));
        }
        Ok(next.run(Request::from_parts(parts, body.into())).await)
    }
    async fn echo(body: Bytes) -> Bytes {
        body
    }
    let routes = Routes::new("/")
        .post("/", echo, Access::Public)
        .layer(signed);
    let service = app(routes).unwrap();
    for (body, status) in [("signed:hi", 200), ("hi", 401), ("", 303)] {
        let reply = calls::send(&service, calls::request("POST", "/", &[], body)).await;
        assert_eq!(reply.status, status, "{body}");
        if status == 200 {
            assert_eq!(reply.body, body);
        }
    }
}

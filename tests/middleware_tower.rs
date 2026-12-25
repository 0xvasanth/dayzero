//! The layers of `tower-http` around a group of routes, and what `App` adds for those around a
//! whole app. More of those is tested in `src/server/middleware/standard.rs`.

#[path = "support/middleware/mod.rs"]
mod support;

use std::time::Duration;

use dayzero::prelude::*;
use dayzero::server::adapters::Plain;
use dayzero::server::routes::Service;
use dayzero::testing::TestApp;
use http::{Method, StatusCode};
use support::{app_with, call};
use tower_http::compression::CompressionLayer;
use tower_http::cors::{Any, CorsLayer};
use tower_http::timeout::TimeoutLayer;

fn app(routes: Routes) -> Service {
    let mut clients = Clients::default();
    clients.caller(async |token: Token| Ok(token.0.map(Caller::new)));
    app_with(Default::default(), clients, routes)
}

#[tokio::test]
async fn cors_around_a_group_answers_a_preflight_where_the_group_has_an_options_route() {
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods([Method::POST]);
    let routes = Routes::new("/notes")
        .post("/", async || "created", Access::needs("notes:write"))
        // The layers of a group run only for its own routes, so a preflight needs one.
        .on(Method::OPTIONS, "/", async || {}, Access::Public)
        .post("/import", async || "imported", Access::SignedIn)
        .layer(cors)
        .get("/", async || "all notes", Access::Public);
    let app = app(routes);
    let ask = [
        ("origin", "https://app.test"),
        ("access-control-request-method", "POST"),
    ];
    let preflight = call(&app, "OPTIONS", "/notes", &ask).await;
    assert_eq!(preflight.status, 200);
    assert_eq!(preflight.header("access-control-allow-methods"), "POST");
    assert_eq!(
        call(&app, "OPTIONS", "/notes/import", &ask).await.status,
        405
    );

    let ann = ("authorization", "Bearer ann");
    let reply = call(&app, "POST", "/notes/import", &[ask[0], ann]).await;
    assert_eq!(
        (&*reply.body, reply.header("access-control-allow-origin")),
        ("imported", "*")
    );
    let outside = call(&app, "GET", "/notes", &ask).await;
    assert!(!outside.headers.contains_key("access-control-allow-origin"));
}

#[tokio::test]
async fn compression_and_a_timeout_of_tower_work_around_a_group() {
    let slow = async || tokio::time::sleep(Duration::from_secs(20)).await;
    let limit =
        TimeoutLayer::with_status_code(StatusCode::GATEWAY_TIMEOUT, Duration::from_millis(20));
    let routes = Routes::default()
        .get("/slow", slow, Access::Public)
        .layer(limit)
        .get("/text", async || "text ".repeat(1000), Access::Public)
        .layer(CompressionLayer::new().gzip(true));
    let app = app(routes);
    let request = support::request("GET", "/text", &[("accept-encoding", "gzip")], "");
    let response = app.handle(request).await;
    assert_eq!(response.headers()["content-encoding"], "gzip");
    assert_eq!(response.headers()["x-frame-options"], "DENY");
    assert_eq!(call(&app, "GET", "/slow", &[]).await.status, 504);
}

/// Without the header, the browser hides the status and the request id from the page.
#[tokio::test]
async fn cors_around_an_app_is_on_the_answer_to_a_panic_too() {
    let broken = async || -> &'static str { panic!("expected") };
    let missing = async || Err::<String, _>(Error::not_found("note"));
    let routes = Routes::new("/").get("/broken", broken, Access::Public);
    let routes = routes.get("/missing", missing, Access::Public);
    let app = App::new("notes")
        .server(Plain)
        .layer(CorsLayer::new().allow_origin(Any))
        .routes(routes);
    let app = TestApp::new(app).start().await.unwrap();
    for (path, status) in [("/missing", 404), ("/broken", 500)] {
        let answer = app.get(path).header("origin", "https://app.test").await;
        assert_eq!(answer.status(), status);
        let allowed = answer.header("access-control-allow-origin");
        assert_eq!(allowed, Some("*"), "{path}");
        assert!(answer.header("x-request-id").is_some(), "{path}");
    }
}

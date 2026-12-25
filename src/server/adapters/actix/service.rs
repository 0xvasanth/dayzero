//! Answers the requests of Actix with dayzero's routes.

use std::future::ready;
use std::rc::Rc;

use actix_web::{HttpMessage, HttpRequest, HttpResponse, Route, rt, web};
use futures::StreamExt;
use tokio::io::{AsyncWriteExt, duplex, split};
use tokio_util::io::ReaderStream;

use crate::server::adapters::actix::answer::{Asked, Begun, answer, append, status};
use crate::server::adapters::actix::home::{self, Home, Inside};
use crate::server::adapters::actix::request::{AfterLayers, body, head, length};
use crate::server::routes::{Body, IntoResponse, Io, Service, Upgrade, is_websocket};

/// The most bytes that wait in the pipe between Actix and a WebSocket.
const PIPE: usize = 64 << 10;

/// Answer with dayzero's routes in an Actix app that keeps its own `main`.
///
/// The old routes are asked first, and dayzero answers the rest. Such an app also runs its
/// migrations and jobs itself, and stops by itself. Connect the routes in `main`, not in the
/// closure: their connections then outlive Actix's own threads.
///
/// ```no_run
/// use actix_web::{App, HttpServer, web};
/// use dayzero::{Clients, prelude::*};
///
/// async fn note() -> &'static str { "a note" }
/// fn old_routes(app: &mut web::ServiceConfig) {
///     app.route("/old", web::get().to(async || "still here"));
/// }
///
/// #[actix_web::main]
/// async fn main() -> Result<(), Box<dyn std::error::Error>> {
///     let notes = Routes::new("/note").get("/", note, Access::Public);
///     let notes = notes.connect(&Clients::default())?; // the start check
///
///     HttpServer::new(move || {
///         App::new()
///             .configure(old_routes)
///             .default_service(dayzero::actix::service(&notes))
///     })
///     .h1_allow_half_closed(false) // a handler stops when its client leaves
///     .bind("127.0.0.1:8080")?
///     .run()
///     .await?;
///     Ok(())
/// }
/// ```
pub fn service(service: &Service) -> Route {
    let home = home::set(service.home());
    // Counted for each thread, like `Home`.
    let routes = Rc::new(service.without_layers());
    let service = Rc::new(service.clone());
    web::to(move |request: HttpRequest, payload| {
        // Native routes that have the address, but not the method, hand a request on.
        let is_inside = request.extensions().contains::<AfterLayers>();
        let service = if is_inside { &routes } else { &service };
        handle(Rc::clone(service), home.clone(), request, payload)
    })
}

async fn handle(
    service: Rc<Service>,
    home: Home,
    request: HttpRequest,
    payload: web::Payload,
) -> HttpResponse {
    let asked = Asked::by(&request);
    let head = match head(&request) {
        Ok(head) => head,
        Err(error) => return answer(Begun::new(error.into_response(), asked), &home),
    };
    // Some proxies set these headers on every request, also on one with a body.
    if is_websocket(head.headers()) && length(&request) == Some(0) {
        return socket(service, home, asked, head, payload).await;
    }
    let body = body(&request, payload.into_inner()).await;
    let request = head.map(|()| body);
    let work = async move { Begun::new(service.handle(request).await, asked) };
    let begun = Inside::new(work, home.clone()).finish().await;
    answer(begun, &home)
}

/// Actix hands over a connection as a payload and a body, and not as one thing to read and
/// write. A pipe joins them.
async fn socket(
    service: Rc<Service>,
    home: Home,
    asked: Asked,
    mut head: http::Request<()>,
    payload: web::Payload,
) -> HttpResponse {
    let (ours, theirs) = duplex(PIPE);
    let io = ready(Ok(Box::new(theirs) as Io));
    head.extensions_mut().insert(Upgrade::new(io));
    let request = head.map(|()| Body::default());
    let work = async move { service.handle(request).await };
    let response = Inside::new(work, home.clone()).finish().await;
    if response.status() != http::StatusCode::SWITCHING_PROTOCOLS {
        return answer(Begun::new(response, asked), &home);
    }
    let (sent, received) = split(ours);
    rt::spawn(copy(payload, received));
    let mut builder = HttpResponse::build(status(response.status()));
    let mut answer = builder
        .upgrade("websocket")
        .streaming(ReaderStream::new(sent));
    answer.headers_mut().clear();
    append(response.headers(), answer.headers_mut());
    answer
}

/// Feed what the client sends into the pipe.
async fn copy(mut payload: web::Payload, mut pipe: impl AsyncWriteExt + Unpin) {
    while let Some(Ok(chunk)) = payload.next().await {
        if pipe.write_all(&chunk).await.is_err() {
            return;
        }
    }
    let _ = pipe.shutdown().await;
}

//! Puts dayzero's layers around a route written directly in Actix.
//!
//! The layers can move between threads and native routes cannot, so the two talk over channels:
//! the layers run here, and their end hands the request to the route, which has a task of its
//! own on the same thread.

use std::panic::{AssertUnwindSafe, resume_unwind};
use std::sync::{Mutex, PoisonError};
use std::thread;

use actix_web::body::{BodySize, BoxBody, MessageBody};
use actix_web::dev::{Payload, ServiceRequest, ServiceResponse};
use actix_web::error::{InternalError, PayloadError};
use actix_web::http::header::CONTENT_LENGTH;
use actix_web::http::{Method, StatusCode};
use actix_web::middleware::Next as ActixNext;
use actix_web::{Error, HttpMessage, HttpRequest, HttpResponse, rt};
use futures::{FutureExt, StreamExt};
use tokio::sync::{mpsc, oneshot};
use tracing::{Instrument, Span};

use crate::context::{Caller, RequestId};
use crate::server::adapters::actix::answer::{Asked, Begun, answer, append};
use crate::server::adapters::actix::home::{Home, Inside};
use crate::server::adapters::actix::request::{AfterLayers, Channel, body, head, headers, length};
use crate::server::adapters::native;
use crate::server::middleware::Next;
use crate::server::routes::{Body, BoxError, IntoResponse, MatchedRoute, Request, Response};

/// A request that came through the layers, the span of its log lines, and where its answer goes,
/// or the panic of its handler.
type Call = (Request, Span, oneshot::Sender<thread::Result<Response>>);

/// What cannot leave this thread: the request of Actix, and the answer of a WebSocket, whose
/// body is the connection.
type Kept = (HttpRequest, Option<HttpResponse<BoxBody>>);

/// Answer with the native route behind `next`, which is registered at `path` if that is known.
pub(super) async fn run(
    around: &Next,
    path: Option<&str>,
    home: &Home,
    request: ServiceRequest,
    next: ActixNext<BoxBody>,
) -> Result<ServiceResponse, Error> {
    let (request, payload) = request.into_parts();
    let asked = Asked::by(&request);
    let head = match head(&request) {
        Ok(head) => head,
        Err(error) => {
            let refused = answer(Begun::new(error.into_response(), asked), home);
            return Ok(ServiceResponse::new(request, refused));
        }
    };
    let answer = |response| answer(Begun::new(response, asked), home);
    // Without a body the payload stays here: for a WebSocket it is the connection.
    let (body, payload) = match length(&request) {
        Some(0) => (Body::default(), Some(payload)),
        _ => (body(&request, payload).await, None),
    };
    let (route, mut called) = route();
    let layers = native::run(around, head.map(|()| body), path, route);
    let mut layers = Box::pin(Inside::new(layers, home.clone()).finish());
    let call = tokio::select! {
        biased;
        Ok(call) = &mut called => call,
        // A layer answered without calling the route.
        refused = &mut layers => return Ok(ServiceResponse::new(request, answer(refused))),
    };
    let (keep, mut kept) = oneshot::channel();
    rt::spawn(handle(call, payload, request, next, keep));
    let response = layers.await;
    match kept.try_recv() {
        Ok((request, Some(mut socket))) => {
            socket.headers_mut().clear();
            append(response.headers(), socket.headers_mut());
            Ok(ServiceResponse::new(request, socket))
        }
        Ok((request, None)) => Ok(ServiceResponse::new(request, answer(response))),
        // The route failed, or a layer did not wait for it, such as a time limit. Without the
        // request, only an error can carry the answer.
        Err(_) => {
            let response = answer(response);
            Err(InternalError::from_response("answered without its request", response).into())
        }
    }
}

/// The end of the layers, and where its call arrives. Actix can answer only one for each request.
fn route() -> (Next, oneshot::Receiver<Call>) {
    let (call, called) = oneshot::channel::<Call>();
    let call = Mutex::new(Some(call));
    let route = Next::new(move |request| {
        let (back, response) = oneshot::channel();
        let call = call.lock().unwrap_or_else(PoisonError::into_inner).take();
        match call {
            // Fails only if the client has left, and then nobody waits for the answer.
            Some(call) => drop(call.send((request, Span::current(), back))),
            None => tracing::error!("a layer called a native route again, which Actix cannot do"),
        }
        async move {
            match response.await {
                Ok(Ok(response)) => response,
                // For the layer that catches panics, as if it had happened here.
                Ok(Err(panic)) => resume_unwind(panic),
                Err(_) => http::StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            }
        }
    });
    (route, called)
}

/// Call the native route and hand back its answer.
///
/// It stops when nobody waits for the answer any more. That is when the client leaves, unless a
/// layer such as `idempotency` goes on without it.
async fn handle(
    (request, span, mut back): Call,
    payload: Option<Payload>,
    original: HttpRequest,
    next: ActixNext<BoxBody>,
    keep: oneshot::Sender<Kept>,
) {
    let is_head = original.method() == Method::HEAD;
    let native = call(request, payload, original, next).instrument(span);
    let answered = tokio::select! {
        biased;
        answered = AssertUnwindSafe(native).catch_unwind() => answered,
        () = back.closed() => return,
    };
    let response = answered.map(|answered| match answered {
        Ok(answered) => {
            let (request, response) = answered.into_parts();
            let (response, socket) = movable(response, is_head);
            let _ = keep.send((request, socket));
            response
        }
        // From a middleware of Actix. The layers see its answer like any other.
        Err(error) => movable(error.error_response(), is_head).0,
    });
    let _ = back.send(response);
}

/// Call the native route with the request as the layers left it.
async fn call(
    changed: Request,
    payload: Option<Payload>,
    request: HttpRequest,
    next: ActixNext<BoxBody>,
) -> Result<ServiceResponse, Error> {
    let (parts, body) = changed.into_parts();
    let payload = payload.unwrap_or_else(|| {
        let broken = |error: BoxError| PayloadError::Io(std::io::Error::other(error));
        let chunks = body.into_stream();
        Payload::Stream {
            payload: Box::pin(chunks.map(move |chunk| chunk.map_err(broken))),
        }
    });
    let mut request = ServiceRequest::from_parts(request, payload);
    request.headers_mut().clear();
    append(&parts.headers, request.headers_mut());
    if let Some(caller) = parts.extensions.get::<Caller>() {
        request.extensions_mut().insert(caller.clone());
    }
    let id = parts.extensions.get::<RequestId>().cloned();
    let matched = parts.extensions.get::<MatchedRoute>().cloned();
    request
        .extensions_mut()
        .insert(AfterLayers(parts.extensions));
    let answered = match id {
        Some(id) => {
            request.extensions_mut().insert(id.clone());
            id.scope(async move { next.call(request).await }).await
        }
        None => next.call(request).await,
    }?;
    // Behind a guard, only Actix has found the address. One that was known before stays.
    if let (Some(matched), Some(path)) = (matched, answered.request().match_pattern()) {
        matched.set(&path);
    }
    Ok(answered)
}

/// The answer as the layers can have it. That of a WebSocket also stays here as it is, and the
/// layers only see its head.
fn movable(
    mut response: HttpResponse<BoxBody>,
    is_head: bool,
) -> (Response, Option<HttpResponse<BoxBody>>) {
    // A route may have copied it from elsewhere. It would cut the answer off here.
    if !sends_own_length(&response, is_head) {
        response.headers_mut().remove(CONTENT_LENGTH);
    }
    let mut head = http::Response::new(());
    *head.status_mut() = http::StatusCode::from_u16(response.status().as_u16())
        .unwrap_or(http::StatusCode::INTERNAL_SERVER_ERROR);
    *head.headers_mut() = headers(response.headers());
    if response.status() == StatusCode::SWITCHING_PROTOCOLS {
        return (head.map(|()| Body::default()), Some(response));
    }
    let (_, body) = response.into_parts();
    (head.map(|()| outgoing(body)), None)
}

/// Whether to keep the length that the route has written into the headers. Actix mostly goes by the
/// body and leaves it out.
fn sends_own_length(response: &HttpResponse<BoxBody>, is_head: bool) -> bool {
    match response.body().size() {
        _ if response.status() == StatusCode::NOT_MODIFIED => true,
        // The answer to a HEAD has no body, and can still say how long the one to a GET is.
        BodySize::None | BodySize::Sized(0) => is_head,
        BodySize::Sized(_) => false,
        BodySize::Stream => !response.head().chunked(),
    }
}

/// The body of a native route, which stays on this thread, as one that can move.
fn outgoing(body: BoxBody) -> Body {
    let mut body = match body.try_into_bytes() {
        Ok(bytes) => return bytes.into(),
        Err(body) => body,
    };
    let left = match body.size() {
        // Of a file, for example. A layer that changes the body loses it, as it should.
        BodySize::Sized(length) => Some(length),
        _ => None,
    };
    let (sender, receiver) = mpsc::channel(1);
    rt::spawn(async move {
        loop {
            let next = std::future::poll_fn(|cx| std::pin::Pin::new(&mut body).poll_next(cx));
            let chunk = tokio::select! {
                chunk = AssertUnwindSafe(next).catch_unwind() => chunk,
                () = sender.closed() => return,
            };
            let Ok(chunk) = chunk else {
                // Just ending here would look like the end of the body.
                let broken = BoxError::from("the route panicked while it sent its answer");
                let _ = sender.send(Err(broken)).await;
                return;
            };
            let Some(chunk) = chunk else { return };
            let chunk = chunk.map_err(|error| BoxError::from(error.to_string()));
            if sender.send(chunk).await.is_err() {
                return;
            }
        }
    });
    Body::new(Channel { receiver, left })
}

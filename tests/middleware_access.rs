//! Access tokens and access rules together: what callers may do, and what they learn when not.
#![cfg(feature = "auth")]

#[path = "support/middleware/mod.rs"]
mod support;

use dayzero::auth::{Jwt, JwtConfig};
use dayzero::prelude::*;
use dayzero::server::routes::Service;
use serde::{Deserialize, Serialize};
use support::{Reply, call};

#[derive(Serialize, Deserialize)]
struct Role {
    role: String,
}

/// What an app writes to let in callers with an access token.
async fn who_is_calling(State(jwt): State<Jwt>, token: Token) -> Result<Option<Caller>> {
    let Some(token) = token.0 else {
        return Ok(None);
    };
    let claims = jwt.verify_access::<Role>(&token)?;
    let caller = Caller::new(claims.sub);
    Ok(Some(match claims.custom.role.as_str() {
        "admin" => caller.permissions(["users:write"]),
        _ => caller,
    }))
}

fn jwt(key: &str) -> Jwt {
    Jwt::new(&JwtConfig {
        key: key.repeat(32),
        audience: "app".into(),
        ..Default::default()
    })
    .unwrap()
}

fn app() -> Service {
    async fn me(caller: Caller) -> String {
        caller.id().to_owned()
    }
    async fn maybe(caller: Option<Caller>) -> String {
        caller.map_or("nobody".into(), |caller| caller.id().to_owned())
    }
    let mut clients = Clients::default();
    clients.insert(jwt("a"));
    clients.caller(who_is_calling);
    let routes = Routes::default()
        .get("/me", me, Access::SignedIn)
        .get("/admin", me, Access::needs("users:write"))
        .get("/maybe", maybe, Access::Public)
        // Public by mistake, but the handler asks who is calling.
        .get("/argument", me, Access::Public);
    routes.connect(&clients).unwrap()
}

async fn get(path: &str, authorization: &str) -> Reply {
    call(&app(), "GET", path, &[("authorization", authorization)]).await
}

fn role(role: &str) -> Role {
    Role { role: role.into() }
}

#[tokio::test]
async fn a_valid_token_says_who_is_calling_and_what_they_may_do() {
    let token = jwt("a").issue_access("ann", &role("user")).unwrap();
    let reply = get("/me", &format!("Bearer {token}")).await;
    assert_eq!((reply.status, &*reply.body), (200, "ann"));
    assert_eq!(get("/me", &format!("bearer {token}")).await.status, 200);
    let refused = get("/admin", &format!("Bearer {token}")).await;
    assert_eq!(refused.refusal(), (403, "FORBIDDEN".into()));
    assert!(!refused.headers.contains_key("www-authenticate"));
    let token = jwt("a").issue_access("eve", &role("admin")).unwrap();
    assert_eq!(get("/admin", &format!("Bearer {token}")).await.body, "eve");
}

#[tokio::test]
async fn anything_else_is_a_401_that_says_how_to_sign_in_and_not_what_is_wrong() {
    let good = jwt("a").issue_access("ann", &role("user")).unwrap();
    let forged = jwt("b").issue_access("ann", &role("admin")).unwrap();
    let refresh = jwt("a")
        .issue_pair("ann", &role("user"))
        .unwrap()
        .refresh_token;
    let other_claims = jwt("a")
        .issue_access("ann", &serde_json::json!({}))
        .unwrap();
    let mut messages = Vec::new();
    for (authorization, code) in [
        (format!("Bearer {forged}"), "TOKEN_INVALID"),
        (format!("Bearer {refresh}"), "TOKEN_INVALID"),
        (format!("Bearer {other_claims}"), "TOKEN_INVALID"),
        (format!("Bearer {good}x"), "TOKEN_INVALID"),
        ("Bearer a b".into(), "TOKEN_INVALID"),
        ("Bearer".into(), "UNAUTHORIZED"),
        ("Basic YTpi".into(), "UNAUTHORIZED"),
        (String::new(), "UNAUTHORIZED"),
        (good.clone(), "UNAUTHORIZED"),
    ] {
        for path in ["/me", "/admin", "/argument"] {
            let reply = get(path, &authorization).await;
            assert_eq!(
                reply.refusal(),
                (401, code.into()),
                "{path} {authorization}"
            );
            assert_eq!(reply.header("www-authenticate"), "Bearer");
            if code == "TOKEN_INVALID" {
                messages.push(reply.error()["message"].clone());
            }
        }
    }
    messages.dedup();
    assert_eq!(messages, ["The token is not valid"]);
}

#[tokio::test]
async fn an_expired_token_says_so_because_the_app_can_get_a_new_one() {
    let config = JwtConfig {
        key: "a".repeat(32),
        audience: "app".into(),
        leeway_secs: 0,
        access_ttl_secs: 1,
        ..Default::default()
    };
    let short = Jwt::new(&config).unwrap();
    let token = short.issue_access("ann", &role("user")).unwrap();
    let mut clients = Clients::default();
    clients.insert(short);
    clients.caller(who_is_calling);
    let routes = Routes::default().get("/", async || {}, Access::SignedIn);
    let app = routes.connect(&clients).unwrap();
    let headers = [("authorization", &*format!("Bearer {token}"))];
    tokio::time::sleep(std::time::Duration::from_millis(2100)).await;
    let reply = call(&app, "GET", "/", &headers).await;
    assert_eq!(reply.refusal(), (401, "TOKEN_EXPIRED".into()));
    assert_eq!(reply.header("www-authenticate"), "Bearer");
}

#[tokio::test]
async fn with_two_tokens_it_is_not_clear_who_is_calling() {
    let token = jwt("a").issue_access("ann", &role("admin")).unwrap();
    let token = format!("Bearer {token}");
    let twice = [("authorization", &*token), ("authorization", &*token)];
    for path in ["/me", "/admin", "/argument"] {
        assert_eq!(
            call(&app(), "GET", path, &twice).await.status,
            401,
            "{path}"
        );
    }
    assert_eq!(call(&app(), "GET", "/maybe", &twice).await.body, "nobody");
}

#[tokio::test]
async fn a_public_route_that_asks_refuses_a_wrong_token_but_not_a_missing_one() {
    assert_eq!(call(&app(), "GET", "/maybe", &[]).await.body, "nobody");
    let reply = get("/maybe", "Bearer wrong").await;
    assert_eq!(reply.refusal(), (401, "TOKEN_INVALID".into()));
    assert_eq!(reply.header("www-authenticate"), "Bearer");
}

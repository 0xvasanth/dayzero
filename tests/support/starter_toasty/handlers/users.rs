//! Signing up, and finding out who is calling, as in the starter.

use dayzero::openapi::api;
use dayzero::prelude::*;
use dayzero::server::routes::Created;
use dayzero::toasty::Db;
use serde_json::json;

use super::super::db::service;
use crate::schema::users::{NewUser, SignedUp};

/// Sign up, and get the token that every other request needs.
///
/// It is shown only this once.
#[api(operation_id = "signUp", example = json!({ "name": "Ann" }))]
pub async fn sign_up(
    mut db: Db,
    ValidJson(new): ValidJson<NewUser>,
) -> Result<Created<Json<SignedUp>>> {
    let user = service::users::create(&mut db, new.name).await?;
    Ok(Created(Json(user.into())))
}

/// Sign up with the form of a web page.
///
/// It takes and answers the same as signing up with JSON.
#[api(operation_id = "signUpWithForm")]
pub async fn sign_up_with_form(
    mut db: Db,
    ValidForm(new): ValidForm<NewUser>,
) -> Result<Created<Json<SignedUp>>> {
    let user = service::users::create(&mut db, new.name).await?;
    Ok(Created(Json(user.into())))
}

pub async fn who_is_calling(mut db: Db, token: Token) -> Result<Option<Caller>> {
    let Token(Some(token)) = token else {
        return Ok(None);
    };
    let user = service::users::find_by_token(&mut db, token).await?;
    Ok(user.map(|user| Caller::new(user.id.to_string()).permissions(["notes:write"])))
}

//! Signing up, and finding out who is calling, as in the starter.

use dayzero::openapi::{apply, doc_comments};
use dayzero::prelude::*;
use dayzero::toasty::Db;

use super::super::db::service;
use crate::schema::users::{NewUser, SignedUp};

/// Sign up, and get the token that every other request needs.
///
/// It is shown only this once.
#[apply(doc_comments)]
pub async fn sign_up(mut db: Db, ValidJson(new): ValidJson<NewUser>) -> Result<Json<SignedUp>> {
    let user = service::users::create(&mut db, new.name).await?;
    Ok(Json(user.into()))
}

pub async fn who_is_calling(mut db: Db, token: Token) -> Result<Option<Caller>> {
    let Token(Some(token)) = token else {
        return Ok(None);
    };
    let user = service::users::find_by_token(&mut db, token).await?;
    Ok(user.map(|user| Caller::new(user.id.to_string()).permissions(["notes:write"])))
}

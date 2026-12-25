//! The queries on users.

use dayzero::prelude::*;
use dayzero::sea_orm::{ActiveModelTrait, ColumnTrait, DbConn, EntityTrait, QueryFilter, Set};
use dayzero::types::random_id;

use crate::db::entities::user;

/// The smallest way to sign in: a new user gets a token that never ends.
pub async fn create(db: &DbConn, name: String) -> Result<user::Model> {
    let user = user::ActiveModel {
        name: Set(name),
        token: Set(random_id()),
        ..Default::default()
    };
    Ok(user.insert(db).await?)
}

pub async fn find_by_token(db: &DbConn, token: String) -> Result<Option<user::Model>> {
    let has_token = user::Column::Token.eq(token);
    Ok(user::Entity::find().filter(has_token).one(db).await?)
}

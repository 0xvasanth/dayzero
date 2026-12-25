//! The queries on users.

use dayzero::prelude::*;
use dayzero::toasty::{self, Db};
use dayzero::types::random_id;

use super::super::entities::user::User;

pub async fn create(db: &mut Db, name: String) -> Result<User> {
    let token = random_id();
    let user = toasty::create!(User { name, token });
    Ok(user.exec(db).await?)
}

pub async fn find_by_token(db: &mut Db, token: String) -> Result<Option<User>> {
    Ok(User::filter_by_token(token).first().exec(db).await?)
}

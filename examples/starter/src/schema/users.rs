//! Users, as a caller sends and sees them.

use serde::{Deserialize, Serialize};

use crate::db::entities::user;

#[derive(Deserialize)]
pub struct NewUser {
    pub name: String,
}

/// The only answer that ever shows the token.
#[derive(Serialize)]
pub struct SignedUp {
    pub id: i64,
    pub token: String,
}

impl From<user::Model> for SignedUp {
    fn from(user: user::Model) -> Self {
        Self {
            id: user.id,
            token: user.token,
        }
    }
}

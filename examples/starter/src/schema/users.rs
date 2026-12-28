//! Users, as a caller sends and sees them.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use validator::Validate;

use crate::db::entities::user;

#[derive(Deserialize, JsonSchema, Validate)]
pub struct NewUser {
    #[validate(length(min = 1, max = 100))]
    pub name: String,
}

/// The only answer that ever shows the token.
#[derive(Serialize, JsonSchema)]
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

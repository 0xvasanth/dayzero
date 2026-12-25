//! The table `users`.

use dayzero::toasty;

#[derive(Debug, toasty::Model)]
#[table = "users"]
pub struct User {
    #[key]
    #[auto]
    pub id: i64,
    pub name: String,
    #[unique]
    pub token: String,
}

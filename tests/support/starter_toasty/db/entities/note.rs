//! The table `notes`.

use dayzero::toasty;

#[derive(Debug, toasty::Model)]
#[table = "notes"]
pub struct Note {
    #[key]
    #[auto]
    pub id: i64,
    pub title: String,
}

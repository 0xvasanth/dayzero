//! `src/main.rs` of the example in the README.

use crate::library as notes;

fn main() -> dayzero::Result<()> {
    notes::app().run()
}

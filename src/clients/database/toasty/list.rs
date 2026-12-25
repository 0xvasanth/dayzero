//! The files of Toasty's tool and the steps in Rust, in one list.

use ::toasty::migration::MigrationSet;
use sha2::{Digest, Sha256};

use crate::clients::database::DatabaseError;
use crate::clients::database::toasty::step::Step;

/// The migrations of an app on Toasty: the files that its tool writes, and steps in Rust between
/// them.
///
/// An app without steps passes `toasty::embed_migrations!()` alone. A step names the file that it
/// comes after:
///
/// ```no_run
/// use dayzero::database::toasty::{MigrationList, Step};
/// use dayzero::{sea_query::{Expr, Query}, toasty};
///
/// pub fn migrations() -> MigrationList {
///     // In an app: `toasty::embed_migrations!()`.
/// #   let files = toasty::migration::MigrationSet::default();
/// #   #[cfg(any())]
///     let files = toasty::embed_migrations!();
///     MigrationList::new(files)
///         .after("0001_add_target.sql", "move_value_to_target", move_value())
/// }
///
/// fn move_value() -> Step {
///     Step::new().run(Query::update().table("actions").value("target", Expr::col("value")))
/// }
/// ```
///
/// Everything runs once and in the order of the list, on a new database as well as on one that
/// is some releases behind. Steps after the same file run in the order in which they are added.
///
/// The database remembers a file by the id that the tool gave it, and a step by its name. So a
/// name cannot change once the step has run somewhere, and a new step belongs after the newest
/// file: a database that has the newer files already runs it last.
#[derive(Debug, Clone)]
pub struct MigrationList {
    entries: Vec<Entry>,
    mistakes: Vec<String>,
}

/// One file or one step.
#[derive(Debug, Clone)]
pub(super) struct Entry {
    pub(super) id: u64,
    pub(super) name: String,
    pub(super) text: String,
    is_step: bool,
}

impl MigrationList {
    /// The files of Toasty's tool, from `toasty::embed_migrations!()`.
    pub fn new(files: MigrationSet) -> Self {
        let entries = files.migrations().iter().map(|file| Entry {
            id: file.id(),
            name: file.name().to_owned(),
            text: file.sql().to_owned(),
            is_step: false,
        });
        Self {
            entries: entries.collect(),
            mistakes: Vec::new(),
        }
    }

    /// Add a step in Rust after `file`, such as `0001_add_target.sql`.
    ///
    /// A name that is not in the list or that is there twice stops the start of the app.
    #[must_use]
    pub fn after(mut self, file: &str, name: &str, step: Step) -> Self {
        let Some(at) = self
            .entries
            .iter()
            .position(|e| !e.is_step && e.name == file)
        else {
            self.mistakes.push(format!(
                "`{name}` comes after the file `{file}`, which is not there"
            ));
            return self;
        };
        if self.entries.iter().any(|entry| entry.name == name) {
            self.mistakes
                .push(format!("the name `{name}` is there twice"));
            return self;
        }
        let Some(text) = step.text() else {
            self.mistakes
                .push(format!("the step `{name}` changes nothing"));
            return self;
        };
        let earlier_steps = self.entries[at + 1..]
            .iter()
            .take_while(|e| e.is_step)
            .count();
        let entry = Entry {
            id: id_of(name),
            name: name.to_owned(),
            text,
            is_step: true,
        };
        self.entries.insert(at + 1 + earlier_steps, entry);
        self
    }

    /// All entries in order, if the list has no mistake.
    pub(super) fn entries(&self) -> Result<&[Entry], DatabaseError> {
        if self.mistakes.is_empty() {
            Ok(&self.entries)
        } else {
            Err(DatabaseError::MigrationList(self.mistakes.join("; ")))
        }
    }
}

/// The id of a step. Toasty's tool picks a random number for each file, so the two do not meet.
fn id_of(name: &str) -> u64 {
    let hash = Sha256::digest(name.as_bytes());
    hash.iter()
        .take(8)
        .fold(0, |id, byte| id << 8 | u64::from(*byte))
}

#[cfg(test)]
mod tests {
    use ::toasty::migration::MigrationFile;
    use sea_query::Table;

    use super::*;

    const FILES: MigrationSet = MigrationSet::new(&[
        MigrationFile::new(7, "0000_init.sql", "CREATE TABLE a (id INT)"),
        MigrationFile::new(3, "0001_next.sql", "ALTER TABLE a ADD b INT"),
    ]);

    fn step(table: &'static str) -> Step {
        Step::new().run(Table::drop().table(table))
    }

    #[test]
    fn steps_stand_after_their_file_in_the_order_they_were_added() {
        let list = MigrationList::new(FILES)
            .after("0001_next.sql", "last", step("x"))
            .after("0000_init.sql", "first", step("x"))
            .after("0000_init.sql", "second", step("x"));
        let entries = list.entries().unwrap();
        let names: Vec<_> = entries.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(
            names,
            ["0000_init.sql", "first", "second", "0001_next.sql", "last"]
        );
        assert_eq!(entries[0].id, 7, "a file keeps the id that databases know");
    }

    #[test]
    fn the_id_of_a_step_never_changes() {
        // Databases remember it, so another value here would run old steps again.
        assert_eq!(id_of("move_value"), 0xa58d_b2e0_8832_8cfe);
    }

    #[test]
    fn every_mistake_is_reported() {
        let list = MigrationList::new(FILES)
            .after("0009_gone.sql", "lost", step("x"))
            .after("0000_init.sql", "twice", step("x"))
            .after("0001_next.sql", "twice", step("x"))
            .after("0001_next.sql", "0000_init.sql", step("x"))
            .after("0001_next.sql", "empty", Step::new());
        let error = list.entries().unwrap_err().to_string();
        for part in [
            "`0009_gone.sql`",
            "`twice` is",
            "`0000_init.sql` is",
            "`empty` changes",
        ] {
            assert!(error.contains(part), "{part}: {error}");
        }
    }
}

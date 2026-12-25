//! The first word after the program's name, which picks what one copy of the app does.

use crate::{Error, Result};

/// What one copy of the app does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Command {
    /// Everything in one process, for small apps.
    Everything,
    /// Takes requests.
    Serve,
    /// Runs the jobs.
    Work,
    /// Runs the migrations and exits.
    Migrate,
    /// Tests the settings, the connections and the routes, and exits.
    Check,
    /// Sends the failed jobs of this name back to run again, and exits.
    Retry(String),
    /// Prints the commands.
    Help,
}

const COMMANDS: [(&str, Command, &str); 4] = [
    ("serve", Command::Serve, "take requests"),
    ("work", Command::Work, "run the jobs"),
    (
        "migrate",
        Command::Migrate,
        "run the database migrations, and exit",
    ),
    (
        "check",
        Command::Check,
        "test the settings, the connections and the routes, and exit",
    ),
];

const RETRY: &str = "retry";

impl Command {
    /// Read it from the words after the program's name.
    pub fn read(words: impl IntoIterator<Item = String>) -> Result<Self> {
        let words: Vec<_> = words.into_iter().collect();
        match words.as_slice() {
            [] => Ok(Self::Everything),
            [retry, job] if retry == RETRY => Ok(Self::Retry(job.clone())),
            [retry] if retry == RETRY => {
                let missing = "`retry` needs the name of a job";
                Err(Error::start(format!("{missing}\n{}", list())))
            }
            [help] if ["help", "--help", "-h"].contains(&help.as_str()) => Ok(Self::Help),
            [word] => {
                let known = COMMANDS.iter().find(|(name, ..)| name == word);
                let unknown = || Error::start(format!("there is no command `{word}`\n{}", list()));
                known
                    .map(|(_, command, _)| command.clone())
                    .ok_or_else(unknown)
            }
            _ => Err(Error::start(format!("expected one command\n{}", list()))),
        }
    }

    pub fn takes_requests(&self) -> bool {
        matches!(self, Self::Everything | Self::Serve)
    }

    pub fn runs_jobs(&self) -> bool {
        matches!(self, Self::Everything | Self::Work)
    }

    /// Whether this copy goes on until it is told to stop, instead of doing one thing.
    pub fn stays(&self) -> bool {
        self.takes_requests() || self.runs_jobs()
    }
}

/// The commands, one line each.
pub(super) fn list() -> String {
    let mut text = "Without a command, the app does everything in one process.\n".to_owned();
    for (name, _, what) in COMMANDS {
        text.push_str(&format!("  {name:<12} {what}\n"));
    }
    let retry = format!("{RETRY} <job>");
    text + &format!("  {retry:<12} send the failed jobs of this name back to run again, and exit\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(words: &[&str]) -> Result<Command> {
        Command::read(words.iter().map(|word| (*word).to_owned()))
    }

    #[test]
    fn no_word_is_everything_and_each_command_has_its_word() {
        assert_eq!(read(&[]).unwrap(), Command::Everything);
        assert_eq!(read(&["serve"]).unwrap(), Command::Serve);
        assert_eq!(read(&["work"]).unwrap(), Command::Work);
        assert_eq!(read(&["migrate"]).unwrap(), Command::Migrate);
        assert_eq!(read(&["check"]).unwrap(), Command::Check);
        assert_eq!(read(&["--help"]).unwrap(), Command::Help);
        let retry = read(&["retry", "make-preview"]).unwrap();
        assert_eq!(retry, Command::Retry("make-preview".into()));
        for name in ["serve", "work", "migrate", "check", "retry <job>"] {
            assert!(list().contains(name), "{}", list());
        }
    }

    /// Starting everything after a typing mistake would run jobs where nobody expects it.
    #[test]
    fn a_misspelt_command_starts_nothing_and_lists_the_right_ones() {
        let error = read(&["server"]).unwrap_err().to_string();
        assert!(error.contains("no command `server`"), "{error}");
        assert!(error.contains("migrate"), "{error}");
        assert!(read(&["serve", "work"]).is_err());
        let error = read(&["retry"]).unwrap_err().to_string();
        assert!(error.contains("needs the name of a job"), "{error}");
    }
}

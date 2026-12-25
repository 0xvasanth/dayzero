//! Collecting mistakes, each only once.

use crate::config::loader::error::Mistake;
use crate::config::loader::names::Path;

/// The mistakes found so far.
#[derive(Default)]
pub(crate) struct Report {
    pub(crate) mistakes: Vec<Mistake>,
    /// The settings that a mistake is already about.
    pub(crate) places: Vec<Path>,
    /// Whether a source could not be read. What looks missing may then stand there.
    pub(crate) incomplete: bool,
}

impl Report {
    /// Adds a mistake about the setting at `path`.
    pub(crate) fn add(&mut self, path: Path, mistake: Mistake) {
        self.places.push(path);
        self.mistakes.push(mistake);
    }

    /// Whether something was already said about `path`, a section around it or a setting in it.
    pub(crate) fn covers(&self, path: &[String]) -> bool {
        self.places
            .iter()
            .any(|place| place.starts_with(path) || path.starts_with(place))
    }
}

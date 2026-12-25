//! The jobs that run in the background, one file for each.

pub mod preview;

use dayzero::prelude::*;

/// Which function runs which job.
pub fn all() -> Jobs {
    Jobs::new().on(preview::PREVIEW, preview::make_preview)
}

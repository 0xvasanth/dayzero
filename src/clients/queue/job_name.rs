//! The name of a job, with the type of its content.

use std::{fmt, marker::PhantomData};

/// The longest name. SQS allows 80 characters for `{key_prefix}-{name}-dlq`.
const MAX_LENGTH: usize = 60;

/// The name of a job, together with the type of its content.
///
/// Declare it once and use it both to send the job and to run it. Then a misspelt name or the
/// wrong content does not compile.
///
/// ```
/// use dayzero::queue::JobName;
///
/// const PREVIEW: JobName<i64> = JobName::new("make-preview");
/// ```
///
/// Jobs that wait are found by their name. After a rename, the old ones wait until something
/// runs them under the old name.
pub struct JobName<T> {
    name: &'static str,
    content: PhantomData<fn(T)>,
}

impl<T> JobName<T> {
    /// A name of 1 to 60 lower-case letters, digits and `-`, starting with a letter. It cannot
    /// end in `-dlq`, which SQS queues for failed jobs do.
    ///
    /// # Panics
    ///
    /// With any other name. In a `const`, as above, it then does not compile:
    ///
    /// ```compile_fail
    /// # use dayzero::queue::JobName;
    /// const PREVIEW: JobName<i64> = JobName::new("Make preview");
    /// ```
    pub const fn new(name: &'static str) -> Self {
        assert!(
            is_valid(name.as_bytes()),
            "a job's name has 1 to 60 lower-case letters, digits and `-`, starts with a letter \
             and does not end in `-dlq`"
        );
        Self {
            name,
            content: PhantomData,
        }
    }

    /// The name as text.
    pub const fn as_str(self) -> &'static str {
        self.name
    }
}

// Written by hand, because a derive would ask the same of `T`.
impl<T> Clone for JobName<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for JobName<T> {}

impl<T> fmt::Debug for JobName<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "JobName({:?})", self.name)
    }
}

const fn is_valid(name: &[u8]) -> bool {
    if name.is_empty() || name.len() > MAX_LENGTH || !name[0].is_ascii_lowercase() {
        return false;
    }
    let mut at = 0;
    while at < name.len() {
        if !matches!(name[at], b'a'..=b'z' | b'0'..=b'9' | b'-') {
            return false;
        }
        at += 1;
    }
    !matches!(name, [.., b'-', b'd', b'l', b'q'])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_that_some_provider_cannot_keep_apart_are_refused() {
        let longest = "a".repeat(MAX_LENGTH);
        for good in ["a", "make-preview", "v2", "dlq", "my-dlq-report", &longest] {
            assert!(is_valid(good.as_bytes()), "{good} was refused");
        }
        let too_long = "a".repeat(MAX_LENGTH + 1);
        for bad in [
            "", "-a", "2fa", "Preview", "a b", "a_b", "a.b", "a:b", "a{b", "\u{e4}", "a-dlq",
            &too_long,
        ] {
            assert!(!is_valid(bad.as_bytes()), "{bad} was accepted");
        }
    }
}

//! Whether a sign-in is recent enough for a client that asked for one with `max_age`.

use crate::auth::jwt::unix_now;

/// How long a sign-in counts for the login that it was made for, in seconds. The user may still
/// have to agree, which takes longer than a short `max_age` allows.
const TIME_TO_AGREE_SECS: u64 = 10 * 60;

/// Whether the user need not sign in again. All times are in seconds since 1970.
///
/// A client that sets `max_age` wants users with an older sign-in to do it again (OpenID Connect
/// Core, 3.1.2.1). Whoever did so since the login `began` has done all that can be asked for.
pub(super) fn is_recent(signed_in: u64, began: u64, max_age: u64) -> bool {
    let allowed = match signed_in >= began {
        true => max_age.max(TIME_TO_AGREE_SECS),
        false => max_age,
    };
    unix_now().saturating_sub(signed_in) <= allowed
}

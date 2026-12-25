//! Reading an `Authorization` header.

/// The token in an `Authorization` header value such as `Bearer abc`.
///
/// `None` if the scheme is another one or the token is empty or has characters no
/// bearer token may have. The scheme's case does not matter.
///
/// ```
/// use dayzero::auth::bearer_token;
///
/// assert_eq!(bearer_token("Bearer abc.def"), Some("abc.def"));
/// assert_eq!(bearer_token("Basic dXNlcg=="), None);
/// ```
pub fn bearer_token(header: &str) -> Option<&str> {
    let token = after_bearer(header)?;
    let body = token.trim_end_matches('=');
    let valid = !body.is_empty()
        && body
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~+/".contains(&b));
    valid.then_some(token)
}

/// What stands after `Bearer`, whether or not it can be a token. So whoever checks it can say that
/// it is not valid, instead of taking the caller for one without a token.
pub(crate) fn after_bearer(header: &str) -> Option<&str> {
    let (scheme, token) = header.trim().split_once(' ')?;
    let token = token.trim_start_matches(' ');
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()).then_some(token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bearer_tokens_are_read_strictly() {
        assert_eq!(bearer_token("Bearer abc"), Some("abc"));
        assert_eq!(bearer_token("bearer  a-b._~+/c=="), Some("a-b._~+/c=="));
        for header in [
            "",
            "Bearer",
            "Bearer ",
            "Bearer ==",
            "abc",
            "Basic abc",
            "Bearerabc",
            "Bearer a b",
            "Bearer a,b",
            "Bearer a=b",
            "Bearer é",
        ] {
            assert_eq!(bearer_token(header), None, "{header:?}");
        }
    }

    #[test]
    fn what_cannot_be_a_token_is_still_what_the_caller_showed() {
        for (header, shown) in [
            ("Bearer a b", Some("a b")),
            ("bearer  a,b ", Some("a,b")),
            ("Bearer ", None),
            ("Basic abc", None),
        ] {
            assert_eq!(after_bearer(header), shown, "{header:?}");
        }
    }
}

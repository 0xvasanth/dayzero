//! The cookies of a request.

use std::fmt;

use http::{HeaderMap, header};

use crate::Result;
use crate::clients::Clients;
use crate::server::routes::{Argument, Request};

/// The cookies that the caller sent.
///
/// ```
/// use dayzero::server::routes::Cookies;
///
/// async fn theme(cookies: Cookies) -> String {
///     cookies.get("theme").unwrap_or("light").to_owned()
/// }
/// ```
///
/// A value is as it arrived. The caller can change it, so check what it says.
#[derive(Clone, Default)]
pub struct Cookies(HeaderMap);

impl Cookies {
    /// The value of the cookie `name`. If it was sent more than once, the first one, which is
    /// the one that belongs most closely to the address.
    pub fn get(&self, name: &str) -> Option<&str> {
        let mut pairs = self.pairs();
        pairs.find_map(|(known, value)| (known == name).then_some(value))
    }

    fn pairs(&self) -> impl Iterator<Item = (&str, &str)> {
        let lines = self.0.get_all(header::COOKIE).into_iter();
        lines
            .flat_map(|line| line.as_bytes().split(|byte| *byte == b';'))
            // One by one, so that a cookie of somebody else that is not text hides only itself.
            .filter_map(|pair| str::from_utf8(pair).ok()?.split_once('='))
            .map(|(name, value)| (name.trim(), value.trim()))
    }
}

impl Argument<Request> for Cookies {
    async fn take(request: &mut Request, _: &Clients) -> Result<Self> {
        let mut cookies = HeaderMap::new();
        for line in request.headers().get_all(header::COOKIE) {
            cookies.append(header::COOKIE, line.clone());
        }
        Ok(Self(cookies))
    }
}

/// Only the names. A value can be the key to somebody's account.
impl fmt::Debug for Cookies {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names = self.pairs().map(|(name, _)| name);
        f.debug_list().entries(names).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cookie_is_found_by_its_whole_name_in_any_line() {
        let mut headers = HeaderMap::new();
        for line in ["id=1; session=a=b==", "theme = dark;id=2;broken"] {
            headers.append(header::COOKIE, line.parse().unwrap());
        }
        let cookies = Cookies(headers);
        assert_eq!(cookies.get("session"), Some("a=b=="));
        assert_eq!(cookies.get("theme"), Some("dark"));
        assert_eq!(cookies.get("id"), Some("1"));
        for missing in ["sess", "ession", "broken", "ID", ""] {
            assert_eq!(cookies.get(missing), None, "{missing}");
        }
        assert_eq!(
            format!("{cookies:?}"),
            r#"["id", "session", "theme", "id"]"#
        );
    }

    #[test]
    fn a_cookie_of_somebody_else_that_is_not_text_hides_only_itself() {
        let mut headers = HeaderMap::new();
        // The name of a city in UTF-8 and in Latin-1, as a script of the page may set it.
        let line = b"city=K\xC3\xB6ln; old=K\xF6ln; session=ann";
        let line = http::HeaderValue::from_bytes(line).unwrap();
        headers.append(header::COOKIE, line);
        let cookies = Cookies(headers);
        assert_eq!(cookies.get("session"), Some("ann"));
        assert_eq!(cookies.get("city"), Some("K\u{f6}ln"));
        assert_eq!(cookies.get("old"), None);
    }
}

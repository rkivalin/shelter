//! The cookies that the registry gives a browser.

use std::time::Duration;

use axum::http::header::{COOKIE, InvalidHeaderValue};
use axum::http::{HeaderMap, HeaderValue};
use url::Url;

/// How the registry names and sends its cookies. None of them is shown to
/// scripts or sent along with a request that another site makes, except
/// when that site sends the browser to the registry.
///
/// Where the registry is reached over https, a cookie is sent over
/// nothing else and belongs to the host of the registry alone, which the
/// `__Host-` in its name makes the browser enforce. Over http, as in
/// development, it has neither property.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cookies {
    secure: bool,
}

impl Cookies {
    /// The cookies of the registry that browsers reach at `external_url`.
    pub fn new(external_url: &Url) -> Self {
        Self {
            secure: external_url.scheme() == "https",
        }
    }

    /// The name of the cookie that carries the id of a session.
    pub fn session(self) -> &'static str {
        match self.secure {
            true => "__Host-shelter-session",
            false => "shelter-session",
        }
    }

    /// The name of the cookie that keeps a sign-in while the browser is
    /// at the OIDC provider.
    pub fn sign_in(self) -> &'static str {
        match self.secure {
            true => "__Host-shelter-sign-in",
            false => "shelter-sign-in",
        }
    }

    /// The `Set-Cookie` header that gives a browser the cookie `name`
    /// with `value` for `max_age`. The value has to be of characters
    /// that need no quoting, as those of base64url are.
    pub fn set(
        self,
        name: &str,
        value: &str,
        max_age: Duration,
    ) -> Result<HeaderValue, InvalidHeaderValue> {
        let secure = match self.secure {
            true => "; Secure",
            false => "",
        };
        let max_age = max_age.as_secs();
        HeaderValue::try_from(format!(
            "{name}={value}; Path=/; Max-Age={max_age}; HttpOnly; SameSite=Lax{secure}"
        ))
    }

    /// The `Set-Cookie` header that takes the cookie `name` from a
    /// browser.
    pub fn clear(self, name: &str) -> Result<HeaderValue, InvalidHeaderValue> {
        self.set(name, "", Duration::ZERO)
    }
}

/// The value of the cookie `name` among the `headers` of a request.
pub fn read<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let cookies = headers.get_all(COOKIE).into_iter();
    cookies
        .filter_map(|header| header.to_str().ok())
        .flat_map(|header| header.split(';'))
        .filter_map(|cookie| cookie.trim().split_once('='))
        .find_map(|(known, value)| (known == name).then_some(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cookies(url: &str) -> Cookies {
        Cookies::new(&Url::parse(url).unwrap())
    }

    #[test]
    fn ties_a_cookie_to_the_host_of_an_https_registry() {
        let cookies = cookies("https://registry.example.com");
        assert_eq!(cookies.session(), "__Host-shelter-session");
        assert_eq!(cookies.sign_in(), "__Host-shelter-sign-in");
        let week = Duration::from_secs(7 * 24 * 60 * 60);
        assert_eq!(
            cookies.set(cookies.session(), "abc", week).unwrap(),
            "__Host-shelter-session=abc; Path=/; Max-Age=604800; HttpOnly; SameSite=Lax; Secure"
        );
        assert_eq!(
            cookies.clear(cookies.session()).unwrap(),
            "__Host-shelter-session=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax; Secure"
        );
    }

    #[test]
    fn sends_a_cookie_of_an_http_registry_as_it_can() {
        let cookies = cookies("http://127.0.0.1:5000");
        assert_eq!(cookies.session(), "shelter-session");
        assert_eq!(cookies.sign_in(), "shelter-sign-in");
        assert_eq!(
            cookies
                .set(cookies.session(), "abc", Duration::from_secs(60))
                .unwrap(),
            "shelter-session=abc; Path=/; Max-Age=60; HttpOnly; SameSite=Lax"
        );
        assert!(
            cookies
                .set(cookies.session(), "a\nb", Duration::ZERO)
                .is_err()
        );
    }

    #[test]
    fn reads_a_cookie_of_a_request() {
        let mut headers = HeaderMap::new();
        assert_eq!(read(&headers, "session"), None);
        headers.append(COOKIE, HeaderValue::from_static("theme=dark; session=abc"));
        headers.append(COOKIE, HeaderValue::from_static("other=a=b;empty="));
        assert_eq!(read(&headers, "session"), Some("abc"));
        assert_eq!(read(&headers, "theme"), Some("dark"));
        assert_eq!(read(&headers, "other"), Some("a=b"));
        assert_eq!(read(&headers, "empty"), Some(""));
        assert_eq!(read(&headers, "ession"), None);
        assert_eq!(read(&headers, "Session"), None);
    }
}

//! The credentials that a principal logs in with: its name with one of
//! its access tokens or, for a managed principal, with its password.

use anyhow::Result;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use sqlx::PgPool;

use super::Principal;
use super::managed::Principals;
use super::tokens::{self, AccessToken};

/// The user name and the password of Basic credentials, the value of an
/// `Authorization` header.
pub fn basic(authorization: &str) -> Option<(String, String)> {
    let (scheme, credentials) = authorization.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("basic") {
        return None;
    }
    let credentials = STANDARD.decode(credentials.trim()).ok()?;
    let credentials = String::from_utf8(credentials).ok()?;
    let (user, password) = credentials.split_once(':')?;
    Some((user.to_owned(), password.to_owned()))
}

/// The principal named `user` whose access token `password` is, or the
/// managed principal whose password it is, unless the principal is
/// disabled. A password of the form of an access token is taken for one.
pub async fn principal(
    db: &PgPool,
    managed: &Principals,
    user: &str,
    password: &str,
) -> Result<Option<Principal>> {
    match AccessToken::parse(password) {
        Some(token) => {
            let principal = tokens::principal(db, &token).await?;
            Ok(principal.filter(|principal| principal.name == user))
        }
        None => managed.principal(user, password).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_basic_credentials() {
        let encoded = |text: &str| STANDARD.encode(text);
        let read = |value: String| basic(&value);
        let pair = |user: &str, password: &str| Some((user.to_owned(), password.to_owned()));
        assert_eq!(
            read(format!("Basic {}", encoded("ci:secret"))),
            pair("ci", "secret")
        );
        assert_eq!(
            read(format!("basic  {} ", encoded("ci:a:b"))),
            pair("ci", "a:b")
        );
        assert_eq!(read(format!("Basic {}", encoded(":"))), pair("", ""));
        for value in [
            String::new(),
            "Basic".to_owned(),
            format!("Bearer {}", encoded("ci:secret")),
            format!("Basic {}", encoded("ci")),
            "Basic ci:secret".to_owned(),
            format!("Basic {}", STANDARD.encode([b'c', 0xff, b':'])),
        ] {
            assert_eq!(basic(&value), None, "{value}");
        }
    }
}

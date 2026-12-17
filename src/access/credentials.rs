//! The credentials that a principal logs in with: its name with one of
//! its access tokens or, for a managed principal, with its password.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use chrono::Utc;
use sqlx::PgPool;

use super::Principal;
use super::limits::{Exceeded, Limits};
use super::managed::Principals;
use super::tokens::{self, AccessToken, Uses};
use crate::source::Source;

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
///
/// Credentials that find nobody count against `source`, and a password
/// against `user` as well. Once either has reached a limit of `limits`,
/// the credentials aren't checked, and the error is the limit that was
/// [`Exceeded`]. A token that logs its principal in is noted in `uses` as
/// used.
pub async fn principal<E>(
    db: &PgPool,
    managed: &Principals,
    limits: &Limits,
    uses: &Uses,
    source: Source,
    user: &str,
    password: &str,
) -> Result<Option<Principal>, E>
where
    E: From<Exceeded> + From<anyhow::Error>,
{
    let Some(token) = AccessToken::parse(password) else {
        let _turn = limits.password_turn(source.0, user).await?;
        let principal = managed.principal(user, password).await?;
        if principal.is_none() {
            limits.failed(source.0, Some(user)).await;
        }
        return Ok(principal);
    };
    limits.check(source.0, None).await?;
    let found = tokens::principal(db, &token).await;
    match found.map_err(anyhow::Error::from)? {
        Some((token, principal)) if principal.name == user => {
            uses.note(token, Utc::now());
            Ok(Some(principal))
        }
        _ => {
            limits.failed(source.0, None).await;
            Ok(None)
        }
    }
}

/// The principal that access token `token` belongs to, for a request that
/// names nobody: see [`tokens::principal`].
///
/// A token that finds nobody counts against `source`. Once that has
/// reached a limit of `limits`, the token isn't looked up, and the error
/// is the limit that was [`Exceeded`]. A token that finds its principal
/// is noted in `uses` as used.
pub async fn token_principal<E>(
    db: &PgPool,
    limits: &Limits,
    uses: &Uses,
    source: Source,
    token: &AccessToken,
) -> Result<Option<Principal>, E>
where
    E: From<Exceeded> + From<anyhow::Error>,
{
    limits.check(source.0, None).await?;
    let found = tokens::principal(db, token).await;
    match found.map_err(anyhow::Error::from)? {
        Some((token, principal)) => {
            uses.note(token, Utc::now());
            Ok(Some(principal))
        }
        None => {
            limits.failed(source.0, None).await;
            Ok(None)
        }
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

//! Who sends a request to the JSON API.

use std::ops::Deref;

use anyhow::Context;
use axum::extract::FromRequestParts;
use axum::http::header::{AUTHORIZATION, SET_COOKIE, WWW_AUTHENTICATE};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode};

use super::{Error, cookies};
use crate::access::sessions::{self, SessionId};
use crate::access::tokens::AccessToken;
use crate::access::{Principal, credentials};
use crate::server::AppState;
use crate::source::Source;

/// The header that a request has to carry, with any value, when it
/// changes something and its sender is known by a cookie. A browser sends
/// its cookies along with what another site makes it request, but never
/// lets that site add a header of its own.
pub const CSRF_HEADER: HeaderName = HeaderName::from_static("x-shelter-csrf");

/// The principal that sent a request, as its row says it is now.
///
/// It is whoever the access token in `Authorization: Bearer` belongs to,
/// or whoever logs in with the Basic credentials of the request, which
/// are those the token service takes: a name with an access token or,
/// for a managed principal, with its password. A request without an
/// `Authorization` header is sent by whoever the session of its cookie
/// belongs to, and then one that isn't a `GET` or a `HEAD` needs the
/// [`CSRF_HEADER`], or it gets `403`.
///
/// A request without credentials, or with ones that the registry doesn't
/// take, gets `401`, and `429` once its source address has sent too many
/// access tokens or passwords that it doesn't take. A session that is
/// over counts towards no limit: a browser goes on sending its cookie.
#[derive(Debug)]
pub struct Caller(Principal);

impl Caller {
    /// Refuses the request unless the caller is a global admin.
    pub fn require_admin(&self) -> Result<(), Error> {
        match self.admin {
            true => Ok(()),
            false => Err(Error::forbidden("only a global admin may do this")),
        }
    }
}

impl Deref for Caller {
    type Target = Principal;

    fn deref(&self) -> &Principal {
        &self.0
    }
}

impl FromRequestParts<AppState> for Caller {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Error> {
        let principal = identify(parts, state).await?;
        principal.map(Self).ok_or_else(|| unauthorized(false))
    }
}

/// Whoever sends a request that a client without credentials may send
/// too: the principal that a [`Caller`] would be, or nobody.
///
/// A request with credentials or a session cookie is refused as one of a
/// [`Caller`] when they don't name a principal. One with neither comes
/// from nobody, counts towards the limit on the anonymous requests of its
/// source address, and gets `429` past it.
#[derive(Debug)]
pub struct Viewer(Option<Principal>);

impl Viewer {
    /// The principal that sent the request, or nothing for a client
    /// without credentials.
    pub fn principal(&self) -> Option<&Principal> {
        self.0.as_ref()
    }

    /// The id of the principal that sent the request, if one did.
    pub fn id(&self) -> Option<i64> {
        self.0.as_ref().map(|principal| principal.id)
    }

    /// Whether a global admin sent the request.
    pub fn admin(&self) -> bool {
        self.0.as_ref().is_some_and(|principal| principal.admin)
    }
}

impl FromRequestParts<AppState> for Viewer {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Error> {
        let principal = identify(parts, state).await?;
        if principal.is_none() {
            state.limits.anonymous(source(parts)?.0)?;
        }
        Ok(Self(principal))
    }
}

/// The principal that a request comes from, as its credentials or the
/// cookie of its session say, or nothing for a request with neither.
async fn identify(parts: &mut Parts, state: &AppState) -> Result<Option<Principal>, Error> {
    let AppState {
        db,
        managed,
        limits,
        token_uses,
        cookies,
        ..
    } = state;
    let Some(authorization) = parts.headers.get(AUTHORIZATION) else {
        let Some(id) = cookies::read(&parts.headers, cookies.session()) else {
            return Ok(None);
        };
        let principal = match SessionId::parse(id) {
            Some(id) => sessions::principal(db.pool(), &id).await?,
            None => None,
        };
        let Some(principal) = principal else {
            let challenge = HeaderValue::from_static(CHALLENGE);
            return Err(Error::new(
                StatusCode::UNAUTHORIZED,
                "the session is over: sign in again",
            )
            .with_header(WWW_AUTHENTICATE, challenge)
            .with_header(SET_COOKIE, cookies.clear(cookies.session())?));
        };
        require_csrf_header(&parts.method, &parts.headers)?;
        return Ok(Some(principal));
    };
    let authorization = authorization.to_str().unwrap_or_default();
    let source = source(parts)?;
    let principal = if let Some(token) = bearer(authorization) {
        credentials::token_principal::<Error>(db.pool(), limits, token_uses, source, &token).await?
    } else if let Some((user, password)) = credentials::basic(authorization) {
        let principal = credentials::principal::<Error>(
            db.pool(),
            managed,
            limits,
            token_uses,
            source,
            &user,
            &password,
        );
        principal.await?
    } else {
        None
    };
    principal.map(Some).ok_or_else(|| unauthorized(true))
}

fn source(parts: &Parts) -> Result<Source, Error> {
    let source = parts.extensions.get::<Source>().copied();
    Ok(source.context("the request has no source address")?)
}

/// Refuses a request that changes something and lacks the
/// [`CSRF_HEADER`]: for the requests that a cookie says who sends, and
/// for those that make a browser keep one.
pub fn require_csrf_header(method: &Method, headers: &HeaderMap) -> Result<(), Error> {
    let reads = matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS);
    match reads || headers.contains_key(CSRF_HEADER) {
        true => Ok(()),
        false => Err(Error::forbidden(
            "a request from a browser that changes something needs the X-Shelter-CSRF header",
        )),
    }
}

/// The access token of an `Authorization` header that carries one as a
/// bearer token.
fn bearer(authorization: &str) -> Option<AccessToken> {
    let (scheme, token) = authorization.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    AccessToken::parse(token.trim())
}

const CHALLENGE: &str = r#"Bearer realm="shelter""#;

/// The answer to a request without credentials, or with ones that were
/// `refused`. The challenge names no Basic credentials, which would have a
/// browser ask its user for some.
pub fn unauthorized(refused: bool) -> Error {
    let (challenge, message) = match refused {
        true => (
            r#"Bearer realm="shelter", error="invalid_token""#,
            "the credentials are wrong, have expired or belong to a disabled principal",
        ),
        false => (
            CHALLENGE,
            "the request needs an access token as a bearer token, or the cookie of a session",
        ),
    };
    Error::new(StatusCode::UNAUTHORIZED, message)
        .with_header(WWW_AUTHENTICATE, HeaderValue::from_static(challenge))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_a_request_that_changes_something_for_the_header() {
        let mut headers = HeaderMap::new();
        for method in [Method::GET, Method::HEAD, Method::OPTIONS] {
            require_csrf_header(&method, &headers).unwrap();
        }
        for method in [Method::POST, Method::PUT, Method::PATCH, Method::DELETE] {
            let error = require_csrf_header(&method, &headers).unwrap_err();
            assert_eq!(error.status(), StatusCode::FORBIDDEN, "{method}");
        }
        headers.insert("X-Shelter-CSRF", HeaderValue::from_static("1"));
        require_csrf_header(&Method::DELETE, &headers).unwrap();
    }

    #[test]
    fn reads_an_access_token_from_a_bearer_header() {
        let token = AccessToken::generate().unwrap();
        let secret = token.expose();
        for value in [format!("Bearer {secret}"), format!("bearer  {secret} ")] {
            assert_eq!(bearer(&value).as_ref(), Some(&token), "{value}");
        }
        for value in [
            String::new(),
            "Bearer".to_owned(),
            secret.to_owned(),
            format!("Basic {secret}"),
            format!("Bearer {}", &secret[..50]),
            "Bearer eyJhbGciOiJIUzI1NiJ9.e30.c2lnbmF0dXJl".to_owned(),
        ] {
            assert_eq!(bearer(&value), None, "{value}");
        }
    }
}

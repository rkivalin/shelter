//! Who sends a request to the JSON API.

use std::ops::Deref;

use anyhow::Context;
use axum::extract::FromRequestParts;
use axum::http::header::{AUTHORIZATION, WWW_AUTHENTICATE};
use axum::http::request::Parts;
use axum::http::{HeaderValue, StatusCode};

use super::Error;
use crate::access::tokens::AccessToken;
use crate::access::{Principal, credentials};
use crate::server::AppState;
use crate::source::Source;

/// The principal that sent a request, as its row says it is now.
///
/// It is whoever the access token in `Authorization: Bearer` belongs to,
/// or whoever logs in with the Basic credentials of the request, which
/// are those the token service takes: a name with an access token or,
/// for a managed principal, with its password. A request without
/// credentials, or with ones that the registry doesn't take, gets `401`,
/// and `429` once its source address has sent too many of those.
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
        let Some(authorization) = parts.headers.get(AUTHORIZATION) else {
            return Err(unauthorized(false));
        };
        let authorization = authorization.to_str().unwrap_or_default();
        let source = parts.extensions.get::<Source>().copied();
        let source = source.context("the request has no source address")?;
        let AppState {
            db,
            managed,
            limits,
            token_uses,
            ..
        } = state;
        let principal = if let Some(token) = bearer(authorization) {
            credentials::token_principal::<Error>(db, limits, token_uses, source, &token).await?
        } else if let Some((user, password)) = credentials::basic(authorization) {
            let principal = credentials::principal::<Error>(
                db, managed, limits, token_uses, source, &user, &password,
            );
            principal.await?
        } else {
            None
        };
        principal.map(Self).ok_or_else(|| unauthorized(true))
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

/// The answer to a request without credentials, or with ones that were
/// `refused`. The challenge names no Basic credentials, which would have a
/// browser ask its user for some.
fn unauthorized(refused: bool) -> Error {
    let (challenge, message) = match refused {
        true => (
            r#"Bearer realm="shelter", error="invalid_token""#,
            "the credentials are wrong, have expired or belong to a disabled principal",
        ),
        false => (
            r#"Bearer realm="shelter""#,
            "the request needs an access token as a bearer token",
        ),
    };
    Error::new(StatusCode::UNAUTHORIZED, message)
        .with_header(WWW_AUTHENTICATE, HeaderValue::from_static(challenge))
}

#[cfg(test)]
mod tests {
    use super::*;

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

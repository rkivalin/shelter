//! The token service of the Docker token authentication spec, at `/token`.
//!
//! A client asks for the scopes it needs, with the credentials of a
//! principal or with none, and gets a bearer token that allows what the
//! principal may do of that. Bad credentials are refused, never taken for
//! no credentials.

use std::time::SystemTime;

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{RawQuery, State};
use axum::http::header::{AUTHORIZATION, CACHE_CONTROL, WWW_AUTHENTICATE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::Serialize;
use url::form_urlencoded;

use crate::access::bearer::{Access, LIFETIME, Scope};
use crate::access::tokens::{self, AccessToken};
use crate::access::{self, Permission, Principal};
use crate::api::{Code, Error};
use crate::name::RepoName;
use crate::server::AppState;

/// The most resources a client may ask for in one request.
pub const MAX_SCOPES: usize = 100;

/// Builds the route of the token service: `GET /token` with Basic
/// credentials or none, and `POST /token` with an OAuth 2 form.
pub fn router() -> Router<AppState> {
    Router::new().route("/token", get(get_token).post(post_token))
}

#[derive(Serialize)]
struct Issued {
    token: String,
    access_token: String,
    expires_in: u64,
    issued_at: String,
}

async fn get_token(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Result<Response, Error> {
    let principal = match headers.get(AUTHORIZATION) {
        Some(authorization) => {
            let (user, password) = basic(authorization).ok_or_else(bad_credentials)?;
            Some(password_principal(&state, &user, &password).await?)
        }
        None => None,
    };
    let query = query.unwrap_or_default();
    let scopes = form_urlencoded::parse(query.as_bytes())
        .filter(|(name, _)| name == "scope")
        .map(|(_, scope)| scope.into_owned());
    issue(&state, principal.as_ref(), scopes).await
}

/// The OAuth 2 form that containerd and newer docker versions send. There
/// are no refresh tokens: `refresh_token` is an access token, which some
/// clients keep as an identity token.
async fn post_token(State(state): State<AppState>, body: Bytes) -> Result<Response, Error> {
    let mut grant_type = None;
    let mut username = None;
    let mut password = None;
    let mut refresh_token = None;
    let mut scopes = Vec::new();
    for (name, value) in form_urlencoded::parse(&body) {
        let value = value.into_owned();
        match &*name {
            "grant_type" => grant_type = Some(value),
            "username" => username = Some(value),
            "password" => password = Some(value),
            "refresh_token" => refresh_token = Some(value),
            "scope" => scopes.push(value),
            _ => {}
        }
    }
    let principal = match grant_type.as_deref() {
        Some("password") => {
            let (Some(username), Some(password)) = (username, password) else {
                return Err(bad_credentials());
            };
            password_principal(&state, &username, &password).await?
        }
        Some("refresh_token") => {
            let token = refresh_token.as_deref().and_then(AccessToken::parse);
            let token = token.ok_or_else(bad_credentials)?;
            let principal = tokens::principal(&state.db, &token).await?;
            principal.ok_or_else(bad_credentials)?
        }
        _ => {
            return Err(Error::new(
                Code::Unsupported,
                "the grant type is not password or refresh_token",
            )
            .with_status(StatusCode::BAD_REQUEST));
        }
    };
    issue(&state, Some(&principal), scopes).await
}

/// The user name and the password of Basic credentials.
fn basic(authorization: &HeaderValue) -> Option<(String, String)> {
    let (scheme, credentials) = authorization.to_str().ok()?.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("basic") {
        return None;
    }
    let credentials = STANDARD.decode(credentials.trim()).ok()?;
    let credentials = String::from_utf8(credentials).ok()?;
    let (user, password) = credentials.split_once(':')?;
    Some((user.to_owned(), password.to_owned()))
}

/// The principal named `user` whose access token `password` is, or the
/// managed principal whose password it is. A password of the form of an
/// access token is taken for one.
async fn password_principal(
    state: &AppState,
    user: &str,
    password: &str,
) -> Result<Principal, Error> {
    let principal = match AccessToken::parse(password) {
        Some(token) => tokens::principal(&state.db, &token)
            .await?
            .filter(|principal| principal.name == user),
        None => state.managed.principal(user, password).await?,
    };
    principal.ok_or_else(bad_credentials)
}

fn bad_credentials() -> Error {
    Error::new(Code::Unauthorized, "the user name or the password is wrong").with_header(
        WWW_AUTHENTICATE,
        HeaderValue::from_static(r#"Basic realm="shelter", charset="UTF-8""#),
    )
}

/// Issues a token for `principal`, or for an anonymous client, that allows
/// whatever of `scopes` it may do.
async fn issue(
    state: &AppState,
    principal: Option<&Principal>,
    scopes: impl IntoIterator<Item = String>,
) -> Result<Response, Error> {
    let mut requested: Vec<Scope> = Vec::new();
    for scope in scopes {
        for scope in scope.split(' ').filter_map(Scope::parse) {
            let same = |each: &&mut Scope| each.kind == scope.kind && each.name == scope.name;
            match requested.iter_mut().find(same) {
                Some(each) => {
                    each.merge(scope);
                }
                None => requested.push(scope),
            }
            if requested.len() > MAX_SCOPES {
                return Err(Error::new(
                    Code::Unsupported,
                    format!("a token covers at most {MAX_SCOPES} resources"),
                )
                .with_status(StatusCode::BAD_REQUEST));
            }
        }
    }

    let mut access = Vec::new();
    for scope in requested {
        let allowed = allowed_actions(state, principal, &scope).await?;
        let actions: Vec<String> = scope
            .actions
            .into_iter()
            .filter(|action| allowed.contains(&action.as_str()))
            .collect();
        if !actions.is_empty() {
            access.push(Access {
                kind: scope.kind,
                name: scope.name,
                actions,
            });
        }
    }

    let now = SystemTime::now();
    let subject = principal.map(|principal| principal.name.as_str());
    let token = state.signer.issue(subject, access, now)?;
    let issued = Issued {
        access_token: token.clone(),
        token,
        expires_in: LIFETIME.as_secs(),
        issued_at: humantime::format_rfc3339_seconds(now).to_string(),
    };
    Ok((
        [(CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(issued),
    )
        .into_response())
}

/// The actions on the resource of `scope` that `principal`, or an
/// anonymous client, may be given a token for.
async fn allowed_actions(
    state: &AppState,
    principal: Option<&Principal>,
    scope: &Scope,
) -> Result<Vec<&'static str>, Error> {
    match (scope.kind.as_str(), scope.name.as_str()) {
        ("registry", "catalog") => Ok(vec!["*"]),
        ("repository", name) => {
            let Some(repo) = RepoName::parse(name).filter(|_| name.len() <= state.max_name_len)
            else {
                return Ok(Vec::new());
            };
            let permissions = access::permissions(&state.db, principal, &repo).await?;
            let actions = [
                (Permission::Pull, "pull"),
                (Permission::Push, "push"),
                (Permission::Delete, "delete"),
                (Permission::Admin, "*"),
            ];
            Ok(actions
                .into_iter()
                .filter(|&(permission, _)| permissions.has(permission))
                .map(|(_, action)| action)
                .collect())
        }
        _ => Ok(Vec::new()),
    }
}

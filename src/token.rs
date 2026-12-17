//! The token service of the Docker token authentication spec, at `/token`.
//!
//! A client asks for the scopes it needs, with the credentials of a
//! principal or with none, and gets a bearer token that allows what the
//! principal may do of that. Bad credentials are refused, never taken for
//! no credentials.
//!
//! A source address that has sent too many bad credentials, or too many
//! requests without any, gets `429` until it has waited: see
//! [`Limits`](crate::access::limits::Limits).

use std::time::SystemTime;

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Extension, RawQuery, State};
use axum::http::header::{AUTHORIZATION, CACHE_CONTROL, WWW_AUTHENTICATE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde::Serialize;
use url::form_urlencoded;

use crate::access::bearer::{Access, LIFETIME, Scope};
use crate::access::tokens::AccessToken;
use crate::access::{self, Permission, Principal, credentials};
use crate::api::{Code, Error};
use crate::name::RepoName;
use crate::server::AppState;
use crate::source::Source;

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
    Extension(source): Extension<Source>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Result<Response, Error> {
    let principal = match headers.get(AUTHORIZATION) {
        Some(authorization) => {
            let credentials = authorization.to_str().ok().and_then(credentials::basic);
            let (user, password) = credentials.ok_or_else(bad_credentials)?;
            Some(password_principal(&state, source, &user, &password).await?)
        }
        None => {
            state.limits.anonymous(source.0)?;
            None
        }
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
async fn post_token(
    State(state): State<AppState>,
    Extension(source): Extension<Source>,
    body: Bytes,
) -> Result<Response, Error> {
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
            password_principal(&state, source, &username, &password).await?
        }
        Some("refresh_token") => {
            let token = refresh_token.as_deref().and_then(AccessToken::parse);
            let token = token.ok_or_else(bad_credentials)?;
            let AppState {
                db,
                limits,
                token_uses,
                ..
            } = &state;
            let principal = credentials::token_principal::<Error>(
                db.pool(),
                limits,
                token_uses,
                source,
                &token,
            );
            principal.await?.ok_or_else(bad_credentials)?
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

/// The principal that logs in from `source` as `user` with `password`: see
/// [`credentials::principal`].
async fn password_principal(
    state: &AppState,
    source: Source,
    user: &str,
    password: &str,
) -> Result<Principal, Error> {
    let AppState {
        db,
        managed,
        limits,
        token_uses,
        ..
    } = state;
    let principal = credentials::principal::<Error>(
        db.pool(),
        managed,
        limits,
        token_uses,
        source,
        user,
        password,
    );
    principal.await?.ok_or_else(bad_credentials)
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
            let permissions = access::permissions(state.db.pool(), principal, &repo).await?;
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

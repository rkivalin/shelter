//! Signing in to the UI and out of it: `/auth`.
//!
//! A sign-in gives the browser a cookie with the id of a session, which
//! the JSON API then knows it by: see [`Caller`](super::Caller).
//!
//! - `GET /auth/methods` says how one signs in: `{"oidc": true}` where
//!   the registry has an OIDC provider. Credentials are always taken.
//! - `POST /auth/session` signs in with credentials: `{"token": "…"}`
//!   with an access token, or `{"name": "…", "password": "…"}` with what
//!   the token service takes, which is how a managed principal signs in.
//! - `GET /auth/session` says who signed in, as
//!   `{"principal": {…}}` with the principal as `/api/v1/principals/self`
//!   has it, and as `{"principal": null}` without a session. A session
//!   that is over is refused as the JSON API refuses it.
//! - `DELETE /auth/session` signs out.
//! - `GET /auth/oidc` sends the browser to the OIDC provider, which sends
//!   it back to `GET /auth/oidc/callback`, and that to the path that
//!   `return_to` named at the start, or to `/`. These two are for a
//!   person to follow, so what goes wrong there is told in plain text.

use std::time::{Duration, SystemTime};

use axum::extract::{Extension, RawQuery, State};
use axum::http::header::{LOCATION, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use tracing::warn;
use url::form_urlencoded;

use super::caller::{require_csrf_header, unauthorized};
use super::input::Input;
use super::{Error, Viewer, cookies, principals};
use crate::access::oidc::Pending;
use crate::access::sessions::{self, SessionId};
use crate::access::tokens::AccessToken;
use crate::access::users::{self, Refused};
use crate::access::{Principal, credentials};
use crate::server::AppState;
use crate::source::Source;

/// How long a user gets to sign in at the OIDC provider.
const SIGN_IN_TIME: Duration = Duration::from_secs(10 * 60);

/// The most characters of what the provider says went wrong that a user
/// is shown.
const MAX_REFUSAL_LEN: usize = 200;

/// Builds the routes under `/auth`.
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/methods", get(methods))
        .route("/session", get(session).post(sign_in).delete(sign_out))
        .route("/oidc", get(begin))
        .route("/oidc/callback", get(callback))
}

/// How one signs in, as a response has it.
#[derive(Serialize)]
struct Methods {
    oidc: bool,
}

async fn methods(State(state): State<AppState>) -> Json<Methods> {
    Json(Methods {
        oidc: state.oidc.is_some(),
    })
}

/// Who signed in, as `GET /auth/session` answers.
#[derive(Serialize)]
struct Session {
    principal: Option<principals::Principal>,
}

async fn session(State(state): State<AppState>, viewer: Viewer) -> Result<Json<Session>, Error> {
    let principal = match viewer.id() {
        Some(id) => principals::find(&state.db, id).await?,
        None => None,
    };
    Ok(Json(Session { principal }))
}

/// The body of a request that signs in with credentials: a token alone,
/// or a name with a password.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SignIn {
    token: Option<String>,
    name: Option<String>,
    password: Option<String>,
}

async fn sign_in(
    State(state): State<AppState>,
    Extension(source): Extension<Source>,
    headers: HeaderMap,
    Input(input): Input<SignIn>,
) -> Result<Response, Error> {
    require_csrf_header(&Method::POST, &headers)?;
    let AppState {
        db,
        managed,
        limits,
        token_uses,
        ..
    } = &state;
    let (principal, token) = match (input.token, input.name, input.password) {
        (Some(token), None, None) => {
            let token = AccessToken::parse(&token);
            let principal = match &token {
                Some(token) => {
                    let principal = credentials::token_principal::<Error>(
                        db, limits, token_uses, source, token,
                    );
                    principal.await?
                }
                None => None,
            };
            (principal, token)
        }
        (None, Some(name), Some(password)) => {
            let principal = credentials::principal::<Error>(
                db, managed, limits, token_uses, source, &name, &password,
            );
            (principal.await?, AccessToken::parse(&password))
        }
        _ => {
            return Err(Error::invalid(
                "the request needs a token alone, or a name with a password",
            ));
        }
    };
    let principal = principal.ok_or_else(|| unauthorized(true))?;
    let opened = open(&state, &headers, &principal, token.as_ref()).await?;
    let cookie = opened.ok_or_else(|| unauthorized(true))?;
    Ok((StatusCode::NO_CONTENT, [(SET_COOKIE, cookie)]).into_response())
}

async fn sign_out(State(state): State<AppState>, headers: HeaderMap) -> Result<Response, Error> {
    require_csrf_header(&Method::DELETE, &headers)?;
    let cookies = state.cookies;
    let id = cookies::read(&headers, cookies.session()).and_then(SessionId::parse);
    if let Some(id) = id {
        sessions::end(&state.db, &id).await?;
    }
    let cleared = cookies.clear(cookies.session())?;
    Ok((StatusCode::NO_CONTENT, [(SET_COOKIE, cleared)]).into_response())
}

/// Opens a session of `principal` and returns the cookie that gives it to
/// the browser: see [`sessions::open`]. The session that the browser had
/// until now, as the `headers` of its request say, ends.
async fn open(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    token: Option<&AccessToken>,
) -> Result<Option<HeaderValue>, Error> {
    let Some(session) = sessions::open(&state.db, principal.id, token).await? else {
        return Ok(None);
    };
    let cookies = state.cookies;
    let replaced = cookies::read(headers, cookies.session()).and_then(SessionId::parse);
    if let Some(replaced) = replaced {
        sessions::end(&state.db, &replaced).await?;
    }
    let cookie = cookies.set(cookies.session(), session.expose(), sessions::LIFETIME)?;
    Ok(Some(cookie))
}

/// What the browser keeps of a sign-in while it is at the provider.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Kept {
    #[serde(flatten)]
    pending: Pending,
    return_to: String,
}

impl Kept {
    fn encode(&self) -> serde_json::Result<String> {
        Ok(URL_SAFE_NO_PAD.encode(serde_json::to_vec(self)?))
    }

    fn decode(cookie: &str) -> Option<Self> {
        let json = URL_SAFE_NO_PAD.decode(cookie).ok()?;
        let kept: Self = serde_json::from_slice(&json).ok()?;
        is_local(&kept.return_to).then_some(kept)
    }
}

/// Whether `path` leads a browser to a page of the registry and nowhere
/// else: it is a path, and nothing that a browser reads as the beginning
/// of another host.
fn is_local(path: &str) -> bool {
    path.starts_with('/')
        && !path.starts_with("//")
        && !path.contains('\\')
        && !path.chars().any(char::is_control)
}

async fn begin(State(state): State<AppState>, RawQuery(query): RawQuery) -> Response {
    let started = start(&state, query.as_deref().unwrap_or_default()).await;
    started.unwrap_or_else(Error::into_page)
}

async fn start(state: &AppState, query: &str) -> Result<Response, Error> {
    let provider = state.oidc.as_ref().ok_or_else(no_provider)?;
    let return_to = form_urlencoded::parse(query.as_bytes())
        .find(|(name, _)| name == "return_to")
        .map(|(_, path)| path.into_owned())
        .filter(|path| is_local(path))
        .unwrap_or_else(|| "/".to_owned());
    let (url, pending) = provider.authorization().await.map_err(provider_failed)?;
    let kept = Kept { pending, return_to };
    let cookies = state.cookies;
    let cookie = cookies.set(cookies.sign_in(), &kept.encode()?, SIGN_IN_TIME)?;
    let location = HeaderValue::try_from(String::from(url))?;
    Ok((
        StatusCode::SEE_OTHER,
        [(LOCATION, location), (SET_COOKIE, cookie)],
    )
        .into_response())
}

async fn callback(
    State(state): State<AppState>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response {
    let finished = finish(&state, query.as_deref().unwrap_or_default(), &headers).await;
    let mut response = finished.unwrap_or_else(Error::into_page);
    let cookies = state.cookies;
    if let Ok(cleared) = cookies.clear(cookies.sign_in()) {
        response.headers_mut().append(SET_COOKIE, cleared);
    }
    response
}

async fn finish(state: &AppState, query: &str, headers: &HeaderMap) -> Result<Response, Error> {
    let provider = state.oidc.as_ref().ok_or_else(no_provider)?;
    let kept = cookies::read(headers, state.cookies.sign_in()).and_then(Kept::decode);
    let kept = kept.ok_or_else(|| {
        Error::invalid("this sign-in didn't begin in this browser, or it took too long: try again")
    })?;

    let mut code = None;
    let mut answered = None;
    let mut error = None;
    let mut description = None;
    for (name, value) in form_urlencoded::parse(query.as_bytes()) {
        let value = value.into_owned();
        match &*name {
            "code" => code = Some(value),
            "state" => answered = Some(value),
            "error" => error = Some(value),
            "error_description" => description = Some(value),
            _ => {}
        }
    }
    if answered.as_deref() != Some(&kept.pending.state) {
        return Err(Error::invalid(
            "the answer of the identity provider belongs to another sign-in: try again",
        ));
    }
    if let Some(error) = error {
        let refusal = match description {
            Some(description) => format!("{error}: {description}"),
            None => error,
        };
        let refusal = refusal.chars().filter(|c| !c.is_control());
        let refusal: String = refusal.take(MAX_REFUSAL_LEN).collect();
        return Err(Error::forbidden(format!(
            "the identity provider refused the sign-in: {refusal}"
        )));
    }
    let code =
        code.ok_or_else(|| Error::invalid("the identity provider sent no code to sign in with"))?;

    let identity = provider.identity(&kept.pending, &code, SystemTime::now());
    let identity = identity.await.map_err(provider_failed)?;
    let email = identity.email.ok_or_else(|| {
        Error::forbidden("the identity provider names no email address for this account")
    })?;
    let principal = users::sign_in(
        &state.db,
        &identity.subject,
        &email,
        identity.email_verified,
        provider.bootstrap_admin(),
    );
    let principal = principal.await?.map_err(refused)?;
    let opened = open(state, headers, &principal, None).await?;
    let cookie = opened.ok_or_else(|| refused(Refused::Disabled))?;
    let location = HeaderValue::try_from(kept.return_to)?;
    Ok((
        StatusCode::SEE_OTHER,
        [(LOCATION, location), (SET_COOKIE, cookie)],
    )
        .into_response())
}

fn no_provider() -> Error {
    Error::not_found("the registry has no OIDC provider to sign in with")
}

fn refused(refused: Refused) -> Error {
    let status = match refused {
        Refused::Disabled | Refused::NotAName => StatusCode::FORBIDDEN,
        Refused::NameTaken => StatusCode::CONFLICT,
    };
    Error::new(status, refused.message())
}

/// The answer to a sign-in that the provider kept from going on: it
/// can't be reached, or what it answered can't be used. The cause is
/// logged and kept from the browser.
fn provider_failed(cause: anyhow::Error) -> Error {
    warn!(
        cause = format!("{cause:#}"),
        "the OIDC provider didn't answer as it should"
    );
    Error::new(
        StatusCode::BAD_GATEWAY,
        "the identity provider can't be reached or didn't answer as it should: try again later",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn returns_a_browser_to_a_path_of_the_registry_only() {
        for path in ["/", "/repositories/library/app", "/a?b=c#d", "/a//b"] {
            assert!(is_local(path), "{path}");
        }
        for path in [
            "",
            "repositories",
            "//example.com",
            "/\\example.com",
            "/a\\b",
            "https://example.com/",
            "/\t/example.com",
            "/a\nb",
        ] {
            assert!(!is_local(path), "{path:?}");
        }
    }

    #[test]
    fn keeps_a_sign_in_in_a_cookie_value() {
        let kept = Kept {
            pending: Pending {
                state: "s".to_owned(),
                nonce: "n".to_owned(),
                verifier: "v".to_owned(),
            },
            return_to: "/tokens?new=1".to_owned(),
        };
        let cookie = kept.encode().unwrap();
        assert!(
            cookie
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'),
            "{cookie}"
        );
        assert_eq!(Kept::decode(&cookie), Some(kept));

        let elsewhere = r#"{"state":"s","nonce":"n","verifier":"v","return_to":"//example.com"}"#;
        for cookie in ["", "e30", "not base64", &URL_SAFE_NO_PAD.encode(elsewhere)] {
            assert_eq!(Kept::decode(cookie), None, "{cookie}");
        }
    }
}

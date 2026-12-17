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
//!   person to follow, so what goes wrong there sends the browser to the
//!   sign-in page of the UI instead, with a code for it in `error`: see
//!   [`Failure::code`].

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
use tracing::{error, info, warn};
use url::form_urlencoded;

use super::caller::{require_csrf_header, unauthorized};
use super::input::Input;
use super::{Error, Viewer, cookies, principals};
use crate::access::oidc::Pending;
use crate::access::sessions::{self, SessionId};
use crate::access::tokens::AccessToken;
use crate::access::users::{self, Refused};
use crate::access::{Principal, credentials};
use crate::db;
use crate::server::AppState;
use crate::source::Source;

/// How long a user gets to sign in at the OIDC provider.
const SIGN_IN_TIME: Duration = Duration::from_secs(10 * 60);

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
        Some(id) => principals::find(state.db.pool(), id).await?,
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
                        db.pool(),
                        limits,
                        token_uses,
                        source,
                        token,
                    );
                    principal.await?
                }
                None => None,
            };
            (principal, token)
        }
        (None, Some(name), Some(password)) => {
            let principal = credentials::principal::<Error>(
                db.pool(),
                managed,
                limits,
                token_uses,
                source,
                &name,
                &password,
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
        sessions::end(state.db.pool(), &id).await?;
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
) -> anyhow::Result<Option<HeaderValue>> {
    let Some(session) = sessions::open(state.db.pool(), principal.id, token).await? else {
        return Ok(None);
    };
    let cookies = state.cookies;
    let replaced = cookies::read(headers, cookies.session()).and_then(SessionId::parse);
    if let Some(replaced) = replaced {
        sessions::end(state.db.pool(), &replaced).await?;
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
    let query = query.unwrap_or_default();
    let return_to = form_urlencoded::parse(query.as_bytes())
        .find(|(name, _)| name == "return_to")
        .map(|(_, path)| path.into_owned())
        .filter(|path| is_local(path))
        .unwrap_or_else(|| "/".to_owned());
    let started = start(&state, &return_to).await;
    started.unwrap_or_else(|failure| failure.into_redirect(&return_to))
}

async fn start(state: &AppState, return_to: &str) -> Result<Response, Failure> {
    let provider = state.oidc.as_ref().ok_or(Failure::NoProvider)?;
    let authorization = provider.authorization().await;
    let (url, pending) = authorization.map_err(Failure::Provider)?;
    let return_to = return_to.to_owned();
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
    let cookies = state.cookies;
    let kept = cookies::read(&headers, cookies.sign_in()).and_then(Kept::decode);
    let query = query.as_deref().unwrap_or_default();
    let finished = finish(&state, query, &headers, kept.as_ref()).await;
    let mut response = finished.unwrap_or_else(|failure| {
        let return_to = kept.as_ref().map_or("/", |kept| &kept.return_to);
        failure.into_redirect(return_to)
    });
    if let Ok(cleared) = cookies.clear(cookies.sign_in()) {
        response.headers_mut().append(SET_COOKIE, cleared);
    }
    response
}

async fn finish(
    state: &AppState,
    query: &str,
    headers: &HeaderMap,
    kept: Option<&Kept>,
) -> Result<Response, Failure> {
    let provider = state.oidc.as_ref().ok_or(Failure::NoProvider)?;
    let kept = kept.ok_or(Failure::Expired)?;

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
        return Err(Failure::Mismatch);
    }
    if let Some(error) = error {
        return Err(Failure::Refused { error, description });
    }
    let code = code.ok_or_else(|| {
        Failure::Provider(anyhow::anyhow!("the provider sent no code to sign in with"))
    })?;

    let identity = provider.identity(&kept.pending, &code, SystemTime::now());
    let identity = identity.await.map_err(Failure::Provider)?;
    let email = identity.email.ok_or(Failure::NoEmail)?;
    let principal = users::sign_in(
        state.db.pool(),
        &identity.subject,
        &email,
        identity.email_verified,
        provider.bootstrap_admin(),
    );
    let principal = principal.await?.map_err(Failure::User)?;
    let opened = open(state, headers, &principal, None).await?;
    let cookie = opened.ok_or(Failure::User(Refused::Disabled))?;
    let location = HeaderValue::try_from(&kept.return_to)?;
    Ok((
        StatusCode::SEE_OTHER,
        [(LOCATION, location), (SET_COOKIE, cookie)],
    )
        .into_response())
}

/// What keeps a user from signing in through the OIDC provider.
///
/// A person meets it on the way to the provider or back from there, so
/// it sends the browser to the sign-in page of the UI, which says what
/// went wrong in its own words: the page is told no more than a
/// [code](Self::code), so that no link can put words of its own on it.
/// What went wrong is logged.
///
/// Any other error turns into one with `?`: a failure of the registry
/// itself, or a write that a read-only database refused.
enum Failure {
    /// The registry has no OIDC provider.
    NoProvider,
    /// The browser has no sign-in to finish: it began in another browser,
    /// or too long ago.
    Expired,
    /// The provider answered another sign-in than the one of the browser.
    Mismatch,
    /// The provider refused the sign-in, with an `error` code of OAuth 2.0
    /// and maybe a description of its own.
    Refused {
        error: String,
        description: Option<String>,
    },
    /// The provider can't be reached, or what it answered can't be used.
    Provider(anyhow::Error),
    /// The provider names no email address for the user.
    NoEmail,
    /// The registry refuses the user.
    User(Refused),
    /// The database is read-only, and no session can be opened.
    ReadOnly,
    /// The registry failed.
    Failed(anyhow::Error),
}

impl Failure {
    /// The code that names the failure to the UI, in the `error` of the
    /// query of its sign-in page.
    fn code(&self) -> &'static str {
        match self {
            Self::NoProvider => "no-provider",
            Self::Expired => "expired",
            Self::Mismatch => "mismatch",
            Self::Refused { error, .. } => match error.as_str() {
                "server_error" | "temporarily_unavailable" => "provider",
                _ => "refused",
            },
            Self::Provider(_) => "provider",
            Self::NoEmail => "no-email",
            Self::User(Refused::Disabled) => "disabled",
            Self::User(Refused::NameTaken) => "name-taken",
            Self::User(Refused::NotAName) => "not-a-name",
            Self::ReadOnly => "read-only",
            Self::Failed(_) => "failed",
        }
    }

    /// Logs the failure and sends the browser to the sign-in page of the
    /// UI, which leads back to `return_to`, a local path, once the user
    /// has signed in.
    fn into_redirect(self, return_to: &str) -> Response {
        self.log();
        let location = sign_in_page(self.code(), return_to);
        (StatusCode::SEE_OTHER, [(LOCATION, location)]).into_response()
    }

    fn log(&self) {
        let code = self.code();
        let failed =
            |reason: &str| info!(code, reason, "a sign-in through the OIDC provider failed");
        match self {
            Self::NoProvider => failed("the registry has no OIDC provider to sign in with"),
            Self::Expired => {
                failed("the sign-in didn't begin in this browser, or it took too long")
            }
            Self::Mismatch => failed("the answer of the provider belongs to another sign-in"),
            Self::Refused { error, description } => info!(
                code,
                error = ?error,
                description = ?description,
                "the OIDC provider refused a sign-in"
            ),
            Self::Provider(cause) => warn!(
                cause = format!("{cause:#}"),
                "the OIDC provider didn't answer as it should"
            ),
            Self::NoEmail => failed("the provider names no email address for the user"),
            Self::User(refused) => failed(refused.message()),
            Self::ReadOnly => failed(db::READ_ONLY),
            Self::Failed(cause) => error!(cause = format!("{cause:#}"), "the request failed"),
        }
    }
}

impl<E: Into<anyhow::Error>> From<E> for Failure {
    fn from(cause: E) -> Self {
        let cause = cause.into();
        match db::refused_write(&cause) {
            true => Self::ReadOnly,
            false => Self::Failed(cause),
        }
    }
}

/// The path of the sign-in page of the UI that says what the failure
/// with `code` is, and leads back to `return_to` once the user has signed
/// in.
fn sign_in_page(code: &str, return_to: &str) -> HeaderValue {
    let mut query = form_urlencoded::Serializer::new(String::new());
    query.append_pair("error", code);
    if return_to != "/" {
        query.append_pair("return_to", return_to);
    }
    let location = format!("/sign-in?{}", query.finish());
    HeaderValue::try_from(location).expect("a form-encoded query makes a header value")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sends_a_browser_to_the_sign_in_page_with_the_code_of_a_failure() {
        let failure = Failure::Refused {
            error: "access_denied".to_owned(),
            description: Some("not today".to_owned()),
        };
        let response = failure.into_redirect("/repositories/library/app?sort=name&x=1#top");
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            response.headers()[LOCATION],
            "/sign-in?error=refused&return_to=%2Frepositories%2Flibrary%2Fapp%3Fsort%3Dname%26x%3D1%23top"
        );
        let response = Failure::Expired.into_redirect("/");
        assert_eq!(response.headers()[LOCATION], "/sign-in?error=expired");
    }

    #[test]
    fn tells_a_provider_that_is_away_from_one_that_refuses() {
        let refused = |error: &str| Failure::Refused {
            error: error.to_owned(),
            description: None,
        };
        for error in ["server_error", "temporarily_unavailable"] {
            assert_eq!(refused(error).code(), "provider", "{error}");
        }
        for error in ["access_denied", "invalid_scope", "login_required", ""] {
            assert_eq!(refused(error).code(), "refused", "{error}");
        }
    }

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

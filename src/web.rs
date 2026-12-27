//! The JSON API under `/api/v1/`, which the UI and automation manage the
//! registry with: its namespaces with their grants and retention rules,
//! its principals and their access tokens. The repositories are read and
//! deleted there too, with what they hold, and get their descriptions, and
//! the UI reads the history of the registry and the banner that the
//! configuration gives it. With it comes `/auth/`, where a browser signs in
//! to the UI and out of it.
//!
//! A request carries the credentials of a principal, or the cookie of a
//! session that a sign-in gave a browser: see [`Caller`]. A
//! global admin may do everything, the admin of a namespace what concerns
//! that namespace, and every principal manages its own access tokens. The
//! repositories are read without credentials too, for what is public: see
//! [`Viewer`].
//! Every change appends to the history of the registry, in the transaction
//! that makes it.
//!
//! Namespaces, principals and tokens are named by their ids, and a grant
//! by its namespace and its principal. `self` in place of the id of a
//! principal names the caller. A list is a JSON object with one member,
//! such as `{"namespaces": […]}`, and an error is
//! `{"error": "no such namespace"}` with the status that says what kind
//! of error it is.

mod auth;
mod caller;
mod cookies;
mod error;
mod events;
mod grants;
mod input;
mod namespaces;
mod page;
mod principals;
mod repositories;
mod retention;
mod tokens;
mod ui;

use axum::Router;
use axum::http::header::CACHE_CONTROL;
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::map_response;
use axum::response::Response;
use axum::routing::{delete, get, post, put};

pub use self::caller::{CSRF_HEADER, Caller, Viewer};
pub use self::cookies::Cookies;
pub use self::error::Error;
use crate::server::AppState;

/// Builds the routes of the JSON API and of the sign-in. No response of
/// them may be stored by a cache.
pub fn router() -> Router<AppState> {
    let v1 = Router::new()
        .route("/events", get(events::list))
        .route(
            "/namespaces",
            get(namespaces::list).post(namespaces::create),
        )
        .route(
            "/namespaces/{namespace}",
            get(namespaces::read)
                .patch(namespaces::update)
                .delete(namespaces::delete),
        )
        .route("/namespaces/{namespace}/grants", get(grants::list))
        .route(
            "/namespaces/{namespace}/grants/{principal}",
            put(grants::set).delete(grants::delete),
        )
        .route(
            "/namespaces/{namespace}/retention",
            get(retention::read).put(retention::set),
        )
        .route(
            "/namespaces/{namespace}/retention/dry-run",
            post(retention::dry_run),
        )
        .route(
            "/principals",
            get(principals::list).post(principals::create),
        )
        .route(
            "/principals/{principal}",
            get(principals::read)
                .patch(principals::update)
                .delete(principals::delete),
        )
        .route("/principals/{principal}/grants", get(grants::of_principal))
        .route(
            "/principals/{principal}/tokens",
            get(tokens::list).post(tokens::create),
        )
        .route(
            "/principals/{principal}/tokens/{token}",
            delete(tokens::delete),
        )
        .route("/repositories", get(repositories::list))
        .route(
            "/repositories/{*path}",
            get(repositories::read)
                .patch(repositories::update)
                .delete(repositories::delete),
        )
        .route("/ui", get(ui::read));
    Router::new()
        .nest("/api", complete(Router::new().nest("/v1", v1)))
        .nest("/auth", complete(auth::router()))
}

/// Gives `router` an answer in the form of the API for what it has no
/// route for, and keeps its responses out of caches.
fn complete(router: Router<AppState>) -> Router<AppState> {
    router
        .fallback(async || Error::not_found("no such endpoint"))
        .method_not_allowed_fallback(async || wrong_method())
        .layer(map_response(async |mut response: Response| {
            let headers = response.headers_mut();
            headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
            response
        }))
}

/// The answer to a request with a method that its endpoint doesn't take.
fn wrong_method() -> Error {
    Error::new(
        StatusCode::METHOD_NOT_ALLOWED,
        "the endpoint doesn't take this method",
    )
}

/// The id that `text`, a segment of a path, spells. Nothing else names a
/// `what`.
fn id(text: &str, what: &str) -> Result<i64, Error> {
    let digits = !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let id = digits.then(|| text.parse().ok()).flatten();
    id.ok_or_else(|| Error::not_found(format!("no such {what}")))
}

/// The id of the principal that `text`, a segment of a path, names: the
/// caller for `self`.
fn principal_id(text: &str, caller: &Caller) -> Result<i64, Error> {
    match text {
        "self" => Ok(caller.id),
        _ => id(text, "principal"),
    }
}

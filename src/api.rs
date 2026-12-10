//! The Distribution API: everything under `/v2/`.

mod endpoint;
mod error;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::header::{ALLOW, CONTENT_TYPE};
use axum::http::{HeaderName, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::any;

pub use self::endpoint::Endpoint;
pub use self::error::{Code, Error};
use crate::server::AppState;

/// The header that names the API version. The spec doesn't ask for it:
/// older docker versions look for it in the answer to their `/v2/` ping.
/// Like the reference implementation, shelter sends it with every response.
const API_VERSION: HeaderName = HeaderName::from_static("docker-distribution-api-version");

/// Builds the routes of the Distribution API. A repository name has slashes
/// of its own, so one handler takes every path and finds its [`Endpoint`].
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v2", any(serve))
        .route("/v2/", any(serve))
        .route("/v2/{*path}", any(serve))
}

async fn serve(State(state): State<AppState>, request: Request) -> Response {
    let mut response = respond(&state, &request).unwrap_or_else(Error::into_response);
    response
        .headers_mut()
        .insert(API_VERSION, HeaderValue::from_static("registry/2.0"));
    response
}

fn respond(state: &AppState, request: &Request) -> Result<Response, Error> {
    let endpoint = Endpoint::parse(request.uri().path(), state.max_name_len)?;
    let methods = endpoint.methods();
    if !methods.contains(request.method()) {
        let allow = methods.iter().map(Method::as_str).collect::<Vec<_>>();
        return Err(
            Error::new(Code::Unsupported, "the endpoint doesn't take this method")
                .with_header(ALLOW, HeaderValue::from_str(&allow.join(", "))?),
        );
    }
    match endpoint {
        Endpoint::Base => Ok(([(CONTENT_TYPE, "application/json")], "{}").into_response()),
        _ => Err(
            Error::new(Code::Unsupported, "shelter doesn't have this endpoint yet")
                .with_status(StatusCode::NOT_IMPLEMENTED),
        ),
    }
}

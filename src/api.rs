//! The Distribution API: everything under `/v2/`.

mod blobs;
mod caller;
mod endpoint;
mod error;
mod lists;
mod manifests;
mod referrers;
pub mod uploads;

use axum::Router;
use axum::body::HttpBody;
use axum::extract::{Extension, Request, State};
use axum::http::header::{ALLOW, CONNECTION, CONTENT_TYPE};
use axum::http::{HeaderName, HeaderValue, Method, Version};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use sqlx::PgPool;
use tracing::Instrument;

pub use self::caller::{Caller, Needs, authorize};
pub use self::endpoint::{Action, Endpoint};
pub use self::error::{Code, Error};
pub use self::manifests::index_types;
pub use self::referrers::annotations;
use crate::access::namespaces;
use crate::metrics;
use crate::name::RepoName;
use crate::server::AppState;
use crate::source::Source;

/// The header that names the API version. The spec doesn't ask for it:
/// older docker versions look for it in the answer to their `/v2/` ping.
/// Like the reference implementation, shelter sends it with every response.
const API_VERSION: HeaderName = HeaderName::from_static("docker-distribution-api-version");

/// The header that carries the digest of the blob or the manifest that a
/// response is about.
const DOCKER_CONTENT_DIGEST: HeaderName = HeaderName::from_static("docker-content-digest");

/// Builds the routes of the Distribution API. A repository name has slashes
/// of its own, so one handler takes every path and finds its [`Endpoint`].
///
/// A request needs a bearer token that allows what it does: see
/// [`authorize`]. A request that can't be right, because its path names
/// no endpoint, has a malformed name, reference or digest, or a method that
/// the endpoint doesn't take, is refused before its token is looked at.
///
/// A request with the token of an anonymous client counts towards the
/// limit on the anonymous requests of its source address, and gets `429`
/// past it.
///
/// A request is handled in a task of its own, which goes on to its end when
/// the client goes away: what a handler has written to the object store, it
/// gets to record in the database.
///
/// The answer to a request whose path names an endpoint carries the
/// [`metrics::Endpoint`] to count it under.
///
/// An error is the last answer on its HTTP/1 connection when the request
/// had a body. The handler may have left some of the body unread, and
/// `Connection: close` keeps the client from sending its next request
/// after it.
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v2", any(serve))
        .route("/v2/", any(serve))
        .route("/v2/{*path}", any(serve))
}

/// Creates repository `name` in its namespace, unless the registry has the
/// repository already. A name that no namespace takes gets `DENIED`.
async fn create_repo(db: &PgPool, name: &RepoName) -> Result<(), Error> {
    let mut tx = db.begin().await?;
    if !namespaces::create_repo(&mut tx, name).await? {
        return Err(no_namespace());
    }
    tx.commit().await?;
    Ok(())
}

/// The answer to a push to a repository that can't exist, because its name
/// is in no namespace.
fn no_namespace() -> Error {
    Error::new(
        Code::Denied,
        "the registry has no namespace for this repository name",
    )
}

async fn serve(
    State(state): State<AppState>,
    Extension(source): Extension<Source>,
    request: Request,
) -> Response {
    let has_body = request.version() < Version::HTTP_2 && !request.body().is_end_stream();
    let endpoint = Endpoint::parse(request.uri().path(), state.max_name_len);
    let pattern = endpoint.as_ref().map(Endpoint::pattern).ok();
    let respond = async move { respond(state, source, endpoint?, request).await };
    let handled = tokio::spawn(respond.in_current_span()).await;
    let mut response = handled
        .map_err(Error::from)
        .flatten()
        .unwrap_or_else(Error::into_response);
    if let Some(pattern) = pattern {
        response.extensions_mut().insert(metrics::Endpoint(pattern));
    }
    if has_body && (response.status().is_client_error() || response.status().is_server_error()) {
        response
            .headers_mut()
            .insert(CONNECTION, HeaderValue::from_static("close"));
    }
    response
        .headers_mut()
        .insert(API_VERSION, HeaderValue::from_static("registry/2.0"));
    response
}

async fn respond(
    state: AppState,
    source: Source,
    endpoint: Endpoint,
    request: Request,
) -> Result<Response, Error> {
    let methods = endpoint.methods();
    if !methods.contains(request.method()) {
        let allow = methods.iter().map(Method::as_str).collect::<Vec<_>>();
        return Err(
            Error::new(Code::Unsupported, "the endpoint doesn't take this method")
                .with_header(ALLOW, HeaderValue::from_str(&allow.join(", "))?),
        );
    }
    let mounted = match &endpoint {
        Endpoint::Uploads { .. } => uploads::mount_source(&request),
        _ => None,
    };
    let needs = Needs {
        action: endpoint.action(request.method()),
        optional_pull: mounted.as_ref(),
        catalog: endpoint == Endpoint::Catalog,
    };
    let caller = authorize(&state.signer, request.headers(), &needs)?;
    if caller.name().is_none() {
        state.limits.anonymous(source.0)?;
    }
    match (endpoint, request.method()) {
        (Endpoint::Base, _) => Ok(([(CONTENT_TYPE, "application/json")], "{}").into_response()),
        (Endpoint::Uploads { name }, _) => uploads::start(&state, &caller, &name, request).await,
        (Endpoint::Upload { name, id }, &Method::PATCH) => {
            uploads::append(&state, &name, &id, request).await
        }
        (Endpoint::Upload { name, id }, &Method::PUT) => {
            uploads::finish(&state, &name, &id, request).await
        }
        (Endpoint::Upload { name, id }, &Method::DELETE) => {
            uploads::cancel(&state, &name, &id).await
        }
        (Endpoint::Upload { name, id }, _) => uploads::status(&state, &name, &id).await,
        (Endpoint::Blob { name, digest }, &Method::DELETE) => {
            blobs::delete(&state, &caller, &name, &digest).await
        }
        (Endpoint::Blob { name, digest }, _) => {
            blobs::read(&state, &caller, &name, &digest, request).await
        }
        (Endpoint::Manifest { name, reference }, &Method::PUT) => {
            manifests::push(&state, &caller, &name, &reference, request).await
        }
        (Endpoint::Manifest { name, reference }, &Method::DELETE) => {
            manifests::delete(&state, &caller, &name, &reference).await
        }
        (Endpoint::Manifest { name, reference }, _) => {
            manifests::read(&state, &name, &reference, request).await
        }
        (Endpoint::Tags { name }, _) => lists::tags(&state, &name, request).await,
        (Endpoint::Referrers { name, digest }, _) => {
            referrers::list(&state, &name, &digest, request).await
        }
        (Endpoint::Catalog, _) => lists::catalog(&state, &caller, request).await,
    }
}

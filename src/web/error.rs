//! The errors of the JSON API.

use axum::Json;
use axum::http::header::RETRY_AFTER;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use tracing::error;

use crate::access::limits::Exceeded;
use crate::db;
use crate::retention::{Invalid, Problem};

/// A request that failed. As a response it has a JSON body with a message
/// for whoever sent the request: `{"error": "no such namespace"}`. That of
/// [`Invalid`] retention rules has a list of what is wrong with them too,
/// in `errors`.
///
/// Any other error turns into one with `?`: a failure of the registry
/// itself, answered with `500`. Its cause is logged and kept from the
/// client. A write that a read-only database refused is no failure: it is
/// answered with `503`.
#[derive(Debug)]
pub struct Error {
    status: StatusCode,
    message: String,
    problems: Vec<Problem>,
    headers: HeaderMap,
    cause: Option<anyhow::Error>,
}

impl Error {
    /// An error that is answered with `status`.
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            problems: Vec::new(),
            headers: HeaderMap::new(),
            cause: None,
        }
    }

    /// The request is malformed, or names a value that the registry
    /// doesn't take: `400`.
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }

    /// The caller may not do what the request asks for: `403`.
    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, message)
    }

    /// The registry doesn't have what the request names, or the caller
    /// may not know that it does: `404`.
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, message)
    }

    /// The state of the registry doesn't allow the change: `409`.
    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, message)
    }

    /// Adds a header to the response.
    pub fn with_header(mut self, name: HeaderName, value: HeaderValue) -> Self {
        self.headers.insert(name, value);
        self
    }

    /// The status of the response.
    pub fn status(&self) -> StatusCode {
        self.status
    }

    fn log(&self) {
        if let Some(cause) = &self.cause {
            error!(cause = format!("{cause:#}"), "the request failed");
        }
    }
}

impl<E: Into<anyhow::Error>> From<E> for Error {
    fn from(cause: E) -> Self {
        let cause = cause.into();
        if db::refused_write(&cause) {
            return Self::new(StatusCode::SERVICE_UNAVAILABLE, db::READ_ONLY);
        }
        Self {
            cause: Some(cause),
            ..Self::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "the registry failed to handle the request",
            )
        }
    }
}

/// A limit that was reached is answered with `429` and the time to wait.
impl From<Exceeded> for Error {
    fn from(exceeded: Exceeded) -> Self {
        Self::new(StatusCode::TOO_MANY_REQUESTS, exceeded.message())
            .with_header(RETRY_AFTER, HeaderValue::from(exceeded.retry_after_secs()))
    }
}

/// Retention rules that aren't valid are answered with `400` and each
/// field that is wrong.
impl From<Invalid> for Error {
    fn from(invalid: Invalid) -> Self {
        let error = Self::invalid(invalid.to_string());
        Self {
            problems: invalid.into_problems(),
            ..error
        }
    }
}

#[derive(Serialize)]
struct Body<'a> {
    error: &'a str,
    #[serde(skip_serializing_if = "<[Problem]>::is_empty")]
    errors: &'a [Problem],
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        self.log();
        let body = Body {
            error: &self.message,
            errors: &self.problems,
        };
        (self.status, self.headers, Json(body)).into_response()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use anyhow::anyhow;
    use axum::body::to_bytes;
    use axum::http::header::CONTENT_TYPE;

    use super::*;
    use crate::access::limits::Limit;

    async fn text(response: Response) -> String {
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        String::from_utf8(body.to_vec()).unwrap()
    }

    #[tokio::test]
    async fn tells_a_caller_over_a_limit_how_long_to_wait() {
        let error = Error::from(Exceeded {
            limit: Limit::SourceFailures,
            retry_after: Duration::from_secs(60),
        });
        let response = error.into_response();
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.headers()[RETRY_AFTER], "60");
        assert_eq!(
            text(response).await,
            r#"{"error":"too many failed logins from this address: try again later"}"#
        );
    }

    #[tokio::test]
    async fn renders_a_message_as_json() {
        let response = Error::conflict("the namespace has repositories").into_response();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert_eq!(response.headers()[CONTENT_TYPE], "application/json");
        assert_eq!(
            text(response).await,
            r#"{"error":"the namespace has repositories"}"#
        );
    }

    #[test]
    fn names_the_status_of_each_kind_of_error() {
        assert_eq!(Error::invalid("").status(), StatusCode::BAD_REQUEST);
        assert_eq!(Error::forbidden("").status(), StatusCode::FORBIDDEN);
        assert_eq!(Error::not_found("").status(), StatusCode::NOT_FOUND);
        assert_eq!(Error::conflict("").status(), StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn keeps_the_cause_of_a_failure_from_the_client() {
        fn fail() -> Result<(), Error> {
            Err(anyhow!("connection refused").context("querying the database"))?;
            Ok(())
        }

        let response = fail().unwrap_err().into_response();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            text(response).await,
            r#"{"error":"the registry failed to handle the request"}"#
        );
    }
}

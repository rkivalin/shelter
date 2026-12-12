//! The errors of the JSON API.

use axum::Json;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use tracing::error;

/// A request that failed. As a response it has a JSON body with a message
/// for whoever sent the request: `{"error": "no such namespace"}`.
///
/// Any other error turns into one with `?`: a failure of the registry
/// itself, answered with `500`. Its cause is logged and kept from the
/// client.
#[derive(Debug)]
pub struct Error {
    status: StatusCode,
    message: String,
    headers: HeaderMap,
    cause: Option<anyhow::Error>,
}

impl Error {
    /// An error that is answered with `status`.
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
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
}

impl<E: Into<anyhow::Error>> From<E> for Error {
    fn from(cause: E) -> Self {
        Self {
            cause: Some(cause.into()),
            ..Self::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "the registry failed to handle the request",
            )
        }
    }
}

#[derive(Serialize)]
struct Body<'a> {
    error: &'a str,
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        if let Some(cause) = &self.cause {
            error!(cause = format!("{cause:#}"), "the request failed");
        }
        let body = Body {
            error: &self.message,
        };
        (self.status, self.headers, Json(body)).into_response()
    }
}

#[cfg(test)]
mod tests {
    use anyhow::anyhow;
    use axum::body::to_bytes;
    use axum::http::header::CONTENT_TYPE;

    use super::*;

    async fn text(response: Response) -> String {
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        String::from_utf8(body.to_vec()).unwrap()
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

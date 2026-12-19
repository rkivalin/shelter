//! The errors of the Distribution API.

use axum::Json;
use axum::http::header::RETRY_AFTER;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use tracing::error;

use crate::access::limits::Exceeded;
use crate::{db, storage};

/// What a client learns when the object store refused to take what it
/// uploaded. Why the store refused is in the log: its own message can name
/// the access key of the bucket.
const STORE_REFUSED: &str = "the registry's storage refused the upload: it may be full";

/// An error code of the Distribution Spec.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Code {
    /// The repository doesn't have the blob.
    BlobUnknown,
    /// The upload can't go on as the request wants it to.
    BlobUploadInvalid,
    /// There is no such upload session.
    BlobUploadUnknown,
    /// A digest is malformed, or isn't the digest of the content.
    DigestInvalid,
    /// A manifest refers to a blob or a manifest the repository doesn't
    /// have.
    ManifestBlobUnknown,
    /// The manifest, or the reference it is named by, is malformed.
    ManifestInvalid,
    /// The repository doesn't have the manifest.
    ManifestUnknown,
    /// The repository name is malformed.
    NameInvalid,
    /// There is no such repository.
    NameUnknown,
    /// The number of entries that a list is asked for isn't one. The spec
    /// has no code for that: this is the one the reference implementation
    /// answers with.
    PaginationNumberInvalid,
    /// A length isn't the length of the content.
    SizeInvalid,
    /// The request needs a token.
    Unauthorized,
    /// The token doesn't allow the request.
    Denied,
    /// The registry doesn't do what the request asks for.
    Unsupported,
    /// The client has to slow down.
    TooManyRequests,
    /// The registry can't do what the request asks for right now. The
    /// spec has no code for that: this is the one the reference
    /// implementation answers with.
    Unavailable,
    /// The registry itself failed. The spec has no code for that: this is
    /// the one the reference implementation answers with.
    Unknown,
}

impl Code {
    /// The code as a client sees it, such as `BLOB_UNKNOWN`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BlobUnknown => "BLOB_UNKNOWN",
            Self::BlobUploadInvalid => "BLOB_UPLOAD_INVALID",
            Self::BlobUploadUnknown => "BLOB_UPLOAD_UNKNOWN",
            Self::DigestInvalid => "DIGEST_INVALID",
            Self::ManifestBlobUnknown => "MANIFEST_BLOB_UNKNOWN",
            Self::ManifestInvalid => "MANIFEST_INVALID",
            Self::ManifestUnknown => "MANIFEST_UNKNOWN",
            Self::NameInvalid => "NAME_INVALID",
            Self::NameUnknown => "NAME_UNKNOWN",
            Self::PaginationNumberInvalid => "PAGINATION_NUMBER_INVALID",
            Self::SizeInvalid => "SIZE_INVALID",
            Self::Unauthorized => "UNAUTHORIZED",
            Self::Denied => "DENIED",
            Self::Unsupported => "UNSUPPORTED",
            Self::TooManyRequests => "TOOMANYREQUESTS",
            Self::Unavailable => "UNAVAILABLE",
            Self::Unknown => "UNKNOWN",
        }
    }

    /// The status a response with this code has, unless the error says
    /// otherwise.
    pub fn status(self) -> StatusCode {
        match self {
            Self::BlobUploadInvalid
            | Self::DigestInvalid
            | Self::ManifestBlobUnknown
            | Self::ManifestInvalid
            | Self::NameInvalid
            | Self::PaginationNumberInvalid
            | Self::SizeInvalid => StatusCode::BAD_REQUEST,
            Self::Unauthorized => StatusCode::UNAUTHORIZED,
            Self::Denied => StatusCode::FORBIDDEN,
            Self::BlobUnknown
            | Self::BlobUploadUnknown
            | Self::ManifestUnknown
            | Self::NameUnknown => StatusCode::NOT_FOUND,
            Self::Unsupported => StatusCode::METHOD_NOT_ALLOWED,
            Self::TooManyRequests => StatusCode::TOO_MANY_REQUESTS,
            Self::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
            Self::Unknown => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }
}

/// A request that failed. As a response it has the error body of the
/// Distribution Spec:
/// `{"errors":[{"code":"NAME_UNKNOWN","message":"no such repository"}]}`.
///
/// Any other error turns into one with `?`: a failure of the registry
/// itself, answered with `500`. Its cause is logged and kept from the
/// client. A write that a read-only database refused is no failure: it is
/// answered with `503`. Nor is a write that the object store refused,
/// which may be full: that is answered with `403` and `DENIED`, and its
/// cause is logged.
#[derive(Debug)]
pub struct Error {
    status: StatusCode,
    code: Code,
    message: String,
    headers: HeaderMap,
    cause: Option<anyhow::Error>,
}

impl Error {
    /// An error with the status that goes with `code`, and a message for
    /// whoever reads the client's output.
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        Self {
            status: code.status(),
            code,
            message: message.into(),
            headers: HeaderMap::new(),
            cause: None,
        }
    }

    /// Answers with `status` instead of the status that goes with the code.
    pub fn with_status(mut self, status: StatusCode) -> Self {
        self.status = status;
        self
    }

    /// Adds a header to the response.
    pub fn with_header(mut self, name: HeaderName, value: HeaderValue) -> Self {
        self.headers.insert(name, value);
        self
    }

    /// The code of the error.
    pub fn code(&self) -> Code {
        self.code
    }

    /// The status of the response.
    pub fn status(&self) -> StatusCode {
        self.status
    }

    /// Whether the request failed because the object store refused a
    /// write.
    pub fn refused_by_store(&self) -> bool {
        self.cause.as_ref().is_some_and(storage::refused_write)
    }
}

impl<E: Into<anyhow::Error>> From<E> for Error {
    fn from(cause: E) -> Self {
        let cause = cause.into();
        if db::refused_write(&cause) {
            return Self::new(Code::Unavailable, db::READ_ONLY);
        }
        let error = if storage::refused_write(&cause) {
            Self::new(Code::Denied, STORE_REFUSED)
        } else {
            Self::new(Code::Unknown, "the registry failed to handle the request")
        };
        Self {
            cause: Some(cause),
            ..error
        }
    }
}

/// A limit that was reached is answered with `429` and the time to wait.
impl From<Exceeded> for Error {
    fn from(exceeded: Exceeded) -> Self {
        Self::new(Code::TooManyRequests, exceeded.message())
            .with_header(RETRY_AFTER, HeaderValue::from(exceeded.retry_after_secs()))
    }
}

#[derive(Serialize)]
struct Body<'a> {
    errors: [Entry<'a>; 1],
}

#[derive(Serialize)]
struct Entry<'a> {
    code: &'static str,
    message: &'a str,
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        if let Some(cause) = &self.cause {
            error!(cause = format!("{cause:#}"), "the request failed");
        }
        let body = Body {
            errors: [Entry {
                code: self.code.as_str(),
                message: &self.message,
            }],
        };
        (self.status, self.headers, Json(body)).into_response()
    }
}

#[cfg(test)]
mod tests {
    use anyhow::anyhow;
    use std::time::Duration;

    use axum::body::to_bytes;
    use axum::http::header::CONTENT_TYPE;

    use super::*;
    use crate::access::limits::Limit;

    async fn text(response: Response) -> String {
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        String::from_utf8(body.to_vec()).unwrap()
    }

    #[tokio::test]
    async fn tells_a_client_over_a_limit_how_long_to_wait() {
        let error = Error::from(Exceeded {
            limit: Limit::Anonymous,
            retry_after: Duration::from_millis(12_500),
        });
        assert_eq!(error.code(), Code::TooManyRequests);
        let response = error.into_response();
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.headers()[RETRY_AFTER], "13");
        assert!(text(response).await.contains("too many anonymous requests"));
    }

    #[tokio::test]
    async fn renders_the_error_body_of_the_spec() {
        let response = Error::new(Code::NameUnknown, "no such repository").into_response();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(response.headers()[CONTENT_TYPE], "application/json");
        assert_eq!(
            text(response).await,
            r#"{"errors":[{"code":"NAME_UNKNOWN","message":"no such repository"}]}"#
        );
    }

    #[tokio::test]
    async fn takes_another_status_and_headers() {
        let error = Error::new(Code::TooManyRequests, "too many uploads")
            .with_header(RETRY_AFTER, HeaderValue::from_static("30"));
        assert_eq!(error.status(), StatusCode::TOO_MANY_REQUESTS);
        let error = error.with_status(StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(error.code(), Code::TooManyRequests);

        let response = error.into_response();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response.headers()[RETRY_AFTER], "30");
        assert!(text(response).await.contains(r#""code":"TOOMANYREQUESTS""#));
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
            r#"{"errors":[{"code":"UNKNOWN","message":"the registry failed to handle the request"}]}"#
        );
    }
}

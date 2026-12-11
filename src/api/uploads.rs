//! Blob uploads: the requests that open an upload session, add to it and
//! make a blob of it.

mod session;

use axum::extract::Request;
use axum::http::header::{CONTENT_LENGTH, CONTENT_RANGE, LOCATION, RANGE};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use url::form_urlencoded;
use uuid::Uuid;

use self::session::Session;
use super::endpoint::parse_digest;
use super::{Code, DOCKER_CONTENT_DIGEST, Error};
use crate::name::{Algorithm, RepoName};
use crate::server::AppState;
use crate::storage::MIN_PART_SIZE;

/// The header that tells a client the least bytes to send in a chunk that
/// isn't the last of its blob.
const OCI_CHUNK_MIN_LENGTH: HeaderName = HeaderName::from_static("oci-chunk-min-length");

/// `POST /v2/<name>/blobs/uploads/` opens a session, and creates the
/// repository if it isn't there. `?digest-algorithm=` chooses the hash of
/// the blob. A digest or a blob to mount is not looked at: the client gets
/// a session to upload to, as the spec has it for a registry that takes
/// neither.
pub async fn start(state: &AppState, name: &RepoName, request: Request) -> Result<Response, Error> {
    let algorithm = match param(&request, "digest-algorithm") {
        Some(algorithm) => Algorithm::parse(&algorithm).ok_or_else(|| {
            Error::new(
                Code::DigestInvalid,
                "unknown digest algorithm: expected sha256 or sha512",
            )
        })?,
        None => Algorithm::Sha256,
    };
    let id = Session::open(&state.db, name, algorithm).await?;

    let mut response = (StatusCode::ACCEPTED, progress(name, id, 0)?).into_response();
    response
        .headers_mut()
        .insert(OCI_CHUNK_MIN_LENGTH, HeaderValue::from(MIN_PART_SIZE));
    Ok(response)
}

/// `PATCH /v2/<name>/blobs/uploads/<id>` adds the body to the session. A
/// `Content-Range` has to start where the session ends, or the answer is
/// `416`. Without one, the body is taken as what comes next.
pub async fn append(
    state: &AppState,
    name: &RepoName,
    id: &str,
    request: Request,
) -> Result<Response, Error> {
    let start = chunk_start(request.headers())?;
    let mut session = Session::find(&state.db, name, id).await?;
    check_order(name, &session, start)?;
    session.append(state, request.into_body()).await?;
    Ok((
        StatusCode::ACCEPTED,
        progress(name, session.id(), session.size())?,
    )
        .into_response())
}

/// `PUT /v2/<name>/blobs/uploads/<id>?digest=<digest>` adds the body, if
/// there is one, and makes the blob of the session. The blob has to have
/// the digest, or the answer is `DIGEST_INVALID` and the session is gone.
pub async fn finish(
    state: &AppState,
    name: &RepoName,
    id: &str,
    request: Request,
) -> Result<Response, Error> {
    let digest = param(&request, "digest")
        .ok_or_else(|| Error::new(Code::DigestInvalid, "the request names no digest"))?;
    let digest = parse_digest(&digest)?;
    let start = chunk_start(request.headers())?;
    let session = Session::find(&state.db, name, id).await?;
    check_order(name, &session, start)?;
    if digest.algorithm() != session.algorithm() {
        let message = format!(
            "shelter can't yet check a {} digest on an upload it hashes with {}",
            digest.algorithm().as_str(),
            session.algorithm().as_str()
        );
        return Err(Error::new(Code::Unsupported, message).with_status(StatusCode::NOT_IMPLEMENTED));
    }
    session.close(state, request.into_body(), &digest).await?;

    let location = format!("/v2/{}/blobs/{}", name.as_str(), digest.as_str());
    let headers = [
        (LOCATION, HeaderValue::from_str(&location)?),
        (
            DOCKER_CONTENT_DIGEST,
            HeaderValue::from_str(digest.as_str())?,
        ),
    ];
    Ok((StatusCode::CREATED, headers).into_response())
}

/// The first value that the query of `request` has for `name`.
fn param(request: &Request, name: &str) -> Option<String> {
    let query = request.uri().query()?;
    form_urlencoded::parse(query.as_bytes())
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

/// The headers that tell a client where a session is and how many bytes it
/// has.
fn progress(name: &RepoName, id: Uuid, size: u64) -> Result<[(HeaderName, HeaderValue); 2], Error> {
    let location = format!("/v2/{}/blobs/uploads/{id}", name.as_str());
    // The last byte of a session with no bytes is not 0, but docker takes
    // the answer to a `PATCH` for a failure unless the range in it ends at
    // or after its start. The reference implementation says `0-0` too.
    let range = format!("0-{}", size.saturating_sub(1));
    Ok([
        (LOCATION, HeaderValue::from_str(&location)?),
        (RANGE, HeaderValue::from_str(&range)?),
    ])
}

/// The offset at which the chunk of a request starts, if its headers say:
/// the first number of a `Content-Range` such as `0-1023`. A range that
/// isn't the length of the body is an error.
fn chunk_start(headers: &HeaderMap) -> Result<Option<u64>, Error> {
    let Some(range) = headers.get(CONTENT_RANGE) else {
        return Ok(None);
    };
    let (first, last) = range.to_str().ok().and_then(parse_range).ok_or_else(|| {
        Error::new(
            Code::BlobUploadInvalid,
            "invalid Content-Range: expected the first and the last byte, as in 0-1023",
        )
    })?;
    let length = headers
        .get(CONTENT_LENGTH)
        .and_then(|length| length.to_str().ok()?.parse::<u64>().ok());
    if length.is_some_and(|length| length.checked_sub(1) != Some(last - first)) {
        return Err(Error::new(
            Code::SizeInvalid,
            "the Content-Length isn't the length of the Content-Range",
        ));
    }
    Ok(Some(first))
}

fn parse_range(range: &str) -> Option<(u64, u64)> {
    let number = |digits: &str| {
        let valid = digits.bytes().all(|byte| byte.is_ascii_digit());
        valid.then(|| digits.parse::<u64>().ok()).flatten()
    };
    let (first, last) = range.split_once('-')?;
    let (first, last) = (number(first)?, number(last)?);
    (first <= last).then_some((first, last))
}

/// Refuses a chunk that doesn't start where the session ends. The answer
/// says where that is.
fn check_order(name: &RepoName, session: &Session, start: Option<u64>) -> Result<(), Error> {
    let Some(start) = start.filter(|&start| start != session.size()) else {
        return Ok(());
    };
    let message = format!(
        "the chunk starts at byte {start}, but the upload has {} bytes",
        session.size()
    );
    let mut error =
        Error::new(Code::BlobUploadInvalid, message).with_status(StatusCode::RANGE_NOT_SATISFIABLE);
    for (header, value) in progress(name, session.id(), session.size())? {
        error = error.with_header(header, value);
    }
    Err(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(HeaderName, &str)]) -> HeaderMap {
        pairs
            .iter()
            .map(|(name, value)| (name.clone(), HeaderValue::from_str(value).unwrap()))
            .collect()
    }

    #[test]
    fn reads_the_range_of_a_chunk() {
        for (range, expected) in [
            ("0-0", Some((0, 0))),
            ("0-1023", Some((0, 1023))),
            ("1024-2047", Some((1024, 2047))),
            ("0-18446744073709551615", Some((0, u64::MAX))),
            ("", None),
            ("0", None),
            ("-", None),
            ("0-", None),
            ("-1023", None),
            ("1-0", None),
            ("0-1-2", None),
            ("+0-1", None),
            ("0 - 1", None),
            ("bytes 0-1023", None),
            ("0-1023/2048", None),
            ("0-18446744073709551616", None),
        ] {
            assert_eq!(parse_range(range), expected, "{range}");
        }
    }

    #[test]
    fn takes_the_start_of_a_chunk_from_its_range() {
        assert_eq!(chunk_start(&HeaderMap::new()).unwrap(), None);
        assert_eq!(
            chunk_start(&headers(&[(CONTENT_LENGTH, "512")])).unwrap(),
            None
        );
        assert_eq!(
            chunk_start(&headers(&[(CONTENT_RANGE, "512-1023")])).unwrap(),
            Some(512)
        );
        assert_eq!(
            chunk_start(&headers(&[
                (CONTENT_RANGE, "512-1023"),
                (CONTENT_LENGTH, "512")
            ]))
            .unwrap(),
            Some(512)
        );
    }

    #[test]
    fn refuses_a_range_that_is_malformed_or_not_as_long_as_the_body() {
        let failure = |pairs: &[(HeaderName, &str)]| {
            let error = chunk_start(&headers(pairs)).unwrap_err();
            (error.status(), error.code())
        };
        assert_eq!(
            failure(&[(CONTENT_RANGE, "bytes 0-1023/1024")]),
            (StatusCode::BAD_REQUEST, Code::BlobUploadInvalid)
        );
        for length in ["0", "511", "513"] {
            assert_eq!(
                failure(&[(CONTENT_RANGE, "512-1023"), (CONTENT_LENGTH, length)]),
                (StatusCode::BAD_REQUEST, Code::SizeInvalid),
                "{length}"
            );
        }
        assert_eq!(
            failure(&[
                (CONTENT_RANGE, "0-18446744073709551615"),
                (CONTENT_LENGTH, "1")
            ]),
            (StatusCode::BAD_REQUEST, Code::SizeInvalid)
        );
    }
}

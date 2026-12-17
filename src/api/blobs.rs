//! Blobs: the requests that read a blob of a repository, and the one that
//! takes it out of the repository.

use std::ops::Range;
use std::sync::Arc;

use anyhow::Context;
use axum::body::Body;
use axum::extract::Request;
use axum::http::header::{
    ACCEPT_RANGES, CACHE_CONTROL, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, RANGE,
};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use futures_util::TryStreamExt;
use sqlx::PgPool;
use tracing::error;

use super::{Action, Caller, Code, DOCKER_CONTENT_DIGEST, Error};
use crate::events::{self, Kind};
use crate::name::{Digest, RepoName};
use crate::server::AppState;
use crate::storage::Key;

/// What a cache may do with a blob. The bytes of a digest never change, so
/// a copy is good for as long as it is kept. But who may read a blob is the
/// registry's to decide on every request, so only the client's own cache
/// may keep one.
const CACHE_POLICY: &str = "private, max-age=31536000, immutable";

/// What a cache may do with a blob of a public namespace, which everyone
/// may read: any cache may keep it.
const PUBLIC_CACHE_POLICY: &str = "public, max-age=31536000, immutable";

/// `GET /v2/<name>/blobs/<digest>` sends the blob, and `HEAD` its headers
/// alone, which takes nothing from the object store.
///
/// A `GET` with a `Range` of one range of bytes, such as `bytes=0-1023`,
/// `bytes=1024-` or `bytes=-512`, is answered with those bytes and `206`.
/// The answer is `416` when the blob has none of them, or when the range is
/// malformed. A request for several ranges, or for a range in another unit,
/// gets the whole blob.
///
/// A `HEAD` with a token that allows pushing tells that the blob is in use:
/// it clears the mark that garbage collection has put on a blob that no
/// manifest of the repository uses.
pub async fn read(
    state: &AppState,
    caller: &Caller,
    name: &RepoName,
    digest: &Digest,
    request: Request,
) -> Result<Response, Error> {
    let blob = Blob::find(state.db.pool(), name, digest).await?;
    let mut headers = HeaderMap::new();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    headers.insert(
        DOCKER_CONTENT_DIGEST,
        HeaderValue::from_str(digest.as_str())?,
    );
    headers.insert(ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    let policy = if blob.public {
        PUBLIC_CACHE_POLICY
    } else {
        CACHE_POLICY
    };
    headers.insert(CACHE_CONTROL, HeaderValue::from_static(policy));

    if request.method() == Method::HEAD {
        if blob.marked && caller.may(name, Action::Push) {
            unmark(state.db.pool(), name, digest).await?;
        }
        headers.insert(CONTENT_LENGTH, HeaderValue::from(blob.size));
        return Ok(headers.into_response());
    }

    let range = request.headers().get(RANGE);
    let selection = match range.and_then(|range| range.to_str().ok()) {
        Some(range) => select(range, blob.size),
        None => Selection::Whole,
    };
    let (status, part) = match selection {
        Selection::Whole => (StatusCode::OK, None),
        Selection::Part(part) => {
            let content_range = format!("bytes {}-{}/{}", part.start, part.end - 1, blob.size);
            headers.insert(CONTENT_RANGE, HeaderValue::from_str(&content_range)?);
            (StatusCode::PARTIAL_CONTENT, Some(part))
        }
        Selection::Unsatisfiable => {
            let message = format!(
                "the range is malformed or outside the blob, which has {} bytes",
                blob.size
            );
            let content_range = format!("bytes */{}", blob.size);
            return Err(Error::new(Code::SizeInvalid, message)
                .with_status(StatusCode::RANGE_NOT_SATISFIABLE)
                .with_header(CONTENT_RANGE, HeaderValue::from_str(&content_range)?));
        }
    };
    let length = part
        .as_ref()
        .map_or(blob.size, |part| part.end - part.start);
    headers.insert(CONTENT_LENGTH, HeaderValue::from(length));

    let object = state.store.get(&blob.key, part).await?;
    let metrics = Arc::clone(&state.metrics);
    let object = object
        .inspect_ok(move |bytes| metrics.blob_bytes_sent.add(bytes.len() as u64))
        .inspect_err(|err| {
            error!(
                cause = format!("{err:#}"),
                "a blob broke off while it was sent"
            );
        });
    Ok((status, headers, Body::from_stream(object)).into_response())
}

/// `DELETE /v2/<name>/blobs/<digest>` takes the blob out of the repository.
/// The manifests of the repository that use the blob stay, but from here on
/// they are missing it. The bytes stay in the object store for as long as
/// another repository has the blob, and until garbage collection after
/// that.
pub async fn delete(
    state: &AppState,
    caller: &Caller,
    name: &RepoName,
    digest: &Digest,
) -> Result<Response, Error> {
    let mut tx = state.db.pool().begin().await?;
    // The lock settles the order with a manifest push that refers to the
    // blob: either its reference is in before the references are removed,
    // or the push finds the blob gone.
    let repo_id = sqlx::query_scalar!(
        "SELECT repo_blobs.repo_id
         FROM repo_blobs JOIN repos ON repos.id = repo_blobs.repo_id
         WHERE repos.name = $1 AND repo_blobs.digest = $2
         FOR UPDATE OF repo_blobs",
        name.as_str(),
        digest.as_str()
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(unknown)?;
    sqlx::query!(
        "DELETE FROM manifest_blobs WHERE repo_id = $1 AND blob = $2",
        repo_id,
        digest.as_str()
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "DELETE FROM repo_blobs WHERE repo_id = $1 AND digest = $2",
        repo_id,
        digest.as_str()
    )
    .execute(&mut *tx)
    .await?;
    events::record(
        &mut *tx,
        caller.name(),
        Kind::BlobDelete,
        name,
        None,
        digest,
    )
    .await?;
    tx.commit().await?;

    let headers = [(
        DOCKER_CONTENT_DIGEST,
        HeaderValue::from_str(digest.as_str())?,
    )];
    Ok((StatusCode::ACCEPTED, headers).into_response())
}

/// A blob as a repository has it.
struct Blob {
    size: u64,
    key: Key,
    /// Whether garbage collection has found the blob unused in the
    /// repository, and will take it out unless it is used again.
    marked: bool,
    /// Whether the repository is in a public namespace.
    public: bool,
}

impl Blob {
    /// Finds blob `digest` in repository `name`. A blob of another
    /// repository is as unknown as one that no repository has.
    async fn find(db: &PgPool, name: &RepoName, digest: &Digest) -> Result<Self, Error> {
        let row = sqlx::query!(
            r#"SELECT blobs.size, blobs.storage_key,
                      repo_blobs.orphaned_at IS NOT NULL AS "marked!",
                      namespaces.visibility = 'public' AS "public!"
               FROM repos
               JOIN namespaces ON namespaces.id = repos.namespace_id
               JOIN repo_blobs ON repo_blobs.repo_id = repos.id
               JOIN blobs ON blobs.digest = repo_blobs.digest
               WHERE repos.name = $1 AND repo_blobs.digest = $2"#,
            name.as_str(),
            digest.as_str()
        )
        .fetch_optional(db)
        .await?
        .ok_or_else(unknown)?;
        let key = Key::parse(&row.storage_key)
            .with_context(|| format!("{:?} is not the key of an object", row.storage_key))?;
        Ok(Self {
            size: u64::try_from(row.size)?,
            key,
            marked: row.marked,
            public: row.public,
        })
    }
}

/// Clears the mark of garbage collection on blob `digest` of repository
/// `name`. If the blob has been taken out of the repository meanwhile, the
/// error is `BLOB_UNKNOWN`.
async fn unmark(db: &PgPool, name: &RepoName, digest: &Digest) -> Result<(), Error> {
    let unmarked = sqlx::query!(
        "UPDATE repo_blobs SET orphaned_at = NULL
         FROM repos
         WHERE repos.id = repo_blobs.repo_id AND repos.name = $1 AND repo_blobs.digest = $2",
        name.as_str(),
        digest.as_str()
    )
    .execute(db)
    .await?
    .rows_affected();
    if unmarked == 0 {
        return Err(unknown());
    }
    Ok(())
}

fn unknown() -> Error {
    Error::new(Code::BlobUnknown, "the repository doesn't have the blob")
}

/// What a `Range` header asks for of a blob.
#[derive(Debug, PartialEq, Eq)]
enum Selection {
    /// All of the blob: the header asks for nothing that shelter serves in
    /// parts.
    Whole,
    /// These bytes of the blob, of which there is at least one.
    Part(Range<u64>),
    /// Bytes that the blob doesn't have, or a range that is malformed.
    Unsatisfiable,
}

/// Reads the `Range` header of a request for a blob of `size` bytes.
fn select(range: &str, size: u64) -> Selection {
    let ranges = match range.split_once('=') {
        Some((unit, ranges)) if unit.eq_ignore_ascii_case("bytes") => ranges,
        _ => return Selection::Whole,
    };
    // No range names a byte of an empty blob, so `416` would be the answer
    // to every one. containerd asks for `bytes=0-` of each blob when it
    // downloads in parallel, and fails the pull on that answer.
    if ranges.contains(',') || size == 0 {
        return Selection::Whole;
    }
    let position = |digits: &str| {
        let valid = !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit());
        valid.then(|| digits.parse().unwrap_or(u64::MAX))
    };
    let part = match ranges.split_once('-') {
        Some(("", length)) => position(length)
            .filter(|&length| length > 0)
            .map(|length| size.saturating_sub(length)..size),
        Some((first, "")) => position(first).map(|first| first..size),
        Some((first, last)) => position(first)
            .zip(position(last))
            .filter(|(first, last)| first <= last)
            .map(|(first, last)| first..last.saturating_add(1).min(size)),
        None => None,
    };
    match part {
        Some(part) if part.start < size => Selection::Part(part),
        _ => Selection::Unsatisfiable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_one_range_of_bytes() {
        for (range, part) in [
            ("bytes=0-0", 0..1),
            ("bytes=0-499", 0..500),
            ("bytes=500-999", 500..1000),
            ("bytes=999-999", 999..1000),
            ("bytes=500-", 500..1000),
            ("bytes=0-", 0..1000),
            ("bytes=-1", 999..1000),
            ("bytes=-500", 500..1000),
            ("bytes=-1000", 0..1000),
            ("Bytes=0-499", 0..500),
        ] {
            assert_eq!(select(range, 1000), Selection::Part(part), "{range}");
        }
    }

    #[test]
    fn ends_a_range_where_the_blob_ends() {
        for (range, part) in [
            ("bytes=500-1000", 500..1000),
            ("bytes=500-5000", 500..1000),
            ("bytes=0-18446744073709551615", 0..1000),
            ("bytes=0-18446744073709551616", 0..1000),
            ("bytes=-5000", 0..1000),
            ("bytes=-18446744073709551616", 0..1000),
        ] {
            assert_eq!(select(range, 1000), Selection::Part(part), "{range}");
        }
    }

    #[test]
    fn has_nothing_for_a_range_outside_the_blob_or_a_malformed_one() {
        for range in [
            "bytes=1000-",
            "bytes=1000-1999",
            "bytes=18446744073709551616-",
            "bytes=-0",
            "bytes=500-0",
            "bytes=",
            "bytes=-",
            "bytes=500",
            "bytes=a-b",
            "bytes=+0-499",
            "bytes=0 - 499",
            "bytes= 0-499",
            "bytes=0-499-999",
            "bytes=--500",
            "bytes=0x10-",
        ] {
            assert_eq!(select(range, 1000), Selection::Unsatisfiable, "{range}");
        }
    }

    #[test]
    fn sends_the_whole_blob_when_it_does_not_serve_the_range() {
        for range in [
            "bytes=0-99,200-299",
            "bytes=0-99, -100",
            "bytes=0-99,",
            "items=0-99",
            "bytes =0-99",
            "bytes",
            "bytes 0-99",
            "0-99",
            "",
        ] {
            assert_eq!(select(range, 1000), Selection::Whole, "{range}");
        }
    }

    #[test]
    fn sends_an_empty_blob_whatever_the_range() {
        for range in ["bytes=0-", "bytes=0-0", "bytes=-1", "bytes=5-", "bytes=1-0"] {
            assert_eq!(select(range, 0), Selection::Whole, "{range}");
        }
    }
}

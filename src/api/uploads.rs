//! Blob uploads: the requests that open an upload session, add to it and
//! make a blob of it, and the ones that get a blob without a session.

pub mod claim;
pub mod janitor;
mod session;

use std::sync::Arc;
use std::time::Duration;

use axum::body::HttpBody;
use axum::extract::Request;
use axum::http::header::{CONTENT_LENGTH, CONTENT_RANGE, LOCATION, RANGE, RETRY_AFTER};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use sqlx::PgPool;
use sqlx::error::ErrorKind;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::timeout;
use tracing::warn;
use url::form_urlencoded;
use uuid::Uuid;

use self::claim::Claim;
use self::session::Session;
use super::caller::insufficient;
use super::endpoint::parse_digest;
use super::{Action, Caller, Code, DOCKER_CONTENT_DIGEST, Error, Needs, create_repo};
use crate::access::{self, Permission};
use crate::name::{Algorithm, Digest, RepoName};
use crate::server::AppState;
use crate::storage::MIN_PART_SIZE;

/// The header that tells a client the least bytes to send in a chunk that
/// isn't the last of its blob.
const OCI_CHUNK_MIN_LENGTH: HeaderName = HeaderName::from_static("oci-chunk-min-length");

/// How long a request waits for its turn when as many uploads are running
/// as the server takes at a time.
const SLOT_WAIT: Duration = Duration::from_secs(30);

/// `POST /v2/<name>/blobs/uploads/` opens a session, and creates the
/// repository if it isn't there. Two kinds of request get a blob at once
/// and no session:
///
/// - `?digest=<digest>` with the blob as the body. The blob has to have the
///   digest, or the answer is `DIGEST_INVALID`.
/// - `?mount=<digest>&from=<other name>`, when the other repository has the
///   blob and the token of the request allows pulling from it. A token
///   that doesn't, of a principal that may pull from it, gets `401` with a
///   challenge for both repositories. Otherwise, and when the request
///   names no other repository, the answer is a session to upload the blob
///   to.
///
/// A session hashes its blob with the algorithm of `?digest-algorithm=`,
/// or else with that of the digest to mount, or else with `sha256`.
pub async fn start(
    state: &AppState,
    caller: &Caller,
    name: &RepoName,
    request: Request,
) -> Result<Response, Error> {
    let parsed = |digest: Option<String>| digest.as_deref().map(parse_digest).transpose();
    let digest = parsed(param(&request, "digest"))?;
    let mount = parsed(param(&request, "mount"))?;
    let from = param(&request, "from").and_then(|from| RepoName::parse(&from));
    let algorithm = match param(&request, "digest-algorithm") {
        Some(algorithm) => Some(Algorithm::parse(&algorithm).ok_or_else(|| {
            Error::new(
                Code::DigestInvalid,
                "unknown digest algorithm: expected sha256 or sha512",
            )
        })?),
        None => None,
    };

    if let Some(digest) = digest {
        return push(state, name, &digest, request).await;
    }
    if let (Some(digest), Some(from)) = (&mount, &from) {
        if !caller.may(from, Action::Pull) {
            if may_pull(state, caller, from).await? {
                let needs = Needs {
                    action: Some((name, Action::Push)),
                    optional_pull: Some(from),
                    catalog: false,
                };
                return Err(insufficient(&state.signer, &needs));
            }
        } else if link(state.db.pool(), name, from, digest).await? {
            return created(name, digest);
        }
    }
    let algorithm = algorithm
        .or(mount.as_ref().map(Digest::algorithm))
        .unwrap_or(Algorithm::Sha256);
    let id = Session::open(state.db.pool(), name, algorithm).await?;

    let mut response = (StatusCode::ACCEPTED, progress(name, id, 0)?).into_response();
    response
        .headers_mut()
        .insert(OCI_CHUNK_MIN_LENGTH, HeaderValue::from(MIN_PART_SIZE));
    Ok(response)
}

/// Whether the principal of `caller` may pull from repository `repo`,
/// whatever its token allows. The token service gives no token for a name
/// that is too long, so neither may it pull from one.
async fn may_pull(state: &AppState, caller: &Caller, repo: &RepoName) -> Result<bool, Error> {
    if repo.as_str().len() > state.max_name_len {
        return Ok(false);
    }
    let principal = match caller.name() {
        Some(name) => access::principal(state.db.pool(), name).await?,
        None => None,
    };
    let permissions = access::permissions(state.db.pool(), principal.as_ref(), repo).await?;
    Ok(permissions.has(Permission::Pull))
}

/// The repository that a `POST` asks to mount a blob from, if it asks for
/// a mount.
pub fn mount_source(request: &Request) -> Option<RepoName> {
    param(request, "mount")?;
    RepoName::parse(&param(request, "from")?)
}

/// Takes the body of a `POST` as the whole blob. It goes through a session
/// like any other upload, one that no client learns of: when the request
/// fails, the session is ended with it.
async fn push(
    state: &AppState,
    name: &RepoName,
    digest: &Digest,
    request: Request,
) -> Result<Response, Error> {
    let _slot = slot(state, has_body(&request)).await?;
    let id = Session::open(state.db.pool(), name, digest.algorithm()).await?;
    let claim = take_claim(state, name, id).await?;
    let closed = async {
        let session = Session::find(state.db.pool(), name, id).await?;
        session.close(state, request.into_body(), digest).await
    };
    let Err(failure) = closed.await else {
        return created(name, digest);
    };
    if failure.refused_by_store() {
        state.metrics.storage_refused.add(1);
    }
    end(state, id).await;
    claim.release(state.db.pool()).await;
    Err(failure)
}

/// Gives repository `name` the blob `digest` if repository `from` has it,
/// and returns whether it did. Nothing is copied: the repositories share
/// the object. A repository that has to be created for it needs a
/// namespace, or the error is `DENIED`.
async fn link(
    db: &PgPool,
    name: &RepoName,
    from: &RepoName,
    digest: &Digest,
) -> Result<bool, Error> {
    loop {
        let linked = sqlx::query!(
            r#"WITH source AS (
                   SELECT repo_blobs.digest
                   FROM repo_blobs JOIN repos ON repos.id = repo_blobs.repo_id
                   WHERE repos.name = $2 AND repo_blobs.digest = $3
               ), target AS (
                   -- The lock waits for garbage collection to be done
                   -- with the repository, which is not there if it was
                   -- removed.
                   SELECT id FROM repos WHERE name = $1 FOR KEY SHARE
               ), linked AS (
                   INSERT INTO repo_blobs (repo_id, digest)
                   SELECT target.id, source.digest FROM target, source
                   ON CONFLICT (repo_id, digest) DO UPDATE SET orphaned_at = NULL
                   WHERE repo_blobs.orphaned_at IS NOT NULL
               )
               SELECT EXISTS (SELECT FROM source) AS "found!",
                      EXISTS (SELECT FROM target) AS "has_repo!""#,
            name.as_str(),
            from.as_str(),
            digest.as_str()
        )
        .fetch_one(db)
        .await;
        let linked = match linked {
            Ok(linked) => linked,
            // The blob was deleted after the statement saw the link to it.
            Err(sqlx::Error::Database(err))
                if err.kind() == ErrorKind::ForeignKeyViolation
                    && err.constraint() == Some("repo_blobs_digest_fkey") =>
            {
                return Ok(false);
            }
            Err(err) => return Err(err.into()),
        };
        if !linked.found || linked.has_repo {
            return Ok(linked.found);
        }
        create_repo(db, name).await?;
    }
}

/// `GET /v2/<name>/blobs/uploads/<id>` tells how many bytes the session
/// has, which is where the next chunk has to start.
pub async fn status(state: &AppState, name: &RepoName, id: &str) -> Result<Response, Error> {
    let session = Session::find(state.db.pool(), name, parse_id(id)?).await?;
    Ok((
        StatusCode::NO_CONTENT,
        progress(name, session.id(), session.size())?,
    )
        .into_response())
}

/// `PATCH /v2/<name>/blobs/uploads/<id>` adds the body to the session. A
/// `Content-Range` has to start where the session ends, or the answer is
/// `416`. Without one, the body is taken as what comes next. When the
/// object store refuses to take the bytes, the answer is `DENIED` and the
/// session is gone.
pub async fn append(
    state: &AppState,
    name: &RepoName,
    id: &str,
    request: Request,
) -> Result<Response, Error> {
    let id = parse_id(id)?;
    let start = chunk_start(request.headers())?;
    let _slot = slot(state, has_body(&request)).await?;
    let claim = take_claim(state, name, id).await?;
    let appended = async {
        let mut session = Session::find(state.db.pool(), name, id).await?;
        check_order(name, &session, start)?;
        session.append(state, request.into_body()).await?;
        Ok(session.size())
    };
    let appended: Result<u64, Error> = appended.await;
    if let Err(failure) = &appended {
        end_if_refused(state, id, failure).await;
    }
    claim.release(state.db.pool()).await;
    Ok((StatusCode::ACCEPTED, progress(name, id, appended?)?).into_response())
}

/// `PUT /v2/<name>/blobs/uploads/<id>?digest=<digest>` adds the body, if
/// there is one, and makes the blob of the session. The blob has to have
/// the digest, or the answer is `DIGEST_INVALID` and the session is gone.
/// So is the session when the object store refuses to take the blob, and
/// the answer is `DENIED`.
pub async fn finish(
    state: &AppState,
    name: &RepoName,
    id: &str,
    request: Request,
) -> Result<Response, Error> {
    let id = parse_id(id)?;
    let digest = param(&request, "digest")
        .ok_or_else(|| Error::new(Code::DigestInvalid, "the request names no digest"))?;
    let digest = parse_digest(&digest)?;
    let start = chunk_start(request.headers())?;
    let _slot = slot(state, has_body(&request)).await?;
    let claim = take_claim(state, name, id).await?;
    let closed = async {
        let session = Session::find(state.db.pool(), name, id).await?;
        check_order(name, &session, start)?;
        session.close(state, request.into_body(), &digest).await
    };
    let Err(failure) = closed.await else {
        return created(name, &digest);
    };
    end_if_refused(state, id, &failure).await;
    claim.release(state.db.pool()).await;
    Err(failure)
}

/// `DELETE /v2/<name>/blobs/uploads/<id>` ends the session and discards
/// what it has taken.
pub async fn cancel(state: &AppState, name: &RepoName, id: &str) -> Result<Response, Error> {
    let id = parse_id(id)?;
    let claim = take_claim(state, name, id).await?;
    let discarded = async {
        let session = Session::find(state.db.pool(), name, id).await?;
        session.discard(state.db.pool(), &state.store).await?;
        Ok(())
    };
    let Err(failure): Result<(), Error> = discarded.await else {
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    claim.release(state.db.pool()).await;
    Err(failure)
}

/// Takes the id of a session as a client spells it. Anything but a UUID
/// names no session.
fn parse_id(id: &str) -> Result<Uuid, Error> {
    Uuid::try_parse(id).map_err(|_| claim::unknown())
}

/// Ends session `id` after its request failed with `failure`, if that is
/// because the object store refused a write, and counts the refusal. A
/// client starts the blob over after a failure, and a store that refused to
/// complete a multipart upload may have dropped the upload.
async fn end_if_refused(state: &AppState, id: Uuid, failure: &Error) {
    if failure.refused_by_store() {
        state.metrics.storage_refused.add(1);
        end(state, id).await;
    }
}

/// Ends session `id` and discards what it has taken, if it is still there.
/// A session that can't be ended now is left to the janitor.
async fn end(state: &AppState, id: Uuid) {
    let ended = async {
        if let Some(session) = Session::get(state.db.pool(), id).await? {
            session.discard(state.db.pool(), &state.store).await?;
        }
        anyhow::Ok(())
    };
    if let Err(err) = ended.await {
        warn!(
            cause = format!("{err:#}"),
            upload = %id,
            "couldn't end an upload session after its request failed"
        );
    }
}

async fn take_claim(state: &AppState, name: &RepoName, id: Uuid) -> Result<Claim, Error> {
    Claim::take(state.db.pool(), name, id, claim::LIFETIME, claim::RENEWAL).await
}

fn has_body(request: &Request) -> bool {
    !request.body().is_end_stream()
}

/// Waits for the turn of a request that brings bytes of a blob, and
/// returns what keeps its place until it is dropped. A request without a
/// body needs no turn.
async fn slot(state: &AppState, has_body: bool) -> Result<Option<OwnedSemaphorePermit>, Error> {
    if !has_body {
        return Ok(None);
    }
    take_slot(&state.uploads, SLOT_WAIT).await.map(Some)
}

/// Takes one of `slots` as soon as there is one. After `patience` without
/// one the error is `429`, which tells the client to come back later.
async fn take_slot(
    slots: &Arc<Semaphore>,
    patience: Duration,
) -> Result<OwnedSemaphorePermit, Error> {
    match timeout(patience, slots.clone().acquire_owned()).await {
        Ok(slot) => Ok(slot?),
        Err(_) => Err(Error::new(
            Code::TooManyRequests,
            "too many uploads are running: try again later",
        )
        .with_header(RETRY_AFTER, HeaderValue::from(patience.as_secs()))),
    }
}

/// The answer for a blob that the repository has now.
fn created(name: &RepoName, digest: &Digest) -> Result<Response, Error> {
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
    use tokio::time::{Instant, sleep};

    use super::*;

    fn headers(pairs: &[(HeaderName, &str)]) -> HeaderMap {
        pairs
            .iter()
            .map(|(name, value)| (name.clone(), HeaderValue::from_str(value).unwrap()))
            .collect()
    }

    #[tokio::test(start_paused = true)]
    async fn makes_a_request_wait_for_a_slot_and_refuses_it_in_the_end() {
        let slots = Arc::new(Semaphore::new(1));
        let held = take_slot(&slots, SLOT_WAIT).await.unwrap();

        let started = Instant::now();
        let error = take_slot(&slots, SLOT_WAIT).await.unwrap_err();
        assert_eq!(started.elapsed(), SLOT_WAIT);
        assert_eq!(
            (error.status(), error.code()),
            (StatusCode::TOO_MANY_REQUESTS, Code::TooManyRequests)
        );
        assert_eq!(error.into_response().headers()[RETRY_AFTER], "30");

        let waiting = tokio::spawn({
            let slots = slots.clone();
            async move {
                take_slot(&slots, SLOT_WAIT)
                    .await
                    .map(|_| started.elapsed())
            }
        });
        sleep(Duration::from_secs(20)).await;
        drop(held);
        assert_eq!(waiting.await.unwrap().unwrap(), Duration::from_secs(50));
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

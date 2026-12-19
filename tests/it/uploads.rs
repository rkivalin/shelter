//! Blob uploads: the ways clients push a blob, and what goes wrong on the
//! way.

use std::io;
use std::time::Duration;

use bytes::Bytes;
use futures_util::stream;
use reqwest::header::{CONNECTION, CONTENT_RANGE, LOCATION, RANGE};
use reqwest::{Body, Response, StatusCode};
use shelter::config::{Config, Secret};
use shelter::storage::{Key, MIN_PART_SIZE};
use sqlx::PgPool;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::time::timeout;
use uuid::Uuid;

use crate::common::{
    TestServer, content, dev_config, dev_store, eventually, failure, fed, held_up, read, sample,
    sha256, sha512, sweep,
};

const REPO: &str = "library/app";
const MIB: usize = 1024 * 1024;

/// The dev stack's configuration with the smallest parts there are, so
/// that a blob of a few megabytes takes several.
fn small_parts(db: &PgPool) -> Config {
    let mut config = dev_config(db);
    config.storage.part_size = MIN_PART_SIZE;
    config
}

/// The configuration of [`small_parts`] with a secret key that the object
/// store doesn't know, so that it refuses every write, as a full bucket
/// does.
fn refused(db: &PgPool) -> Config {
    let mut config = small_parts(db);
    config.storage.credentials.secret_access_key = Secret::new("0".repeat(64));
    config
}

/// A body that is sent in pieces, with no `Content-Length`.
fn streamed(data: &[u8]) -> Body {
    let pieces: Vec<io::Result<Bytes>> = data
        .chunks(64 * 1024)
        .map(|piece| Ok(Bytes::copy_from_slice(piece)))
        .collect();
    Body::wrap_stream(stream::iter(pieces))
}

async fn post(server: &TestServer, repo: &str, query: &str) -> Response {
    server
        .client()
        .post(format!("{}/v2/{repo}/blobs/uploads/{query}", server.url))
        .send()
        .await
        .unwrap()
}

/// Opens a session and returns its location.
async fn start(server: &TestServer, repo: &str) -> String {
    let response = post(server, repo, "").await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    location_of(&response)
}

fn location_of(response: &Response) -> String {
    response.headers()[LOCATION].to_str().unwrap().to_owned()
}

async fn patch(server: &TestServer, location: &str, body: impl Into<Body>) -> Response {
    server
        .client()
        .patch(format!("{}{location}", server.url))
        .body(body)
        .send()
        .await
        .unwrap()
}

/// Sends a chunk with the `Content-Range` of bytes `first..first + len`.
async fn patch_at(server: &TestServer, location: &str, first: usize, chunk: &[u8]) -> Response {
    server
        .client()
        .patch(format!("{}{location}", server.url))
        .header(CONTENT_RANGE, range(first, chunk))
        .body(chunk.to_vec())
        .send()
        .await
        .unwrap()
}

async fn put(server: &TestServer, location: &str, digest: &str, body: impl Into<Body>) -> Response {
    server
        .client()
        .put(format!("{}{location}?digest={digest}", server.url))
        .body(body)
        .send()
        .await
        .unwrap()
}

async fn put_at(
    server: &TestServer,
    location: &str,
    digest: &str,
    first: usize,
    chunk: &[u8],
) -> Response {
    server
        .client()
        .put(format!("{}{location}?digest={digest}", server.url))
        .header(CONTENT_RANGE, range(first, chunk))
        .body(chunk.to_vec())
        .send()
        .await
        .unwrap()
}

fn range(first: usize, chunk: &[u8]) -> String {
    format!("{first}-{}", first + chunk.len() - 1)
}

/// Sends `data` as a whole blob in the `POST` that would open a session.
async fn post_blob(
    server: &TestServer,
    repo: &str,
    digest: &str,
    data: impl Into<Body>,
) -> Response {
    server
        .client()
        .post(format!(
            "{}/v2/{repo}/blobs/uploads/?digest={digest}",
            server.url
        ))
        .body(data)
        .send()
        .await
        .unwrap()
}

async fn get(server: &TestServer, location: &str) -> Response {
    let request = server.client().get(format!("{}{location}", server.url));
    request.send().await.unwrap()
}

async fn delete(server: &TestServer, location: &str) -> Response {
    let request = server.client().delete(format!("{}{location}", server.url));
    request.send().await.unwrap()
}

/// Sends a request the way a client does that reads nothing of the answer
/// until all of the request is out, and returns the answer up to its body.
async fn send_then_read(server: &TestServer, head: &str, body: &[u8]) -> io::Result<String> {
    let address = server.url.strip_prefix("http://").unwrap();
    let mut stream = TcpStream::connect(address).await?;
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body).await?;
    let mut stream = BufReader::new(stream);
    let mut answer = String::new();
    while !answer.ends_with("\r\n\r\n") {
        if stream.read_line(&mut answer).await? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
    }
    Ok(answer)
}

fn id_of(location: &str) -> Uuid {
    Uuid::try_parse(location.rsplit('/').next().unwrap()).unwrap()
}

/// What the database has of a session.
#[derive(Debug, PartialEq)]
struct Session {
    size: usize,
    algorithm: String,
    multipart: Option<(String, String)>,
    parts: Vec<usize>,
    rest: Option<String>,
}

async fn session(db: &PgPool, location: &str) -> Option<Session> {
    let id = id_of(location);
    let row = sqlx::query!(
        "SELECT size, algorithm, multipart_key, multipart_id, rest_key FROM uploads WHERE id = $1",
        id
    )
    .fetch_optional(db)
    .await
    .unwrap()?;
    let parts = sqlx::query_scalar!(
        "SELECT size FROM upload_parts WHERE upload_id = $1 ORDER BY number",
        id
    )
    .fetch_all(db)
    .await
    .unwrap();
    Some(Session {
        size: row.size as usize,
        algorithm: row.algorithm,
        multipart: row.multipart_key.zip(row.multipart_id),
        parts: parts.into_iter().map(|size| size as usize).collect(),
        rest: row.rest_key,
    })
}

/// The number of sessions there are.
async fn sessions(db: &PgPool) -> i64 {
    sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM uploads"#)
        .fetch_one(db)
        .await
        .unwrap()
}

/// Whether a request has the session to itself.
async fn is_claimed(db: &PgPool, location: &str) -> bool {
    sqlx::query_scalar!(
        r#"SELECT coalesce(claimed_until > now(), false) AS "claimed!" FROM uploads WHERE id = $1"#,
        id_of(location)
    )
    .fetch_one(db)
    .await
    .unwrap()
}

/// Whether the store still takes parts for a multipart upload.
async fn takes_parts(multipart: &(String, String)) -> bool {
    let (key, upload) = multipart;
    let key = Key::parse(key).unwrap();
    let part = Bytes::from_static(b"more");
    dev_store().put_part(&key, upload, 2, part).await.is_ok()
}

/// The size and the object key of a blob.
async fn blob(db: &PgPool, digest: &str) -> Option<(usize, String)> {
    sqlx::query!(
        "SELECT size, storage_key FROM blobs WHERE digest = $1",
        digest
    )
    .fetch_optional(db)
    .await
    .unwrap()
    .map(|row| (row.size as usize, row.storage_key))
}

async fn is_linked(db: &PgPool, repo: &str, digest: &str) -> bool {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (
               SELECT FROM repo_blobs JOIN repos ON repos.id = repo_blobs.repo_id
               WHERE repos.name = $1 AND repo_blobs.digest = $2 AND orphaned_at IS NULL
           ) AS "linked!""#,
        repo,
        digest
    )
    .fetch_one(db)
    .await
    .unwrap()
}

/// The keys in the deletion queue, in order.
async fn queue(db: &PgPool) -> Vec<String> {
    sqlx::query_scalar!("SELECT storage_key FROM deletions ORDER BY storage_key")
        .fetch_all(db)
        .await
        .unwrap()
}

fn sorted<const N: usize>(keys: [&String; N]) -> Vec<String> {
    let mut keys = keys.map(String::clone).to_vec();
    keys.sort();
    keys
}

async fn object(key: &str) -> Vec<u8> {
    read(&dev_store(), &Key::parse(key).unwrap(), None)
        .await
        .unwrap()
}

#[sqlx::test(migrations = false)]
async fn takes_a_blob_in_one_patch_and_an_empty_put(db: PgPool) {
    let server = TestServer::start(&db).await;
    let data = content(1, 100_000);
    let digest = sha256(&data);

    let response = post(&server, REPO, "").await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(response.headers()[RANGE], "0-0");
    assert_eq!(response.headers()["oci-chunk-min-length"], "5242880");
    assert_eq!(
        response.headers()["docker-distribution-api-version"],
        "registry/2.0"
    );
    let location = location_of(&response);
    assert_eq!(
        location,
        format!("/v2/library/app/blobs/uploads/{}", id_of(&location))
    );
    assert_eq!(
        session(&db, &location).await.unwrap(),
        Session {
            size: 0,
            algorithm: "sha256".to_owned(),
            multipart: None,
            parts: vec![],
            rest: None,
        }
    );

    let response = patch(&server, &location, streamed(&data)).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(response.headers()[LOCATION], location.as_str());
    assert_eq!(response.headers()[RANGE], "0-99999");
    let stored = session(&db, &location).await.unwrap();
    assert_eq!((stored.size, &stored.multipart), (100_000, &None));
    let rest = stored.rest.unwrap();
    assert!(object(&rest).await == data);

    let response = put(&server, &location, &digest, "").await;
    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(
        response.headers()[LOCATION],
        format!("/v2/library/app/blobs/{digest}").as_str()
    );
    assert_eq!(response.headers()["docker-content-digest"], digest.as_str());
    assert_eq!(response.text().await.unwrap(), "");

    assert_eq!(blob(&db, &digest).await, Some((100_000, rest)));
    assert!(is_linked(&db, REPO, &digest).await);
    assert_eq!(session(&db, &location).await, None);
    assert!(queue(&db).await.is_empty());
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn takes_a_blob_in_the_put_that_follows_the_post(db: PgPool) {
    let server = TestServer::start(&db).await;
    let data = content(2, 100_000);
    let digest = sha256(&data);
    let location = start(&server, REPO).await;

    let response = put(&server, &location, &digest, data.clone()).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(response.headers()["docker-content-digest"], digest.as_str());

    let (size, key) = blob(&db, &digest).await.unwrap();
    assert_eq!(size, 100_000);
    assert!(object(&key).await == data);
    assert!(is_linked(&db, REPO, &digest).await);
    assert_eq!(session(&db, &location).await, None);
    assert!(queue(&db).await.is_empty());
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn takes_a_blob_in_small_chunks(db: PgPool) {
    let server = TestServer::start(&db).await;
    let data = content(3, 3000);
    let digest = sha256(&data);
    let location = start(&server, REPO).await;

    let mut rests = Vec::new();
    for first in [0, 1000] {
        let end = first + 1000;
        let response = patch_at(&server, &location, first, &data[first..end]).await;
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        assert_eq!(response.headers()[LOCATION], location.as_str());
        assert_eq!(response.headers()[RANGE], format!("0-{}", end - 1).as_str());

        let stored = session(&db, &location).await.unwrap();
        assert_eq!((stored.size, &stored.multipart), (end, &None));
        let rest = stored.rest.unwrap();
        assert_eq!(object(&rest).await, &data[..end]);
        rests.push(rest);
    }
    assert_eq!(queue(&db).await, [rests[0].as_str()]);

    let response = put_at(&server, &location, &digest, 2000, &data[2000..]).await;
    assert_eq!(response.status(), StatusCode::CREATED);

    let (size, key) = blob(&db, &digest).await.unwrap();
    assert_eq!(size, 3000);
    assert_eq!(object(&key).await, data);
    assert_eq!(queue(&db).await, sorted([&rests[0], &rests[1]]));
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn leaves_a_session_as_it_is_when_a_request_brings_nothing(db: PgPool) {
    let server = TestServer::start(&db).await;
    let data = content(4, 1000);
    let digest = sha256(&data);
    let location = start(&server, REPO).await;

    let response = patch(&server, &location, "").await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(response.headers()[RANGE], "0-0");
    assert_eq!(session(&db, &location).await.unwrap().rest, None);

    patch(&server, &location, data.clone()).await;
    let stored = session(&db, &location).await.unwrap();
    let response = patch(&server, &location, "").await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(response.headers()[RANGE], "0-999");
    assert_eq!(session(&db, &location).await.unwrap(), stored);

    let response = put(&server, &location, &digest, "").await;
    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(blob(&db, &digest).await, Some((1000, stored.rest.unwrap())));
    assert!(queue(&db).await.is_empty());
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn stores_an_empty_blob(db: PgPool) {
    let server = TestServer::start(&db).await;
    let digest = sha256(b"");
    let location = start(&server, REPO).await;

    let response = put(&server, &location, &digest, "").await;
    assert_eq!(response.status(), StatusCode::CREATED);

    let (size, key) = blob(&db, &digest).await.unwrap();
    assert_eq!(size, 0);
    assert_eq!(object(&key).await, b"");
    assert!(is_linked(&db, REPO, &digest).await);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn uploads_a_large_blob_in_parts(db: PgPool) {
    let server = TestServer::start_with(small_parts(&db)).await;
    let data = content(5, 17 * MIB + 7);
    let digest = sha256(&data);
    let location = start(&server, REPO).await;

    let response = patch(&server, &location, streamed(&data)).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(
        response.headers()[RANGE],
        format!("0-{}", data.len() - 1).as_str()
    );
    let stored = session(&db, &location).await.unwrap();
    assert_eq!(stored.size, data.len());
    assert_eq!(stored.parts, [5 * MIB, 5 * MIB, 7 * MIB + 7]);
    assert_eq!(stored.rest, None);
    let (multipart_key, _) = stored.multipart.unwrap();

    let response = put(&server, &location, &digest, "").await;
    assert_eq!(response.status(), StatusCode::CREATED);

    assert_eq!(
        blob(&db, &digest).await,
        Some((data.len(), multipart_key.clone()))
    );
    assert!(object(&multipart_key).await == data);
    assert!(is_linked(&db, REPO, &digest).await);
    assert_eq!(session(&db, &location).await, None);
    assert!(queue(&db).await.is_empty());
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn ends_a_multipart_upload_with_what_is_left(db: PgPool) {
    let server = TestServer::start_with(small_parts(&db)).await;
    let data = content(6, 6 * MIB + 2000);
    let (parted, rested) = (6 * MIB, 6 * MIB + 1000);

    // The rest object as it is, then the rest object and a last chunk.
    for last_chunk in [1000, 2000] {
        let data = &data[..6 * MIB + last_chunk];
        let digest = sha256(data);
        let location = start(&server, REPO).await;
        patch(&server, &location, data[..parted].to_vec()).await;
        let response = patch_at(&server, &location, parted, &data[parted..rested]).await;
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        let stored = session(&db, &location).await.unwrap();
        assert_eq!((stored.size, &stored.parts), (rested, &vec![6 * MIB]));
        let rest = stored.rest.unwrap();
        assert_eq!(object(&rest).await, &data[parted..rested]);
        let (multipart_key, _) = stored.multipart.unwrap();

        let response = put(&server, &location, &digest, data[rested..].to_vec()).await;
        assert_eq!(response.status(), StatusCode::CREATED);

        assert_eq!(
            blob(&db, &digest).await,
            Some((data.len(), multipart_key.clone()))
        );
        assert!(object(&multipart_key).await == data);
        assert!(queue(&db).await.contains(&rest));
        assert_eq!(session(&db, &location).await, None);
    }
    assert_eq!(queue(&db).await.len(), 2);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn turns_a_rest_object_into_a_part_when_enough_follows(db: PgPool) {
    let server = TestServer::start_with(small_parts(&db)).await;
    let data = content(7, 5 * MIB + 1000);
    let digest = sha256(&data);
    let location = start(&server, REPO).await;

    patch(&server, &location, data[..1000].to_vec()).await;
    let rest = session(&db, &location).await.unwrap().rest.unwrap();

    let response = patch_at(&server, &location, 1000, &data[1000..]).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let stored = session(&db, &location).await.unwrap();
    assert_eq!(stored.parts, [5 * MIB + 1000]);
    assert_eq!(stored.rest, None);
    assert_eq!(queue(&db).await, [rest.as_str()]);

    let response = put(&server, &location, &digest, "").await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let (_, key) = blob(&db, &digest).await.unwrap();
    assert!(object(&key).await == data);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn refuses_a_chunk_that_is_out_of_order(db: PgPool) {
    let server = TestServer::start(&db).await;
    let data = content(8, 10);
    let digest = sha256(&data);
    let location = start(&server, REPO).await;
    let out_of_order = (
        StatusCode::RANGE_NOT_SATISFIABLE,
        "BLOB_UPLOAD_INVALID".to_owned(),
    );

    let response = patch_at(&server, &location, 5, &data[5..]).await;
    assert_eq!(response.headers()[LOCATION], location.as_str());
    assert_eq!(response.headers()[RANGE], "0-0");
    assert_eq!(failure(response).await, out_of_order);

    let response = patch_at(&server, &location, 0, &data[..5]).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);

    for first in [0, 6] {
        let response = patch_at(&server, &location, first, &data[first..]).await;
        assert_eq!(response.headers()[RANGE], "0-4");
        assert_eq!(failure(response).await, out_of_order);
        let response = put_at(&server, &location, &digest, first, &data[first..]).await;
        assert_eq!(response.headers()[RANGE], "0-4");
        assert_eq!(failure(response).await, out_of_order);
    }
    assert_eq!(session(&db, &location).await.unwrap().size, 5);

    let response = put_at(&server, &location, &digest, 5, &data[5..]).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let (_, key) = blob(&db, &digest).await.unwrap();
    assert_eq!(object(&key).await, data);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn discards_an_upload_that_does_not_have_the_digest_it_is_closed_with(db: PgPool) {
    let server = TestServer::start_with(small_parts(&db)).await;
    let wrong_digest = sha256(b"something else");
    let digest_invalid = (StatusCode::BAD_REQUEST, "DIGEST_INVALID".to_owned());
    let unknown = (StatusCode::NOT_FOUND, "BLOB_UPLOAD_UNKNOWN".to_owned());

    let data = content(9, 1000);
    let location = start(&server, REPO).await;
    patch(&server, &location, data.clone()).await;
    let rest = session(&db, &location).await.unwrap().rest.unwrap();
    let response = put(&server, &location, &wrong_digest, "").await;
    assert_eq!(failure(response).await, digest_invalid);
    assert_eq!(session(&db, &location).await, None);
    assert_eq!(queue(&db).await, [rest.as_str()]);
    let response = put(&server, &location, &sha256(&data), "").await;
    assert_eq!(failure(response).await, unknown);

    let data = content(10, 5 * MIB);
    let location = start(&server, REPO).await;
    patch(&server, &location, data).await;
    let multipart = session(&db, &location).await.unwrap().multipart.unwrap();
    let response = put(&server, &location, &wrong_digest, "one more chunk").await;
    assert_eq!(failure(response).await, digest_invalid);
    assert_eq!(session(&db, &location).await, None);
    assert!(!takes_parts(&multipart).await);

    assert_eq!(blob(&db, &wrong_digest).await, None);
    assert_eq!(queue(&db).await, [rest.as_str()]);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn keeps_the_object_that_a_blob_already_has(db: PgPool) {
    let server = TestServer::start(&db).await;
    let data = content(11, 1000);
    let digest = sha256(&data);

    let location = start(&server, REPO).await;
    put(&server, &location, &digest, data.clone()).await;
    let first = blob(&db, &digest).await.unwrap();

    let location = start(&server, "library/other").await;
    patch(&server, &location, data.clone()).await;
    let second = session(&db, &location).await.unwrap().rest.unwrap();
    let response = put(&server, &location, &digest, "").await;
    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(blob(&db, &digest).await.unwrap(), first);
    assert!(is_linked(&db, REPO, &digest).await);
    assert!(is_linked(&db, "library/other", &digest).await);
    assert_eq!(queue(&db).await, [second.as_str()]);

    sqlx::query!("UPDATE repo_blobs SET orphaned_at = now()")
        .execute(&db)
        .await
        .unwrap();
    assert!(!is_linked(&db, REPO, &digest).await);
    let location = start(&server, REPO).await;
    let response = put(&server, &location, &digest, data).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(blob(&db, &digest).await.unwrap(), first);
    assert!(is_linked(&db, REPO, &digest).await);
    assert!(!is_linked(&db, "library/other", &digest).await);
    assert_eq!(queue(&db).await.len(), 2);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn keeps_its_own_object_when_the_blob_it_repeats_is_deleted_meanwhile(db: PgPool) {
    let server = TestServer::start(&db).await;
    let data = content(12, 1000);
    let digest = sha256(&data);
    let unlinked = Key::random();
    sqlx::query!(
        "INSERT INTO blobs (digest, size, storage_key) VALUES ($1, 1000, $2)",
        digest,
        unlinked.as_str()
    )
    .execute(&db)
    .await
    .unwrap();
    let location = start(&server, REPO).await;
    patch(&server, &location, data.clone()).await;
    let own = session(&db, &location).await.unwrap().rest.unwrap();

    let mut collector = db.begin().await.unwrap();
    sqlx::query!("SELECT FROM blobs WHERE digest = $1 FOR UPDATE", digest)
        .execute(&mut *collector)
        .await
        .unwrap();
    let collect = async {
        held_up(&db).await;
        sqlx::query!("DELETE FROM blobs WHERE digest = $1", digest)
            .execute(&mut *collector)
            .await
            .unwrap();
        collector.commit().await.unwrap();
    };
    let (response, ()) = tokio::join!(put(&server, &location, &digest, ""), collect);
    assert_eq!(response.status(), StatusCode::CREATED);

    assert_eq!(blob(&db, &digest).await, Some((1000, own)));
    assert!(is_linked(&db, REPO, &digest).await);
    assert!(queue(&db).await.is_empty());
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn hashes_a_blob_with_the_algorithm_the_post_names(db: PgPool) {
    let server = TestServer::start(&db).await;
    let data = content(13, 1000);

    let response = post(&server, REPO, "?digest-algorithm=sha512").await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let location = location_of(&response);
    assert_eq!(session(&db, &location).await.unwrap().algorithm, "sha512");
    patch(&server, &location, data[..500].to_vec()).await;
    let response = put(&server, &location, &sha512(&data), data[500..].to_vec()).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(
        response.headers()["docker-content-digest"],
        sha512(&data).as_str()
    );
    let (_, key) = blob(&db, &sha512(&data)).await.unwrap();
    assert_eq!(object(&key).await, data);

    let response = post(&server, REPO, "?digest-algorithm=sha256").await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(
        session(&db, &location_of(&response))
            .await
            .unwrap()
            .algorithm,
        "sha256"
    );

    let response = post(&server, REPO, "?digest-algorithm=md5").await;
    assert_eq!(
        failure(response).await,
        (StatusCode::BAD_REQUEST, "DIGEST_INVALID".to_owned())
    );
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn hashes_with_the_algorithm_of_the_digest_that_closes_a_session_with_no_bytes(db: PgPool) {
    let server = TestServer::start_with(small_parts(&db)).await;
    let data = content(14, 12 * MIB);
    let digest = sha512(&data);

    let location = start(&server, REPO).await;
    let response = put(
        &server,
        &location,
        &sha512(&data[..1000]),
        data[..1000].to_vec(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let response = post(&server, REPO, "?digest-algorithm=sha512").await;
    let location = location_of(&response);
    let response = put(
        &server,
        &location,
        &sha256(&data[..1000]),
        data[..1000].to_vec(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    assert!(queue(&db).await.is_empty());

    // The row has to say so once a part is counted, for the request that
    // goes on after this one.
    let location = start(&server, REPO).await;
    let (pieces, body) = fed();
    let request = server
        .client()
        .put(format!("{}{location}?digest={digest}", server.url))
        .body(body)
        .send();
    let cut_off = async {
        let sent = Bytes::copy_from_slice(&data[..11 * MIB]);
        pieces.send(Ok(sent)).await.unwrap();
        eventually("the server never counted the first part", async || {
            session(&db, &location).await.unwrap().size > 0
        })
        .await;
        pieces.send(Err(io::Error::other("cut off"))).await.unwrap();
    };
    let (response, ()) = tokio::join!(request, cut_off);
    assert!(response.is_err());
    eventually("the request never let go of the session", async || {
        !is_claimed(&db, &location).await
    })
    .await;
    let stored = session(&db, &location).await.unwrap();
    assert_eq!(
        (stored.size, stored.algorithm.as_str()),
        (5 * MIB, "sha512")
    );

    let response = put_at(&server, &location, &digest, 5 * MIB, &data[5 * MIB..]).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let (size, key) = blob(&db, &digest).await.unwrap();
    assert_eq!(size, data.len());
    assert!(object(&key).await == data);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn reads_a_blob_back_to_check_a_digest_of_the_other_algorithm(db: PgPool) {
    let server = TestServer::start_with(small_parts(&db)).await;
    let data = content(15, 5 * MIB + 1500);

    // The rest object as it is.
    let whole = &data[..1000];
    let location = start(&server, REPO).await;
    patch(&server, &location, whole.to_vec()).await;
    let rest = session(&db, &location).await.unwrap().rest.unwrap();
    let response = put(&server, &location, &sha512(whole), "").await;
    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(
        response.headers()["docker-content-digest"],
        sha512(whole).as_str()
    );
    assert_eq!(blob(&db, &sha512(whole)).await, Some((1000, rest)));
    assert_eq!(session(&db, &location).await, None);
    assert!(queue(&db).await.is_empty());

    // The rest object and a last chunk, in a new object.
    let whole = &data[..1500];
    let location = start(&server, REPO).await;
    patch(&server, &location, whole[..1000].to_vec()).await;
    let rest = session(&db, &location).await.unwrap().rest.unwrap();
    let response = put(&server, &location, &sha512(whole), whole[1000..].to_vec()).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let (size, key) = blob(&db, &sha512(whole)).await.unwrap();
    assert_eq!(size, 1500);
    assert_eq!(object(&key).await, whole);
    assert_eq!(queue(&db).await, [rest.as_str()]);

    // A multipart upload.
    let location = start(&server, REPO).await;
    patch(&server, &location, data[..5 * MIB].to_vec()).await;
    let (multipart_key, _) = session(&db, &location).await.unwrap().multipart.unwrap();
    let response = put(&server, &location, &sha512(&data), data[5 * MIB..].to_vec()).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(
        blob(&db, &sha512(&data)).await,
        Some((data.len(), multipart_key.clone()))
    );
    assert!(object(&multipart_key).await == data);
    assert_eq!(queue(&db).await.len(), 1);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn deletes_the_object_it_read_back_when_the_digest_is_not_its_own(db: PgPool) {
    let server = TestServer::start_with(small_parts(&db)).await;
    let data = content(21, 5 * MIB);
    let wrong_digest = sha512(b"something else");
    let digest_invalid = (StatusCode::BAD_REQUEST, "DIGEST_INVALID".to_owned());

    let location = start(&server, REPO).await;
    patch(&server, &location, data[..1000].to_vec()).await;
    let rest = session(&db, &location).await.unwrap().rest.unwrap();
    let response = put(&server, &location, &wrong_digest, "").await;
    assert_eq!(failure(response).await, digest_invalid);
    assert_eq!(session(&db, &location).await, None);
    assert_eq!(queue(&db).await, [rest.as_str()]);

    let location = start(&server, REPO).await;
    patch(&server, &location, data[..1000].to_vec()).await;
    let second_rest = session(&db, &location).await.unwrap().rest.unwrap();
    let response = put(&server, &location, &wrong_digest, "a last chunk").await;
    assert_eq!(failure(response).await, digest_invalid);
    assert_eq!(session(&db, &location).await, None);
    let queued = queue(&db).await;
    assert_eq!(queued.len(), 3);
    assert!(queued.contains(&second_rest));

    let location = start(&server, REPO).await;
    patch(&server, &location, data.clone()).await;
    let (multipart_key, _) = session(&db, &location).await.unwrap().multipart.unwrap();
    let response = put(&server, &location, &wrong_digest, "").await;
    assert_eq!(failure(response).await, digest_invalid);
    assert_eq!(session(&db, &location).await, None);
    assert!(queue(&db).await.contains(&multipart_key));
    assert!(object(&multipart_key).await == data);

    assert_eq!(blob(&db, &wrong_digest).await, None);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn takes_a_blob_in_the_post_alone(db: PgPool) {
    let server = TestServer::start_with(small_parts(&db)).await;

    for (data, digest) in [
        (content(22, 100_000), sha256(&content(22, 100_000))),
        (content(23, 1000), sha512(&content(23, 1000))),
        (content(24, 11 * MIB), sha256(&content(24, 11 * MIB))),
        (vec![], sha256(b"")),
    ] {
        let response = post_blob(&server, REPO, &digest, streamed(&data)).await;
        assert_eq!(response.status(), StatusCode::CREATED);
        assert_eq!(
            response.headers()[LOCATION],
            format!("/v2/library/app/blobs/{digest}").as_str()
        );
        assert_eq!(response.headers()["docker-content-digest"], digest.as_str());
        assert_eq!(response.text().await.unwrap(), "");

        let (size, key) = blob(&db, &digest).await.unwrap();
        assert_eq!(size, data.len());
        assert!(object(&key).await == data);
        assert!(is_linked(&db, REPO, &digest).await);
    }
    assert_eq!(sessions(&db).await, 0);
    assert!(queue(&db).await.is_empty());
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn leaves_no_session_behind_a_post_that_fails_to_bring_its_blob(db: PgPool) {
    let server = TestServer::start_with(small_parts(&db)).await;
    let data = content(25, 11 * MIB);
    let digest_invalid = (StatusCode::BAD_REQUEST, "DIGEST_INVALID".to_owned());

    let response = post_blob(&server, REPO, &sha256(b"something else"), "a blob").await;
    assert_eq!(failure(response).await, digest_invalid);
    let response = post_blob(&server, REPO, "sha256:0123", "a blob").await;
    assert_eq!(failure(response).await, digest_invalid);
    let response = post_blob(&server, REPO, &sha256(b"a blob"), "").await;
    assert_eq!(failure(response).await, digest_invalid);
    assert_eq!(sessions(&db).await, 0);

    let (pieces, body) = fed();
    let request = server
        .client()
        .post(format!(
            "{}/v2/{REPO}/blobs/uploads/?digest={}",
            server.url,
            sha256(&data)
        ))
        .body(body)
        .send();
    let cut_off = async {
        pieces.send(Ok(data.clone().into())).await.unwrap();
        eventually("the server never counted the first part", async || {
            sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM upload_parts"#)
                .fetch_one(&db)
                .await
                .unwrap()
                > 0
        })
        .await;
        let multipart =
            sqlx::query!(r#"SELECT multipart_key AS "key!", multipart_id AS "id!" FROM uploads"#)
                .fetch_one(&db)
                .await
                .unwrap();
        pieces.send(Err(io::Error::other("cut off"))).await.unwrap();
        (multipart.key, multipart.id)
    };
    let (response, multipart) = tokio::join!(request, cut_off);
    assert!(response.is_err());
    eventually("the session of the request was never ended", async || {
        sessions(&db).await == 0
    })
    .await;
    assert!(!takes_parts(&multipart).await);

    assert_eq!(blob(&db, &sha256(&data)).await, None);
    assert!(queue(&db).await.is_empty());
}

#[sqlx::test(migrations = false)]
async fn answers_denied_and_ends_the_session_when_the_store_refuses_a_write(db: PgPool) {
    let server = TestServer::start_with(refused(&db)).await;
    let denied = (StatusCode::FORBIDDEN, "DENIED".to_owned());
    let small = content(26, 1000);
    let large = content(27, 6 * MIB);

    let response = post_blob(&server, REPO, &sha256(&small), small.clone()).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response.text().await.unwrap(),
        r#"{"errors":[{"code":"DENIED","message":"the registry's storage refused the upload: it may be full"}]}"#
    );
    for data in [&small, &large] {
        let location = start(&server, REPO).await;
        let response = patch(&server, &location, data.clone()).await;
        assert_eq!(failure(response).await, denied);
        assert_eq!(session(&db, &location).await, None);
    }
    let location = start(&server, REPO).await;
    let response = put(&server, &location, &sha256(&large), large.clone()).await;
    assert_eq!(failure(response).await, denied);
    assert_eq!(sessions(&db).await, 0);

    let metrics = server.metrics().await;
    let refused = sample(&metrics, "shelter_storage_writes_refused_total");
    assert_eq!(refused, Some(4.0));
    assert!(queue(&db).await.is_empty());
}

#[sqlx::test(migrations = false)]
async fn answers_denied_when_the_store_refuses_to_end_a_session_too(db: PgPool) {
    let server = TestServer::start_with(small_parts(&db)).await;
    let refusing = TestServer::start_with(refused(&db)).await;
    let data = content(28, 6 * MIB);
    let digest = sha256(&data);
    let location = start(&server, REPO).await;
    let response = patch(&server, &location, data.clone()).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);

    let response = put(&refusing, &location, &digest, "").await;
    assert_eq!(
        failure(response).await,
        (StatusCode::FORBIDDEN, "DENIED".to_owned())
    );
    let stored = session(&db, &location).await.unwrap();
    assert_eq!(stored.parts, [6 * MIB]);
    assert!(takes_parts(&stored.multipart.unwrap()).await);
    assert!(!is_claimed(&db, &location).await);

    let response = put(&server, &location, &digest, "").await;
    assert_eq!(response.status(), StatusCode::CREATED);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn mounts_a_blob_that_another_repository_has(db: PgPool) {
    let server = TestServer::start(&db).await;
    let data = content(26, 1000);
    let digest = sha512(&data);
    let response = post_blob(&server, "library/other", &digest, data).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let stored = blob(&db, &digest).await.unwrap();

    for target in [REPO, "library/new", REPO, "library/other"] {
        let query = format!("?mount={digest}&from=library/other");
        let response = post(&server, target, &query).await;
        assert_eq!(response.status(), StatusCode::CREATED, "{target}");
        assert_eq!(
            response.headers()[LOCATION],
            format!("/v2/{target}/blobs/{digest}").as_str()
        );
        assert_eq!(response.headers()["docker-content-digest"], digest.as_str());
        assert_eq!(response.text().await.unwrap(), "");
        assert!(is_linked(&db, target, &digest).await, "{target}");
    }
    assert_eq!(blob(&db, &digest).await.unwrap(), stored);
    assert_eq!(sessions(&db).await, 0);

    // A mount tells that the blob is in use, as a push of it does.
    sqlx::query!("UPDATE repo_blobs SET orphaned_at = now()")
        .execute(&db)
        .await
        .unwrap();
    let query = format!("?mount={digest}&from=library/other");
    let response = post(&server, REPO, &query).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    assert!(is_linked(&db, REPO, &digest).await);
    assert!(!is_linked(&db, "library/other", &digest).await);
    assert!(queue(&db).await.is_empty());
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn opens_a_session_for_a_blob_it_can_not_mount(db: PgPool) {
    let server = TestServer::start(&db).await;
    let data = content(27, 1000);
    let digest = sha512(&data);
    let response = post_blob(&server, "library/other", &digest, data.clone()).await;
    assert_eq!(response.status(), StatusCode::CREATED);

    for (query, algorithm) in [
        (format!("?mount={digest}&from=library/empty"), "sha512"),
        (format!("?mount={digest}&from=Library/Other"), "sha512"),
        (format!("?mount={digest}"), "sha512"),
        (
            format!("?mount={}&from=library/other", sha256(&data)),
            "sha256",
        ),
        (
            format!("?mount={digest}&from=library/empty&digest-algorithm=sha256"),
            "sha256",
        ),
    ] {
        let response = post(&server, REPO, &query).await;
        assert_eq!(response.status(), StatusCode::ACCEPTED, "{query}");
        assert_eq!(response.headers()["oci-chunk-min-length"], "5242880");
        let stored = session(&db, &location_of(&response)).await.unwrap();
        assert_eq!((stored.size, stored.algorithm.as_str()), (0, algorithm));
    }
    assert!(!is_linked(&db, REPO, &digest).await);

    let response = post(&server, REPO, "?mount=sha256:0123&from=library/other").await;
    assert_eq!(
        failure(response).await,
        (StatusCode::BAD_REQUEST, "DIGEST_INVALID".to_owned())
    );

    let response = server
        .client()
        .post(format!("{}/v2/{REPO}/blobs/uploads", server.url))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn opens_a_session_when_the_blob_to_mount_is_deleted_meanwhile(db: PgPool) {
    let server = TestServer::start(&db).await;
    let data = content(28, 1000);
    let digest = sha256(&data);
    let response = post_blob(&server, "library/other", &digest, data).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let (_, key) = blob(&db, &digest).await.unwrap();
    start(&server, REPO).await;

    let mut collector = db.begin().await.unwrap();
    sqlx::query!("SELECT FROM blobs WHERE digest = $1 FOR UPDATE", digest)
        .execute(&mut *collector)
        .await
        .unwrap();
    let collect = async {
        held_up(&db).await;
        sqlx::query!("DELETE FROM repo_blobs WHERE digest = $1", digest)
            .execute(&mut *collector)
            .await
            .unwrap();
        sqlx::query!("DELETE FROM blobs WHERE digest = $1", digest)
            .execute(&mut *collector)
            .await
            .unwrap();
        collector.commit().await.unwrap();
    };
    let query = format!("?mount={digest}&from=library/other");
    let (response, ()) = tokio::join!(post(&server, REPO, &query), collect);
    assert_eq!(response.status(), StatusCode::ACCEPTED);

    assert_eq!(session(&db, &location_of(&response)).await.unwrap().size, 0);
    assert!(!is_linked(&db, REPO, &digest).await);
    dev_store()
        .delete(&Key::parse(&key).unwrap())
        .await
        .unwrap();
}

#[sqlx::test(migrations = false)]
async fn tells_how_many_bytes_a_session_has(db: PgPool) {
    let server = TestServer::start(&db).await;
    let location = start(&server, REPO).await;

    let response = get(&server, &location).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(response.headers()[LOCATION], location.as_str());
    assert_eq!(response.headers()[RANGE], "0-0");
    assert_eq!(response.text().await.unwrap(), "");

    patch(&server, &location, content(29, 1000)).await;
    let response = get(&server, &location).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(response.headers()[RANGE], "0-999");
    let request = server.client().head(format!("{}{location}", server.url));
    let response = request.send().await.unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(response.headers()[LOCATION], location.as_str());
    assert_eq!(response.headers()[RANGE], "0-999");

    for location in [
        format!("/v2/{REPO}/blobs/uploads/{}", Uuid::new_v4()),
        format!("/v2/{REPO}/blobs/uploads/not-an-id"),
        location.replace(REPO, "library/other"),
    ] {
        assert_eq!(
            failure(get(&server, &location).await).await,
            (StatusCode::NOT_FOUND, "BLOB_UPLOAD_UNKNOWN".to_owned()),
            "{location}"
        );
    }
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn discards_what_a_canceled_upload_has_taken(db: PgPool) {
    let server = TestServer::start_with(small_parts(&db)).await;
    let data = content(30, 5 * MIB + 1000);
    let unknown = (StatusCode::NOT_FOUND, "BLOB_UPLOAD_UNKNOWN".to_owned());

    let location = start(&server, REPO).await;
    let response = delete(&server, &location).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(response.text().await.unwrap(), "");
    assert_eq!(session(&db, &location).await, None);

    let location = start(&server, REPO).await;
    patch(&server, &location, data[..5 * MIB].to_vec()).await;
    patch(&server, &location, data[5 * MIB..].to_vec()).await;
    let stored = session(&db, &location).await.unwrap();
    assert_eq!(stored.parts, [5 * MIB]);
    let response = delete(&server, &location).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(session(&db, &location).await, None);
    assert_eq!(queue(&db).await, [stored.rest.unwrap()]);
    assert!(!takes_parts(&stored.multipart.unwrap()).await);

    assert_eq!(failure(delete(&server, &location).await).await, unknown);
    assert_eq!(failure(get(&server, &location).await).await, unknown);
    let response = patch(&server, &location, data[..1000].to_vec()).await;
    assert_eq!(failure(response).await, unknown);
    for location in [
        format!("/v2/{REPO}/blobs/uploads/{}", Uuid::new_v4()),
        format!("/v2/{REPO}/blobs/uploads/not-an-id"),
    ] {
        assert_eq!(failure(delete(&server, &location).await).await, unknown);
    }

    let location = start(&server, REPO).await;
    let response = delete(&server, &location.replace(REPO, "library/other")).await;
    assert_eq!(failure(response).await, unknown);
    assert_eq!(session(&db, &location).await.unwrap().size, 0);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn keeps_a_session_to_one_request_at_a_time(db: PgPool) {
    let server = TestServer::start(&db).await;
    let data = content(31, 1000);
    let digest = sha256(&data);
    let claimed = (StatusCode::CONFLICT, "BLOB_UPLOAD_INVALID".to_owned());
    let location = start(&server, REPO).await;

    let (pieces, body) = fed();
    let request = server
        .client()
        .patch(format!("{}{location}", server.url))
        .body(body)
        .send();
    let meanwhile = async {
        pieces.send(Ok(data[..500].to_vec().into())).await.unwrap();
        eventually("the request never claimed the session", async || {
            is_claimed(&db, &location).await
        })
        .await;

        let response = patch(&server, &location, data.clone()).await;
        assert_eq!(failure(response).await, claimed);
        let response = put(&server, &location, &digest, "").await;
        assert_eq!(failure(response).await, claimed);
        assert_eq!(failure(delete(&server, &location).await).await, claimed);
        let response = get(&server, &location).await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert_eq!(response.headers()[RANGE], "0-0");

        pieces.send(Ok(data[500..].to_vec().into())).await.unwrap();
        drop(pieces);
    };
    let (response, ()) = tokio::join!(request, meanwhile);
    let response = response.unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(response.headers()[RANGE], "0-999");
    assert!(!is_claimed(&db, &location).await);

    let response = put(&server, &location, &digest, "").await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let (_, key) = blob(&db, &digest).await.unwrap();
    assert_eq!(object(&key).await, data);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn goes_on_with_a_session_whose_claim_has_run_out(db: PgPool) {
    let server = TestServer::start(&db).await;
    let data = content(32, 1000);
    let location = start(&server, REPO).await;
    let claim = async |until: &str| {
        sqlx::query!(
            "UPDATE uploads SET claim = gen_random_uuid(), claimed_until = now() + $2::text::interval
             WHERE id = $1",
            id_of(&location),
            until
        )
        .execute(&db)
        .await
        .unwrap();
    };

    claim("1 minute").await;
    let response = patch(&server, &location, data.clone()).await;
    assert_eq!(
        failure(response).await,
        (StatusCode::CONFLICT, "BLOB_UPLOAD_INVALID".to_owned())
    );
    assert_eq!(session(&db, &location).await.unwrap().size, 0);

    claim("-1 second").await;
    let response = patch(&server, &location, data.clone()).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert!(!is_claimed(&db, &location).await);
    let response = put(&server, &location, &sha256(&data), "").await;
    assert_eq!(response.status(), StatusCode::CREATED);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn makes_an_upload_wait_while_as_many_run_as_it_takes_at_a_time(db: PgPool) {
    let mut config = dev_config(&db);
    config.max_concurrent_uploads = 1;
    let server = TestServer::start_with(config).await;
    let (running, waiting, other) = (
        start(&server, REPO).await,
        start(&server, REPO).await,
        start(&server, REPO).await,
    );

    let (pieces, body) = fed();
    let first = server
        .client()
        .patch(format!("{}{running}", server.url))
        .body(body)
        .send();
    let rest = async {
        pieces.send(Ok(Bytes::from_static(b"one"))).await.unwrap();
        eventually("the first request never claimed its session", async || {
            is_claimed(&db, &running).await
        })
        .await;

        let mut second = Box::pin(patch(&server, &waiting, "two"));
        let held_up = timeout(Duration::from_millis(300), &mut second).await;
        assert!(held_up.is_err());
        assert_eq!(session(&db, &waiting).await.unwrap().size, 0);

        // A request that brings no bytes needs no turn.
        let response = get(&server, &waiting).await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        let response = put(&server, &other, &sha256(b""), "").await;
        assert_eq!(response.status(), StatusCode::CREATED);

        drop(pieces);
        second.await
    };
    let (first, second) = tokio::join!(first, rest);
    assert_eq!(first.unwrap().status(), StatusCode::ACCEPTED);
    assert_eq!(second.status(), StatusCode::ACCEPTED);
    assert_eq!(session(&db, &waiting).await.unwrap().size, 3);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn refuses_a_request_that_no_session_can_take(db: PgPool) {
    let server = TestServer::start(&db).await;
    let data = content(16, 10);
    let digest = sha256(&data);
    let location = start(&server, REPO).await;
    let unknown = (StatusCode::NOT_FOUND, "BLOB_UPLOAD_UNKNOWN".to_owned());
    let digest_invalid = (StatusCode::BAD_REQUEST, "DIGEST_INVALID".to_owned());

    for location in [
        format!("/v2/{REPO}/blobs/uploads/{}", Uuid::new_v4()),
        format!("/v2/{REPO}/blobs/uploads/not-an-id"),
        location.replace(REPO, "library/other"),
    ] {
        let response = patch(&server, &location, data.clone()).await;
        assert_eq!(failure(response).await, unknown, "{location}");
        let response = put(&server, &location, &digest, data.clone()).await;
        assert_eq!(failure(response).await, unknown, "{location}");
    }

    let url = format!("{}{location}", server.url);
    for query in ["", "?digest=", "?digest=sha256:0123", "?digest=md5:0123"] {
        let response = server
            .client()
            .put(format!("{url}{query}"))
            .body(data.clone())
            .send()
            .await
            .unwrap();
        assert_eq!(failure(response).await, digest_invalid, "{query}");
    }

    for (range, status, code) in [
        (
            "bytes 0-9/10",
            StatusCode::BAD_REQUEST,
            "BLOB_UPLOAD_INVALID",
        ),
        ("9-0", StatusCode::BAD_REQUEST, "BLOB_UPLOAD_INVALID"),
        ("0-10", StatusCode::BAD_REQUEST, "SIZE_INVALID"),
    ] {
        let request = server.client().patch(&url).header(CONTENT_RANGE, range);
        let response = request.body(data.clone()).send().await.unwrap();
        assert_eq!(
            failure(response).await,
            (status, code.to_owned()),
            "{range}"
        );
    }

    assert_eq!(session(&db, &location).await.unwrap().size, 0);
    let response = put(&server, &location, &digest, data).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn lets_any_instance_go_on_with_a_session(db: PgPool) {
    let one = TestServer::start_with(small_parts(&db)).await;
    let other = TestServer::start_with(small_parts(&db)).await;
    let data = content(17, 5 * MIB + 2000);
    let digest = sha256(&data);
    let (parted, rested) = (5 * MIB, 5 * MIB + 1000);

    let location = start(&one, REPO).await;
    let response = patch(&other, &location, data[..parted].to_vec()).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let response = patch_at(&one, &location, parted, &data[parted..rested]).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let response = put_at(&other, &location, &digest, rested, &data[rested..]).await;
    assert_eq!(response.status(), StatusCode::CREATED);

    let (size, key) = blob(&db, &digest).await.unwrap();
    assert_eq!(size, data.len());
    assert!(object(&key).await == data);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn goes_on_after_a_request_that_was_cut_off(db: PgPool) {
    let server = TestServer::start_with(small_parts(&db)).await;
    let data = content(18, 12 * MIB);
    let digest = sha256(&data);
    let location = start(&server, REPO).await;

    let (pieces, body) = fed();
    let request = server
        .client()
        .patch(format!("{}{location}", server.url))
        .body(body)
        .send();
    let cut_off = async {
        let sent = Bytes::copy_from_slice(&data[..11 * MIB]);
        pieces.send(Ok(sent)).await.unwrap();
        eventually("the server never counted the first part", async || {
            session(&db, &location).await.unwrap().size > 0
        })
        .await;
        pieces.send(Err(io::Error::other("cut off"))).await.unwrap();
    };
    let (response, ()) = tokio::join!(request, cut_off);
    assert!(response.is_err());
    eventually("the request never let go of the session", async || {
        !is_claimed(&db, &location).await
    })
    .await;
    let stored = session(&db, &location).await.unwrap();
    assert_eq!((stored.size, &stored.parts), (5 * MIB, &vec![5 * MIB]));

    let response = patch_at(&server, &location, 11 * MIB, &data[11 * MIB..]).await;
    assert_eq!(
        response.headers()[RANGE],
        format!("0-{}", 5 * MIB - 1).as_str()
    );
    assert_eq!(response.status(), StatusCode::RANGE_NOT_SATISFIABLE);

    let response = patch_at(&server, &location, 5 * MIB, &data[5 * MIB..]).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let response = put(&server, &location, &digest, "").await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let (size, key) = blob(&db, &digest).await.unwrap();
    assert_eq!(size, data.len());
    assert!(object(&key).await == data);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn refuses_a_request_that_another_one_got_ahead_of(db: PgPool) {
    let server = TestServer::start(&db).await;
    let data = content(19, 1000);
    let digest = sha256(&data);
    let conflict = (StatusCode::CONFLICT, "BLOB_UPLOAD_INVALID".to_owned());

    for closing in [false, true] {
        let location = start(&server, REPO).await;
        let (pieces, body) = fed();
        let request = match closing {
            false => server.client().patch(format!("{}{location}", server.url)),
            true => server
                .client()
                .put(format!("{}{location}?digest={digest}", server.url)),
        };
        let request = request.body(body).send();
        let get_ahead = async {
            eventually("the request never claimed the session", async || {
                is_claimed(&db, &location).await
            })
            .await;
            // The change of the other request is committed once this one
            // waits for it with a change of its own. Until then this one
            // reads the session as it was, whenever it gets to read it.
            let mut other = db.begin().await.unwrap();
            sqlx::query!(
                "UPDATE uploads SET size = 1 WHERE id = $1",
                id_of(&location)
            )
            .execute(&mut *other)
            .await
            .unwrap();
            pieces.send(Ok(data.clone().into())).await.unwrap();
            drop(pieces);
            held_up(&db).await;
            other.commit().await.unwrap();
        };
        let (response, ()) = tokio::join!(request, get_ahead);
        assert_eq!(
            failure(response.unwrap()).await,
            conflict,
            "closing: {closing}"
        );

        let stored = session(&db, &location).await.unwrap();
        assert_eq!((stored.size, stored.rest), (1, None));
        assert!(!is_claimed(&db, &location).await);
    }
    assert_eq!(blob(&db, &digest).await, None);
    let spare = queue(&db).await;
    assert_eq!(spare.len(), 2);
    for key in &spare {
        assert_eq!(object(key).await, data);
    }
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn refuses_a_blob_of_more_parts_than_an_upload_can_have(db: PgPool) {
    let server = TestServer::start(&db).await;
    let location = start(&server, REPO).await;
    let id = id_of(&location);
    let key = Key::random();
    sqlx::query!(
        "UPDATE uploads SET multipart_key = $2, multipart_id = 'made-up' WHERE id = $1",
        id,
        key.as_str()
    )
    .execute(&db)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO upload_parts (upload_id, number, part_id, size)
         SELECT $1, number, 'made-up', 5242880 FROM generate_series(1, 10000) AS number",
        id
    )
    .execute(&db)
    .await
    .unwrap();

    let response = put(&server, &location, &sha256(b"more"), "more").await;
    assert_eq!(
        failure(response).await,
        (
            StatusCode::PAYLOAD_TOO_LARGE,
            "BLOB_UPLOAD_INVALID".to_owned()
        )
    );
    assert_eq!(session(&db, &location).await.unwrap().parts.len(), 10_000);
}

#[sqlx::test(migrations = false)]
async fn answers_a_request_it_refuses_while_the_body_is_on_its_way(db: PgPool) {
    let server = TestServer::start(&db).await;
    let data = content(20, 32 * MIB);
    let location = start(&server, REPO).await;
    let nowhere = format!("/v2/{REPO}/blobs/uploads/{}", Uuid::new_v4());

    for (path, status) in [(&location, "416"), (&nowhere, "404")] {
        let head = format!(
            "PATCH {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {}\r\n\
             Content-Range: 1-{}\r\nContent-Length: {}\r\n\r\n",
            server.bearer(path),
            data.len(),
            data.len()
        );
        let answer = send_then_read(&server, &head, &data).await.unwrap();
        assert_eq!(answer.split(' ').nth(1), Some(status), "{answer}");
        assert!(answer.contains("\r\nconnection: close\r\n"), "{answer}");
    }
    assert_eq!(session(&db, &location).await.unwrap().size, 0);
}

#[sqlx::test(migrations = false)]
async fn keeps_a_connection_after_an_answer_that_is_no_refusal_of_a_body(db: PgPool) {
    let server = TestServer::start(&db).await;
    let location = start(&server, REPO).await;
    let client = server.client();

    let response = client
        .patch(format!("{}{location}", server.url))
        .body("chunk")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert!(!response.headers().contains_key(CONNECTION));

    let response = client
        .put(format!("{}{location}", server.url))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(!response.headers().contains_key(CONNECTION));

    let response = client
        .put(format!("{}{location}?digest={}", server.url, sha256(b"")))
        .body("more")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(response.headers()[CONNECTION], "close");
}

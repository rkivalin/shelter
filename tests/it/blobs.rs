//! Blobs: reading them, whole and in part, and taking them out of a
//! repository.

use reqwest::header::{
    ACCEPT_RANGES, CACHE_CONTROL, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, RANGE,
};
use reqwest::{Method, Response, StatusCode};
use serde_json::json;
use shelter::storage::{Key, MIN_PART_SIZE};
use sqlx::{PgConnection, PgPool};

use crate::common::{
    TestServer, content, dev_config, dev_store, events, failure, held_up, push_blob as push,
    sha256, sha512, sweep,
};

const REPO: &str = "library/app";
const OTHER: &str = "library/other";

async fn request(server: &TestServer, method: Method, repo: &str, digest: &str) -> Response {
    let url = format!("{}/v2/{repo}/blobs/{digest}", server.url);
    server.client().request(method, url).send().await.unwrap()
}

/// Asks for the bytes of a blob that `range` names.
async fn get_range(server: &TestServer, repo: &str, digest: &str, range: &str) -> Response {
    let url = format!("{}/v2/{repo}/blobs/{digest}", server.url);
    let request = server.client().get(url).header(RANGE, range);
    request.send().await.unwrap()
}

/// Whether garbage collection has marked the blob in repository `repo`, or
/// nothing if the repository doesn't have the blob.
async fn marked(db: &PgPool, repo: &str, digest: &str) -> Option<bool> {
    sqlx::query_scalar!(
        r#"SELECT repo_blobs.orphaned_at IS NOT NULL AS "marked!"
           FROM repo_blobs JOIN repos ON repos.id = repo_blobs.repo_id
           WHERE repos.name = $1 AND repo_blobs.digest = $2"#,
        repo,
        digest
    )
    .fetch_optional(db)
    .await
    .unwrap()
}

/// Pushes an image manifest of blobs `config` and `layer` to repository
/// `repo`.
async fn push_image(server: &TestServer, repo: &str, config: &str, layer: &str) {
    let media_type = "application/vnd.oci.image.manifest.v1+json";
    let manifest = json!({
        "schemaVersion": 2,
        "mediaType": media_type,
        "config": {"digest": config},
        "layers": [{"digest": layer}],
    });
    let url = format!("{}/v2/{repo}/manifests/latest", server.url);
    let request = server.client().put(url).header(CONTENT_TYPE, media_type);
    let response = request.body(manifest.to_string()).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
}

/// Records a manifest of repository `repo` that uses `blobs`, the way a
/// push of the manifest does, on a connection that the test can keep from
/// committing.
async fn use_blobs(db: &mut PgConnection, repo: &str, blobs: &[&str]) {
    let manifest = sha256(b"manifest");
    sqlx::query!(
        "INSERT INTO manifests (repo_id, digest, media_type, raw)
         SELECT id, $2, 'application/vnd.oci.image.manifest.v1+json', '{}'
         FROM repos WHERE name = $1",
        repo,
        manifest
    )
    .execute(&mut *db)
    .await
    .unwrap();
    for blob in blobs {
        sqlx::query!(
            "INSERT INTO manifest_blobs (repo_id, manifest, blob)
             SELECT id, $2, $3 FROM repos WHERE name = $1",
            repo,
            manifest,
            blob
        )
        .execute(&mut *db)
        .await
        .unwrap();
    }
}

/// The blobs that the manifests of repository `repo` use.
async fn used(db: &PgPool, repo: &str) -> Vec<String> {
    sqlx::query_scalar!(
        "SELECT manifest_blobs.blob
         FROM manifest_blobs JOIN repos ON repos.id = manifest_blobs.repo_id
         WHERE repos.name = $1
         ORDER BY manifest_blobs.blob",
        repo
    )
    .fetch_all(db)
    .await
    .unwrap()
}

/// The numbers of manifests, of blobs and of objects queued for deletion
/// that the database has. A request that takes a blob out of a repository
/// changes none of them.
async fn counts(db: &PgPool) -> (i64, i64, i64) {
    let row = sqlx::query!(
        r#"SELECT (SELECT count(*) FROM manifests) AS "manifests!",
                  (SELECT count(*) FROM blobs) AS "blobs!",
                  (SELECT count(*) FROM deletions) AS "deletions!""#
    )
    .fetch_one(db)
    .await
    .unwrap();
    (row.manifests, row.blobs, row.deletions)
}

#[sqlx::test(migrations = false)]
async fn sends_a_blob_with_its_digest_and_its_size(db: PgPool) {
    let server = TestServer::start(&db).await;
    let (first, second) = (content(1, 100_000), content(2, 1000));

    for (data, digest) in [(&first, sha256(&first)), (&second, sha512(&second))] {
        push(&server, REPO, &digest, data).await;
        for method in [Method::GET, Method::HEAD] {
            let response = request(&server, method.clone(), REPO, &digest).await;
            assert_eq!(response.status(), StatusCode::OK);
            let headers = response.headers();
            assert_eq!(headers[CONTENT_LENGTH], data.len().to_string().as_str());
            assert_eq!(headers["docker-content-digest"], digest.as_str());
            assert_eq!(headers[CONTENT_TYPE], "application/octet-stream");
            assert_eq!(headers[ACCEPT_RANGES], "bytes");
            assert_eq!(
                headers[CACHE_CONTROL],
                "private, max-age=31536000, immutable"
            );
            assert_eq!(headers["docker-distribution-api-version"], "registry/2.0");
            assert!(!headers.contains_key(CONTENT_RANGE));

            let body = response.bytes().await.unwrap();
            if method == Method::GET {
                assert!(body == *data);
            } else {
                assert!(body.is_empty());
            }
        }
    }
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn sends_a_blob_that_was_uploaded_in_parts(db: PgPool) {
    let mut config = dev_config(&db);
    config.storage.part_size = MIN_PART_SIZE;
    let server = TestServer::start_with(config).await;
    let data = content(3, 11 * 1024 * 1024);
    let digest = sha256(&data);
    push(&server, REPO, &digest, &data).await;

    let response = request(&server, Method::GET, REPO, &digest).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.bytes().await.unwrap() == data);

    let end_of_part = MIN_PART_SIZE as usize;
    let across = end_of_part - 1000..end_of_part + 1000;
    let range = format!("bytes={}-{}", across.start, across.end - 1);
    let response = get_range(&server, REPO, &digest, &range).await;
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    assert!(response.bytes().await.unwrap() == data[across]);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn sends_the_bytes_that_a_range_names(db: PgPool) {
    let server = TestServer::start(&db).await;
    let data = content(4, 2048);
    let digest = sha256(&data);
    push(&server, REPO, &digest, &data).await;

    for (range, part) in [
        ("bytes=0-0", 0..1),
        ("bytes=500-1499", 500..1500),
        ("bytes=500-", 500..2048),
        ("bytes=0-", 0..2048),
        ("bytes=-500", 1548..2048),
        ("bytes=2000-5000", 2000..2048),
        ("bytes=-5000", 0..2048),
    ] {
        let response = get_range(&server, REPO, &digest, range).await;
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT, "{range}");
        let headers = response.headers();
        let content_range = format!("bytes {}-{}/2048", part.start, part.end - 1);
        assert_eq!(headers[CONTENT_RANGE], content_range.as_str(), "{range}");
        assert_eq!(
            headers[CONTENT_LENGTH],
            part.len().to_string().as_str(),
            "{range}"
        );
        assert_eq!(headers["docker-content-digest"], digest.as_str());
        assert_eq!(headers[CONTENT_TYPE], "application/octet-stream");
        assert!(response.bytes().await.unwrap() == data[part], "{range}");
    }
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn sends_the_whole_blob_when_it_does_not_serve_the_range(db: PgPool) {
    let server = TestServer::start(&db).await;
    let data = content(5, 2048);
    let digest = sha256(&data);
    push(&server, REPO, &digest, &data).await;

    for range in ["bytes=0-99,200-299", "items=0-99"] {
        let response = get_range(&server, REPO, &digest, range).await;
        assert_eq!(response.status(), StatusCode::OK, "{range}");
        assert_eq!(response.headers()[CONTENT_LENGTH], "2048", "{range}");
        assert!(!response.headers().contains_key(CONTENT_RANGE), "{range}");
        assert!(response.bytes().await.unwrap() == data, "{range}");
    }

    let url = format!("{}/v2/{REPO}/blobs/{digest}", server.url);
    let request = server.client().head(url).header(RANGE, "bytes=0-99");
    let response = request.send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[CONTENT_LENGTH], "2048");
    assert!(!response.headers().contains_key(CONTENT_RANGE));
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn refuses_a_range_that_names_no_byte_of_the_blob(db: PgPool) {
    let server = TestServer::start(&db).await;
    let data = content(6, 2048);
    let digest = sha256(&data);
    push(&server, REPO, &digest, &data).await;

    for range in [
        "bytes=2048-",
        "bytes=5000-10000",
        "bytes=-0",
        "bytes=500-0",
        "bytes=first-last",
    ] {
        let response = get_range(&server, REPO, &digest, range).await;
        assert_eq!(response.headers()[CONTENT_RANGE], "bytes */2048", "{range}");
        assert_eq!(
            failure(response).await,
            (StatusCode::RANGE_NOT_SATISFIABLE, "SIZE_INVALID".to_owned()),
            "{range}"
        );
    }
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn sends_an_empty_blob_whatever_the_range(db: PgPool) {
    let server = TestServer::start(&db).await;
    let digest = sha256(b"");
    push(&server, REPO, &digest, b"").await;

    let whole = request(&server, Method::GET, REPO, &digest).await;
    let from_start = get_range(&server, REPO, &digest, "bytes=0-").await;
    let from_end = get_range(&server, REPO, &digest, "bytes=-1").await;
    let head = request(&server, Method::HEAD, REPO, &digest).await;
    for response in [whole, from_start, from_end, head] {
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[CONTENT_LENGTH], "0");
        assert_eq!(response.headers()["docker-content-digest"], digest.as_str());
        assert!(!response.headers().contains_key(CONTENT_RANGE));
        assert!(response.bytes().await.unwrap().is_empty());
    }
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn needs_the_object_for_a_get_and_not_for_a_head(db: PgPool) {
    let server = TestServer::start(&db).await;
    let data = content(7, 1000);
    let digest = sha256(&data);
    push(&server, REPO, &digest, &data).await;
    let key = sqlx::query_scalar!("SELECT storage_key FROM blobs WHERE digest = $1", digest)
        .fetch_one(&db)
        .await
        .unwrap();
    let key = Key::parse(&key).unwrap();
    dev_store().delete(&key).await.unwrap();

    let response = request(&server, Method::HEAD, REPO, &digest).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[CONTENT_LENGTH], "1000");

    let response = request(&server, Method::GET, REPO, &digest).await;
    assert_eq!(
        failure(response).await,
        (StatusCode::INTERNAL_SERVER_ERROR, "UNKNOWN".to_owned())
    );
}

#[sqlx::test(migrations = false)]
async fn knows_a_blob_only_in_a_repository_that_has_it(db: PgPool) {
    let server = TestServer::start(&db).await;
    let (data, other) = (content(8, 1000), content(9, 1000));
    let (digest, other_digest) = (sha256(&data), sha256(&other));
    push(&server, REPO, &digest, &data).await;
    push(&server, OTHER, &other_digest, &other).await;
    let pushed_nowhere = sha256(b"pushed nowhere");

    for (repo, digest) in [
        (OTHER, &digest),
        ("library/none", &digest),
        (REPO, &pushed_nowhere),
    ] {
        for method in [Method::GET, Method::DELETE] {
            let response = request(&server, method, repo, digest).await;
            assert_eq!(
                failure(response).await,
                (StatusCode::NOT_FOUND, "BLOB_UNKNOWN".to_owned()),
                "{repo}"
            );
        }
        let response = request(&server, Method::HEAD, repo, digest).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{repo}");
        assert!(response.bytes().await.unwrap().is_empty());
    }
    assert_eq!(marked(&db, REPO, &digest).await, Some(false));
    assert_eq!(marked(&db, OTHER, &other_digest).await, Some(false));
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn takes_a_blob_out_of_a_repository(db: PgPool) {
    let server = TestServer::start(&db).await;
    let data = content(10, 1000);
    let digest = sha256(&data);
    push(&server, REPO, &digest, &data).await;
    push(&server, OTHER, &digest, &data).await;
    let before = counts(&db).await;

    let response = request(&server, Method::DELETE, REPO, &digest).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(response.headers()["docker-content-digest"], digest.as_str());
    assert!(response.bytes().await.unwrap().is_empty());

    assert_eq!(marked(&db, REPO, &digest).await, None);
    for method in [Method::GET, Method::DELETE] {
        let response = request(&server, method, REPO, &digest).await;
        assert_eq!(
            failure(response).await,
            (StatusCode::NOT_FOUND, "BLOB_UNKNOWN".to_owned())
        );
    }
    let response = request(&server, Method::HEAD, REPO, &digest).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let deleted = [("blob.delete".to_owned(), None, Some(digest.clone()))];
    assert_eq!(events(&db, REPO).await, deleted);
    assert!(events(&db, OTHER).await.is_empty());

    assert_eq!(marked(&db, OTHER, &digest).await, Some(false));
    let response = request(&server, Method::GET, OTHER, &digest).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.bytes().await.unwrap() == data);

    // The bytes are for garbage collection to remove.
    let response = request(&server, Method::DELETE, OTHER, &digest).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(marked(&db, OTHER, &digest).await, None);
    assert_eq!(counts(&db).await, before);
    assert_eq!(events(&db, OTHER).await, deleted);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn takes_a_blob_from_the_manifests_that_use_it(db: PgPool) {
    let server = TestServer::start(&db).await;
    let (layer, config) = (content(11, 1000), content(12, 100));
    let (layer_digest, config_digest) = (sha256(&layer), sha256(&config));
    push(&server, REPO, &layer_digest, &layer).await;
    push(&server, REPO, &config_digest, &config).await;
    push(&server, OTHER, &layer_digest, &layer).await;
    push(&server, OTHER, &config_digest, &config).await;
    push_image(&server, REPO, &config_digest, &layer_digest).await;
    push_image(&server, OTHER, &config_digest, &layer_digest).await;
    let before = counts(&db).await;

    let response = request(&server, Method::DELETE, REPO, &layer_digest).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);

    assert_eq!(marked(&db, REPO, &layer_digest).await, None);
    assert_eq!(used(&db, REPO).await, [config_digest.as_str()]);
    assert_eq!(used(&db, OTHER).await.len(), 2);
    assert_eq!(counts(&db).await, before);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn takes_a_blob_from_a_manifest_that_is_pushed_meanwhile(db: PgPool) {
    let server = TestServer::start(&db).await;
    let layer = content(13, 1000);
    let digest = sha256(&layer);
    push(&server, REPO, &digest, &layer).await;

    let before = counts(&db).await;

    let mut pushing = db.begin().await.unwrap();
    use_blobs(&mut pushing, REPO, &[&digest]).await;
    let push = async {
        held_up(&db).await;
        pushing.commit().await.unwrap();
    };
    let (response, ()) = tokio::join!(request(&server, Method::DELETE, REPO, &digest), push);
    assert_eq!(response.status(), StatusCode::ACCEPTED);

    assert_eq!(marked(&db, REPO, &digest).await, None);
    assert!(used(&db, REPO).await.is_empty());
    let (manifests, blobs, deletions) = before;
    assert_eq!(counts(&db).await, (manifests + 1, blobs, deletions));
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn takes_a_head_for_a_sign_that_the_blob_is_in_use(db: PgPool) {
    let server = TestServer::start(&db).await;
    let data = content(14, 1000);
    let digest = sha256(&data);
    push(&server, REPO, &digest, &data).await;
    push(&server, OTHER, &digest, &data).await;
    sqlx::query!("UPDATE repo_blobs SET orphaned_at = now()")
        .execute(&db)
        .await
        .unwrap();

    let response = request(&server, Method::GET, REPO, &digest).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(marked(&db, REPO, &digest).await, Some(true));

    let response = request(&server, Method::HEAD, REPO, &digest).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[CONTENT_LENGTH], "1000");
    assert_eq!(marked(&db, REPO, &digest).await, Some(false));
    assert_eq!(marked(&db, OTHER, &digest).await, Some(true));
    sweep(&db).await;
}

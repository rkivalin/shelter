//! Garbage collection: what a pass removes and what it leaves, and how it
//! gets along with the pushes that run at the same time.

use std::cell::Cell;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::{join, join_all};
use reqwest::header::LOCATION;
use reqwest::{Method, Response, StatusCode};
use serde_json::Value;
use shelter::deletions::drain;
use shelter::gc::{self, BATCH, Batch, Collected, Marked};
use shelter::metrics::Metrics;
use shelter::storage::Key;
use sqlx::PgPool;
use tokio::time::{sleep, timeout};

use crate::common::{
    OCI_CONFIG, OCI_LAYER, TestServer, absent, all_held_up, blob, content, dev_store, events,
    eventually, failure, held_up, image, image_in, index, marked, push, push_blob, put, read,
    root_namespace, sample, sha256, sweep,
};

const REPO: &str = "library/app";
const OTHER: &str = "library/other";

/// A grace period that nothing in a test outlasts.
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// No grace period: what a pass marks, it takes out.
const NONE: Duration = Duration::ZERO;

/// Runs a pass, which waits for no request: one that does fails the test.
async fn collect(db: &PgPool, grace: Duration) -> Collected {
    let pass = timeout(Duration::from_secs(30), gc::collect(db, grace));
    pass.await.expect("the pass was held up").unwrap()
}

fn digest_of(descriptor: &Value) -> &str {
    descriptor["digest"].as_str().unwrap()
}

/// The two blobs that the image manifest `manifest` uses.
fn blobs_of(manifest: &[u8]) -> [String; 2] {
    let manifest: Value = serde_json::from_slice(manifest).unwrap();
    [&manifest["config"], &manifest["layers"][0]].map(|blob| digest_of(blob).to_owned())
}

async fn blob_request(server: &TestServer, method: Method, repo: &str, digest: &str) -> Response {
    let url = format!("{}/v2/{repo}/blobs/{digest}", server.url);
    server.client().request(method, url).send().await.unwrap()
}

/// The bytes that the server sends for a blob, if the repository has it.
async fn served(server: &TestServer, repo: &str, digest: &str) -> Option<Vec<u8>> {
    let response = blob_request(server, Method::GET, repo, digest).await;
    if response.status() == StatusCode::NOT_FOUND {
        return None;
    }
    assert_eq!(response.status(), StatusCode::OK);
    Some(response.bytes().await.unwrap().to_vec())
}

async fn post(server: &TestServer, repo: &str, query: &str) -> Response {
    let url = format!("{}/v2/{repo}/blobs/uploads/{query}", server.url);
    server.client().post(url).send().await.unwrap()
}

/// Makes repository `repo` one that has nothing: opens an upload session
/// in it and ends the session.
async fn empty_repo(server: &TestServer, repo: &str) {
    let response = post(server, repo, "").await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let location = response.headers()[LOCATION].to_str().unwrap();
    let url = format!("{}{location}", server.url);
    let response = server.client().delete(url).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
}

/// Makes the registry look as it will in `time`, an interval as
/// PostgreSQL reads it, to garbage collection.
async fn age(db: &PgPool, time: &str) {
    sqlx::query!(
        "UPDATE repo_blobs SET orphaned_at = orphaned_at - $1::text::interval",
        time
    )
    .execute(db)
    .await
    .unwrap();
    sqlx::query!(
        "UPDATE repos SET last_push_at = last_push_at - $1::text::interval",
        time
    )
    .execute(db)
    .await
    .unwrap();
}

/// The object key of a blob, if the registry has the blob.
async fn key_of(db: &PgPool, digest: &str) -> Option<String> {
    sqlx::query_scalar!("SELECT storage_key FROM blobs WHERE digest = $1", digest)
        .fetch_optional(db)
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

async fn has_object(key: &str) -> bool {
    let key = Key::parse(key).unwrap();
    read(&dev_store(), &key, None).await.is_ok()
}

async fn repos(db: &PgPool) -> Vec<String> {
    sqlx::query_scalar!("SELECT name FROM repos ORDER BY name")
        .fetch_all(db)
        .await
        .unwrap()
}

#[sqlx::test(migrations = false)]
async fn marks_the_blobs_that_no_manifest_uses(db: PgPool) {
    let server = TestServer::start(&db).await;
    let manifest = image_in(&server, REPO, 1).await;
    let [config, layer] = blobs_of(&manifest);

    let collected = collect(&db, DAY).await;
    assert_eq!(
        collected,
        Collected {
            marked: 2,
            ..Collected::default()
        }
    );
    assert_eq!(marked(&db, REPO, &config).await, Some(true));
    assert_eq!(marked(&db, REPO, &layer).await, Some(true));
    assert_eq!(collect(&db, DAY).await, Collected::default());

    push(&server, REPO, "v1", &manifest).await;
    let spare = blob(&server, REPO, OCI_LAYER, 2).await;
    let collected = collect(&db, DAY).await;
    assert_eq!(
        collected,
        Collected {
            marked: 1,
            unmarked: 2,
            ..Collected::default()
        }
    );
    assert_eq!(marked(&db, REPO, &config).await, Some(false));
    assert_eq!(marked(&db, REPO, &layer).await, Some(false));
    assert_eq!(marked(&db, REPO, digest_of(&spare)).await, Some(true));
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn takes_out_a_blob_that_stayed_unused_for_the_grace_period(db: PgPool) {
    let server = TestServer::start(&db).await;
    let manifest = image_in(&server, REPO, 3).await;
    push(&server, REPO, "v1", &manifest).await;
    let spare = blob(&server, REPO, OCI_LAYER, 4).await;
    let digest = digest_of(&spare);
    let key = key_of(&db, digest).await.unwrap();
    let history = events(&db, REPO).await;

    assert_eq!(collect(&db, DAY).await.marked, 1);
    age(&db, "23 hours").await;
    assert_eq!(collect(&db, DAY).await, Collected::default());
    assert!(served(&server, REPO, digest).await.is_some());

    age(&db, "1 hour").await;
    let collected = collect(&db, DAY).await;
    assert_eq!(
        collected,
        Collected {
            unlinked: 1,
            blobs: 1,
            ..Collected::default()
        }
    );
    assert_eq!(served(&server, REPO, digest).await, None);
    assert_eq!(key_of(&db, digest).await, None);
    assert_eq!(queue(&db).await, [key.as_str()]);
    assert!(has_object(&key).await);
    assert_eq!(drain(&db, &dev_store()).await.unwrap().deleted, 1);
    assert!(!has_object(&key).await);

    for digest in blobs_of(&manifest) {
        assert!(served(&server, REPO, &digest).await.is_some());
    }
    assert_eq!(events(&db, REPO).await, history);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn keeps_the_object_of_a_blob_that_another_repository_uses(db: PgPool) {
    let server = TestServer::start(&db).await;
    let manifest = image_in(&server, OTHER, 5).await;
    push(&server, OTHER, "v1", &manifest).await;
    let [_, layer] = blobs_of(&manifest);
    let data = served(&server, OTHER, &layer).await.unwrap();
    push_blob(&server, REPO, &layer, &data).await;
    let key = key_of(&db, &layer).await.unwrap();
    let spare = queue(&db).await;

    let collected = collect(&db, NONE).await;
    assert_eq!(
        collected,
        Collected {
            marked: 1,
            unlinked: 1,
            repos: 1,
            ..Collected::default()
        }
    );
    assert_eq!(queue(&db).await, spare);
    drain(&db, &dev_store()).await.unwrap();
    assert!(has_object(&key).await);
    assert_eq!(served(&server, REPO, &layer).await, None);
    assert_eq!(served(&server, OTHER, &layer).await, Some(data));
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn deletes_a_blob_that_was_taken_out_of_its_repositories(db: PgPool) {
    let server = TestServer::start(&db).await;
    let spare = blob(&server, REPO, OCI_LAYER, 6).await;
    let digest = digest_of(&spare);
    let key = key_of(&db, digest).await.unwrap();
    let response = blob_request(&server, Method::DELETE, REPO, digest).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);

    let collected = collect(&db, DAY).await;
    assert_eq!(
        collected,
        Collected {
            blobs: 1,
            ..Collected::default()
        }
    );
    assert_eq!(key_of(&db, digest).await, None);
    assert_eq!(drain(&db, &dev_store()).await.unwrap().deleted, 1);
    assert!(!has_object(&key).await);
}

#[sqlx::test(migrations = false)]
async fn refuses_a_manifest_that_comes_after_the_grace_period_of_its_blobs(db: PgPool) {
    let server = TestServer::start(&db).await;
    let manifest = image_in(&server, REPO, 7).await;

    let collected = collect(&db, NONE).await;
    assert_eq!(
        collected,
        Collected {
            marked: 2,
            unmarked: 0,
            unlinked: 2,
            blobs: 2,
            repos: 1,
        }
    );
    let response = put(&server, REPO, "v1", &manifest).await;
    assert_eq!(
        failure(response).await,
        (StatusCode::BAD_REQUEST, "MANIFEST_BLOB_UNKNOWN".to_owned())
    );

    image_in(&server, REPO, 7).await;
    push(&server, REPO, "v1", &manifest).await;
    assert_eq!(collect(&db, NONE).await, Collected::default());
    for digest in blobs_of(&manifest) {
        assert!(served(&server, REPO, &digest).await.is_some());
    }
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn gives_a_blob_that_a_push_found_a_whole_grace_period_again(db: PgPool) {
    let server = TestServer::start(&db).await;
    let manifest = image_in(&server, REPO, 8).await;
    let blobs = blobs_of(&manifest);
    assert_eq!(collect(&db, DAY).await.marked, 2);
    age(&db, "2 days").await;

    for digest in &blobs {
        let response = blob_request(&server, Method::HEAD, REPO, digest).await;
        assert_eq!(response.status(), StatusCode::OK);
    }
    let collected = collect(&db, DAY).await;
    assert_eq!(
        collected,
        Collected {
            marked: 2,
            ..Collected::default()
        }
    );
    age(&db, "23 hours").await;
    assert_eq!(collect(&db, DAY).await, Collected::default());

    push(&server, REPO, "v1", &manifest).await;
    age(&db, "2 days").await;
    let collected = collect(&db, DAY).await;
    assert_eq!(
        collected,
        Collected {
            unmarked: 2,
            ..Collected::default()
        }
    );
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn leaves_a_marked_blob_that_a_manifest_uses_by_now(db: PgPool) {
    let server = TestServer::start(&db).await;
    let manifest = image_in(&server, REPO, 9).await;
    assert_eq!(collect(&db, DAY).await.marked, 2);
    push(&server, REPO, "v1", &manifest).await;

    let mut tx = db.begin().await.unwrap();
    let batch = gc::unlink(&mut tx, NONE, None).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        batch,
        Batch {
            removed: 0,
            last: None
        }
    );
    for digest in blobs_of(&manifest) {
        assert_eq!(marked(&db, REPO, &digest).await, Some(true));
    }
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn passes_over_a_blob_of_a_manifest_that_is_being_pushed(db: PgPool) {
    let server = TestServer::start(&db).await;
    let first = image_in(&server, REPO, 10).await;
    push(&server, REPO, "v1", &first).await;
    let layer = blob(&server, REPO, OCI_LAYER, 11).await;
    let second = image(&absent(OCI_CONFIG, 10), std::slice::from_ref(&layer));
    assert_eq!(collect(&db, DAY).await.marked, 1);

    // The push stops at its tag, with its references not yet committed.
    let mut tag = db.begin().await.unwrap();
    sqlx::query!("SELECT FROM tags WHERE name = 'v1' FOR UPDATE")
        .execute(&mut *tag)
        .await
        .unwrap();
    let collecting = async {
        held_up(&db).await;
        let collected = collect(&db, NONE).await;
        tag.rollback().await.unwrap();
        collected
    };
    let (response, collected) = tokio::join!(put(&server, REPO, "v1", &second), collecting);
    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(collected, Collected::default());

    let collected = collect(&db, NONE).await;
    assert_eq!(
        collected,
        Collected {
            unmarked: 1,
            ..Collected::default()
        }
    );
    assert!(served(&server, REPO, digest_of(&layer)).await.is_some());
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn makes_a_manifest_wait_and_miss_the_blob_that_it_takes_out(db: PgPool) {
    let server = TestServer::start(&db).await;
    let manifest = image_in(&server, REPO, 12).await;

    let mut tx = db.begin().await.unwrap();
    assert_eq!(gc::mark(&mut tx).await.unwrap().marked, 2);
    assert_eq!(gc::unlink(&mut tx, NONE, None).await.unwrap().removed, 2);
    let unlink = async {
        held_up(&db).await;
        tx.commit().await.unwrap();
    };
    let (response, ()) = tokio::join!(put(&server, REPO, "v1", &manifest), unlink);
    assert_eq!(
        failure(response).await,
        (StatusCode::BAD_REQUEST, "MANIFEST_BLOB_UNKNOWN".to_owned())
    );
    for digest in blobs_of(&manifest) {
        assert_eq!(marked(&db, REPO, &digest).await, None);
    }
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn passes_over_a_blob_that_an_upload_ends_on(db: PgPool) {
    let server = TestServer::start(&db).await;
    let data = content(13, 1000);
    let digest = sha256(&data);
    push_blob(&server, OTHER, &digest, &data).await;
    let response = blob_request(&server, Method::DELETE, OTHER, &digest).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let first = key_of(&db, &digest).await.unwrap();

    let response = post(&server, REPO, "").await;
    let location = response.headers()[LOCATION].to_str().unwrap().to_owned();
    let url = format!("{}{location}", server.url);
    let response = server.client().patch(&url).body(data.clone()).send().await;
    assert_eq!(response.unwrap().status(), StatusCode::ACCEPTED);
    let own = sqlx::query_scalar!(r#"SELECT rest_key AS "key!" FROM uploads"#)
        .fetch_one(&db)
        .await
        .unwrap();

    // The upload stops where it queues its own object for deletion, with
    // the blob that is there already locked.
    let mut entry = db.begin().await.unwrap();
    sqlx::query!("INSERT INTO deletions (storage_key) VALUES ($1)", own)
        .execute(&mut *entry)
        .await
        .unwrap();
    let collecting = async {
        held_up(&db).await;
        let collected = collect(&db, NONE).await;
        entry.rollback().await.unwrap();
        collected
    };
    let close = server.client().put(format!("{url}?digest={digest}")).send();
    let (response, collected) = tokio::join!(close, collecting);
    assert_eq!(response.unwrap().status(), StatusCode::CREATED);
    assert_eq!(
        collected,
        Collected {
            repos: 1,
            ..Collected::default()
        }
    );

    assert_eq!(key_of(&db, &digest).await, Some(first));
    assert_eq!(queue(&db).await, [own.as_str()]);
    assert_eq!(drain(&db, &dev_store()).await.unwrap().deleted, 1);
    assert_eq!(served(&server, REPO, &digest).await, Some(data));
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn lets_an_upload_keep_its_own_object_when_it_deletes_the_blob(db: PgPool) {
    let server = TestServer::start(&db).await;
    let data = content(14, 1000);
    let digest = sha256(&data);
    push_blob(&server, OTHER, &digest, &data).await;
    let response = blob_request(&server, Method::DELETE, OTHER, &digest).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let first = key_of(&db, &digest).await.unwrap();

    let mut tx = db.begin().await.unwrap();
    assert_eq!(gc::delete_blobs(&mut tx, None).await.unwrap().removed, 1);
    let delete = async {
        held_up(&db).await;
        tx.commit().await.unwrap();
    };
    tokio::join!(push_blob(&server, REPO, &digest, &data), delete);

    let own = key_of(&db, &digest).await.unwrap();
    assert_ne!(own, first);
    assert_eq!(queue(&db).await, [first.as_str()]);
    assert_eq!(drain(&db, &dev_store()).await.unwrap().deleted, 1);
    assert!(!has_object(&first).await);
    assert_eq!(served(&server, REPO, &digest).await, Some(data));
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn lets_a_mount_open_a_session_when_it_deletes_the_blob(db: PgPool) {
    let server = TestServer::start(&db).await;
    let data = content(15, 1000);
    let digest = sha256(&data);
    push_blob(&server, OTHER, &digest, &data).await;
    let manifest = image_in(&server, REPO, 16).await;
    push(&server, REPO, "v1", &manifest).await;

    // In one transaction, the mount still finds the blob in the repository
    // that it is taken out of.
    let mut tx = db.begin().await.unwrap();
    assert_eq!(gc::mark(&mut tx).await.unwrap().marked, 1);
    assert_eq!(gc::unlink(&mut tx, NONE, None).await.unwrap().removed, 1);
    assert_eq!(gc::delete_blobs(&mut tx, None).await.unwrap().removed, 1);
    let delete = async {
        held_up(&db).await;
        tx.commit().await.unwrap();
    };
    let query = format!("?mount={digest}&from={OTHER}");
    let (response, ()) = tokio::join!(post(&server, REPO, &query), delete);
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert!(response.headers().contains_key(LOCATION));

    assert_eq!(marked(&db, REPO, &digest).await, None);
    assert_eq!(key_of(&db, &digest).await, None);
    assert_eq!(drain(&db, &dev_store()).await.unwrap().deleted, 1);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn removes_a_repository_that_stayed_empty_for_the_grace_period(db: PgPool) {
    let server = TestServer::start(&db).await;
    empty_repo(&server, REPO).await;
    let response = post(&server, OTHER, "").await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let manifest = image_in(&server, "library/used", 17).await;
    push(&server, "library/used", "v1", &manifest).await;

    age(&db, "23 hours").await;
    assert_eq!(collect(&db, DAY).await, Collected::default());
    age(&db, "1 hour").await;
    let collected = collect(&db, DAY).await;
    assert_eq!(
        collected,
        Collected {
            repos: 1,
            ..Collected::default()
        }
    );
    assert_eq!(repos(&db).await, [OTHER, "library/used"]);

    let url = format!("{}/v2/{REPO}/tags/list", server.url);
    let response = server.client().get(url).send().await.unwrap();
    assert_eq!(
        failure(response).await,
        (StatusCode::NOT_FOUND, "NAME_UNKNOWN".to_owned())
    );
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn lets_a_push_create_the_repository_anew_that_it_removes(db: PgPool) {
    let server = TestServer::start(&db).await;
    let data = content(18, 1000);
    let digest = sha256(&data);
    push_blob(&server, OTHER, &digest, &data).await;
    let targets = ["library/index", "library/mount", "library/session"];
    for repo in targets {
        empty_repo(&server, repo).await;
    }

    let mut tx = db.begin().await.unwrap();
    assert_eq!(
        gc::remove_repos(&mut tx, NONE, None).await.unwrap().removed,
        3
    );
    let remove = async {
        all_held_up(&db, 3).await;
        tx.commit().await.unwrap();
    };
    let listing = index(&[]);
    let mount = format!("?mount={digest}&from={OTHER}");
    let (pushed, mounted, opened, ()) = tokio::join!(
        put(&server, "library/index", "v1", &listing),
        post(&server, "library/mount", &mount),
        post(&server, "library/session", ""),
        remove
    );
    assert_eq!(pushed.status(), StatusCode::CREATED);
    assert_eq!(mounted.status(), StatusCode::CREATED);
    assert_eq!(opened.status(), StatusCode::ACCEPTED);

    assert_eq!(
        repos(&db).await,
        ["library/index", "library/mount", OTHER, "library/session"]
    );
    assert_eq!(collect(&db, DAY).await.repos, 0);
    sweep(&db).await;
}

async fn repo_id(db: &PgPool, repo: &str) -> i64 {
    sqlx::query_scalar!("SELECT id FROM repos WHERE name = $1", repo)
        .fetch_one(db)
        .await
        .unwrap()
}

#[sqlx::test(migrations = false)]
async fn clears_a_repository_of_the_blobs_that_no_manifest_uses(db: PgPool) {
    let server = TestServer::start(&db).await;
    let manifest = image_in(&server, REPO, 20).await;
    push(&server, REPO, "v1", &manifest).await;
    let data = content(21, 1000);
    let unused = sha256(&data);
    push_blob(&server, REPO, &unused, &data).await;

    let mut tx = db.begin().await.unwrap();
    let repo_id = repo_id(&db, REPO).await;
    assert!(!gc::clear_repo(&mut tx, repo_id).await.unwrap());
    tx.commit().await.unwrap();
    assert_eq!(marked(&db, REPO, &unused).await, None);
    for used in blobs_of(&manifest) {
        assert_eq!(marked(&db, REPO, &used).await, Some(false));
    }
    assert_eq!(repos(&db).await, [REPO]);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn waits_for_a_manifest_that_is_being_pushed_to_the_repository_it_clears(db: PgPool) {
    let server = TestServer::start(&db).await;
    let manifest = image_in(&server, REPO, 24).await;
    push(&server, REPO, "v1", &index(&[])).await;
    let repo_id = repo_id(&db, REPO).await;

    // The push stops once it holds the blobs: it waits for the tag.
    let mut holding = db.begin().await.unwrap();
    sqlx::query!("SELECT FROM tags WHERE name = 'v1' FOR UPDATE")
        .execute(&mut *holding)
        .await
        .unwrap();
    let mut tx = db.begin().await.unwrap();
    let clear = async {
        held_up(&db).await;
        let commit = async {
            all_held_up(&db, 2).await;
            holding.commit().await.unwrap();
        };
        tokio::join!(gc::clear_repo(&mut tx, repo_id), commit).0
    };
    let (response, cleared) = tokio::join!(put(&server, REPO, "v1", &manifest), clear);
    assert_eq!(response.status(), StatusCode::CREATED);
    assert!(!cleared.unwrap());
    tx.commit().await.unwrap();
    for used in blobs_of(&manifest) {
        assert_eq!(marked(&db, REPO, &used).await, Some(false));
    }
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn makes_a_push_wait_and_create_the_repository_anew_that_it_clears(db: PgPool) {
    let server = TestServer::start(&db).await;
    let data = content(22, 1000);
    let digest = sha256(&data);
    push_blob(&server, OTHER, &digest, &data).await;
    let mount = format!("?mount={digest}&from={OTHER}");
    for repo in ["library/index", "library/mount", "library/session"] {
        push_blob(&server, repo, &digest, &data).await;
        let former = repo_id(&db, repo).await;
        let mut tx = db.begin().await.unwrap();
        assert!(gc::clear_repo(&mut tx, former).await.unwrap(), "{repo}");
        let commit = async {
            held_up(&db).await;
            tx.commit().await.unwrap();
        };
        let push = async {
            match repo {
                "library/index" => put(&server, repo, "v1", &index(&[])).await,
                "library/mount" => post(&server, repo, &mount).await,
                _ => post(&server, repo, "").await,
            }
        };
        let (response, ()) = tokio::join!(push, commit);
        assert!(response.status().is_success(), "{repo}");
        assert_ne!(repo_id(&db, repo).await, former);
        let linked = marked(&db, repo, &digest).await;
        assert_eq!(linked, (repo == "library/mount").then_some(false), "{repo}");
    }
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn clears_no_repository_while_it_marks(db: PgPool) {
    let server = TestServer::start(&db).await;
    empty_repo(&server, REPO).await;
    let repo_id = repo_id(&db, REPO).await;

    let mut marking = db.begin().await.unwrap();
    gc::mark(&mut marking).await.unwrap();
    let mut clearing = db.begin().await.unwrap();
    let commit = async {
        held_up(&db).await;
        marking.commit().await.unwrap();
    };
    let (cleared, ()) = tokio::join!(gc::clear_repo(&mut clearing, repo_id), commit);
    assert!(cleared.unwrap());

    image_in(&server, OTHER, 23).await;
    let mut marking = db.begin().await.unwrap();
    let meanwhile = gc::mark(&mut marking).await.unwrap();
    assert_eq!(meanwhile, Marked::default());
    clearing.commit().await.unwrap();
    assert_eq!(gc::mark(&mut marking).await.unwrap().marked, 2);
    marking.commit().await.unwrap();
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn marks_in_one_transaction_at_a_time(db: PgPool) {
    let server = TestServer::start(&db).await;
    image_in(&server, REPO, 19).await;

    let mut first = db.begin().await.unwrap();
    let mut second = db.begin().await.unwrap();
    let marked = gc::mark(&mut first).await.unwrap();
    assert_eq!(
        marked,
        Marked {
            marked: 2,
            unmarked: 0
        }
    );
    let meanwhile = timeout(Duration::from_secs(10), gc::mark(&mut second));
    assert_eq!(meanwhile.await.unwrap().unwrap(), Marked::default());
    first.commit().await.unwrap();
    second.commit().await.unwrap();
    sweep(&db).await;
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn goes_through_more_garbage_than_a_batch_holds(db: PgPool) {
    let mut connection = db.acquire().await.unwrap();
    let namespace = root_namespace(&mut connection).await;
    let count = BATCH as i32 + 1;
    sqlx::query!(
        "INSERT INTO repos (name, namespace_id)
         SELECT 'library/app' || number, $2 FROM generate_series(1, $1) AS number",
        count,
        namespace
    )
    .execute(&db)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO blobs (digest, size, storage_key)
         SELECT 'sha256:' || lpad(to_hex(id), 64, '0'), 0, 'blobs/' || gen_random_uuid()
         FROM repos"
    )
    .execute(&db)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO repo_blobs (repo_id, digest)
         SELECT id, 'sha256:' || lpad(to_hex(id), 64, '0') FROM repos"
    )
    .execute(&db)
    .await
    .unwrap();

    let all = count as u64;
    let collected = collect(&db, NONE).await;
    assert_eq!(
        collected,
        Collected {
            marked: all,
            unmarked: 0,
            unlinked: all,
            blobs: all,
            repos: all,
        }
    );
    assert_eq!(queue(&db).await.len(), count as usize);
    assert!(repos(&db).await.is_empty());
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn collects_garbage_time_after_time(db: PgPool) {
    let interval = Duration::from_millis(10);
    let metrics = Arc::new(Metrics::new());
    let collector = gc::run(db.clone().into(), Arc::clone(&metrics), NONE, interval);
    let collector = tokio::spawn(collector);

    for number in 0..2 {
        sqlx::query!(
            "INSERT INTO blobs (digest, size, storage_key)
             VALUES ('sha256:' || repeat('0', 64), 0, 'blobs/' || $1::text)",
            number.to_string()
        )
        .execute(&db)
        .await
        .unwrap();
        timeout(Duration::from_secs(10), async {
            while queue(&db).await.len() <= number {
                sleep(interval).await;
            }
        })
        .await
        .unwrap();
    }
    eventually("the passes were never counted", async || {
        let metrics = metrics.render();
        let passes = sample(
            &metrics,
            r#"shelter_job_passes_total{shelter_job="gc",result="ok"}"#,
        );
        passes >= Some(2.0) && sample(&metrics, "shelter_gc_blobs_deleted_total") == Some(2.0)
    })
    .await;

    collector.abort();
    assert!(collector.await.unwrap_err().is_cancelled());
}

/// An image that the registry took.
struct Taken {
    repo: String,
    tag: String,
    manifest: Vec<u8>,
    blobs: [Vec<u8>; 2],
}

/// Gets blob `data` into repository `repo` the way a client does: it asks
/// whether the blob is there, and if not, mounts it from repository
/// `other` or uploads it.
async fn provide(server: &TestServer, repo: &str, other: &str, data: &[u8], mount: bool) {
    let digest = sha256(data);
    let response = blob_request(server, Method::HEAD, repo, &digest).await;
    if response.status() == StatusCode::OK {
        return;
    }
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    if mount {
        let query = format!("?mount={digest}&from={other}");
        let response = post(server, repo, &query).await;
        if response.status() == StatusCode::CREATED {
            return;
        }
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        let location = response.headers()[LOCATION].to_str().unwrap();
        let url = format!("{}{location}", server.url);
        let response = server.client().delete(url).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
    }
    push_blob(server, repo, &digest, data).await;
}

/// Pushes images to two repositories, each with a config that other
/// images have too and a layer of its own. A push that misses a blob
/// starts over, a few times. Every try counts in `tries`.
async fn push_images(server: &TestServer, pusher: u32, tries: &Cell<u32>) -> Vec<Taken> {
    let repos = [REPO, OTHER];
    let mut taken = Vec::new();
    for round in 0..8 {
        let side = ((pusher + round) % 2) as usize;
        let (repo, other) = (repos[side], repos[1 - side]);
        let (config, layer) = (9000 + round % 3, 100 * pusher + round);
        let blobs = [content(config, 500), content(layer, 500)];
        let manifest = image(&absent(OCI_CONFIG, config), &[absent(OCI_LAYER, layer)]);
        let tag = format!("pusher{pusher}-round{round}");
        for attempt in 0..5 {
            tries.set(tries.get() + 1);
            let mount = (pusher + attempt).is_multiple_of(2);
            for data in &blobs {
                provide(server, repo, other, data, mount).await;
            }
            let response = put(server, repo, &tag, &manifest).await;
            if response.status() == StatusCode::CREATED {
                let repo = repo.to_owned();
                taken.push(Taken {
                    repo,
                    tag,
                    manifest,
                    blobs,
                });
                break;
            }
            assert_eq!(
                failure(response).await,
                (StatusCode::BAD_REQUEST, "MANIFEST_BLOB_UNKNOWN".to_owned())
            );
        }
    }
    taken
}

/// Collects garbage with no grace period and deletes its objects, once
/// for every two tries of a push, until `done`. So a pass comes between
/// the blobs and the manifest of some pushes and not of all, however
/// fast the pushes are.
async fn collect_between(db: &PgPool, tries: &Cell<u32>, done: &Cell<bool>) {
    let store = dev_store();
    let mut seen = 0;
    while !done.get() {
        if tries.get() < seen + 2 {
            sleep(Duration::from_millis(1)).await;
            continue;
        }
        seen = tries.get();
        collect(db, NONE).await;
        drain(db, &store).await.unwrap();
    }
}

#[sqlx::test(migrations = false)]
async fn loses_nothing_of_the_images_it_takes_while_it_collects(db: PgPool) {
    let server = TestServer::start(&db).await;
    let (tries, done) = (Cell::new(0), Cell::new(false));

    let pushing = async {
        let pushers = (0..4).map(|pusher| push_images(&server, pusher, &tries));
        let taken = join_all(pushers).await;
        done.set(true);
        taken.into_iter().flatten().collect::<Vec<Taken>>()
    };
    let collecting = join(
        collect_between(&db, &tries, &done),
        collect_between(&db, &tries, &done),
    );
    let (taken, ((), ())) = join(pushing, collecting).await;
    collect(&db, NONE).await;
    drain(&db, &dev_store()).await.unwrap();

    assert!(!taken.is_empty());
    for image in &taken {
        let url = format!("{}/v2/{}/manifests/{}", server.url, image.repo, image.tag);
        let response = server.client().get(url).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{}", image.tag);
        assert_eq!(response.bytes().await.unwrap(), image.manifest);
        for data in &image.blobs {
            let sent = served(&server, &image.repo, &sha256(data)).await;
            assert_eq!(sent.as_ref(), Some(data), "{}", image.tag);
        }
    }
    sweep(&db).await;
}

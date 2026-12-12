//! The scrub: what it makes of a bucket and a database that don't agree.

use std::time::Duration;

use bytes::Bytes;
use chrono::{DateTime, Utc};
use reqwest::StatusCode;
use reqwest::header::LOCATION;
use shelter::scrub::{Compared, ORPHAN_AGE, Rehashed, compare, rehash, scrub};
use shelter::storage::{Key, Listed};
use sqlx::PgPool;

use crate::common::{TestServer, content, dev_store, push_blob, root_namespace, sha256};

const REPO: &str = "library/app";
const HOUR: Duration = Duration::from_secs(60 * 60);

/// The key that is in place `number` among the keys of a test.
fn key(number: u32) -> Key {
    Key::parse(&format!("blobs/{number:08x}-0000-4000-8000-000000000000")).unwrap()
}

/// The time by the clock of the database.
async fn now(db: &PgPool) -> DateTime<Utc> {
    sqlx::query_scalar!(r#"SELECT now() AS "now!""#)
        .fetch_one(db)
        .await
        .unwrap()
}

/// Records a blob that has the object at `key` and is `age` old.
async fn blob_at(db: &PgPool, key: &Key, age: Duration) {
    sqlx::query!(
        "INSERT INTO blobs (digest, size, storage_key, created_at)
         VALUES ('sha256:' || encode(sha256($1::text::bytea), 'hex'), 7, $1,
                 now() - make_interval(secs => $2))",
        key.as_str(),
        age.as_secs_f64()
    )
    .execute(db)
    .await
    .unwrap();
}

/// Records an upload session that has the rest object at `rest` and a
/// multipart upload of the object at `multipart`.
async fn session_with(db: &PgPool, rest: &Key, multipart: &Key) {
    let root = root_namespace(&mut db.acquire().await.unwrap()).await;
    sqlx::query!(
        "INSERT INTO repos (name, namespace_id) VALUES ($1, $2) ON CONFLICT DO NOTHING",
        REPO,
        root
    )
    .execute(db)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO uploads (repo_id, algorithm, hash_state, rest_key, multipart_key, multipart_id)
         SELECT id, 'sha256', '', $2, $3, 'upload' FROM repos WHERE name = $1",
        REPO,
        rest.as_str(),
        multipart.as_str()
    )
    .execute(db)
    .await
    .unwrap();
}

/// The keys in the deletion queue, in order.
async fn queue(db: &PgPool) -> Vec<String> {
    sqlx::query_scalar!("SELECT storage_key FROM deletions ORDER BY storage_key")
        .fetch_all(db)
        .await
        .unwrap()
}

async fn blobs(db: &PgPool) -> i64 {
    sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM blobs"#)
        .fetch_one(db)
        .await
        .unwrap()
}

async fn key_of(db: &PgPool, digest: &str) -> Key {
    let key = sqlx::query_scalar!("SELECT storage_key FROM blobs WHERE digest = $1", digest)
        .fetch_one(db)
        .await
        .unwrap();
    Key::parse(&key).unwrap()
}

/// Pushes a blob of its own and returns the key of its object.
async fn pushed(server: &TestServer, db: &PgPool, seed: u32) -> Key {
    let data = content(seed, 500);
    push_blob(server, REPO, &sha256(&data), &data).await;
    key_of(db, &sha256(&data)).await
}

fn orphans(orphans: u64) -> Compared {
    Compared {
        orphans,
        missing: 0,
    }
}

fn missing(missing: u64) -> Compared {
    Compared {
        orphans: 0,
        missing,
    }
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn queues_the_old_objects_that_nothing_names(db: PgPool) {
    let [old, young, blob, rest, multipart, queued] = [1, 2, 3, 4, 5, 6].map(key);
    blob_at(&db, &blob, 2 * ORPHAN_AGE).await;
    session_with(&db, &rest, &multipart).await;
    sqlx::query!(
        "INSERT INTO deletions (storage_key) VALUES ($1)",
        queued.as_str()
    )
    .execute(&db)
    .await
    .unwrap();
    let started = now(&db).await;
    let listed = |key: &Key, age: Duration| Listed {
        key: key.clone(),
        modified: started - age,
    };
    let page = [
        listed(&old, ORPHAN_AGE),
        listed(&young, ORPHAN_AGE - Duration::from_secs(1)),
        listed(&blob, 2 * ORPHAN_AGE),
        listed(&rest, 2 * ORPHAN_AGE),
        listed(&multipart, 2 * ORPHAN_AGE),
        listed(&queued, 2 * ORPHAN_AGE),
    ];

    let compared = compare(&db, None, &page, started, ORPHAN_AGE).await;
    assert_eq!(compared.unwrap(), orphans(1));
    assert_eq!(queue(&db).await, [old.as_str(), queued.as_str()]);

    let compared = compare(&db, None, &page, started, ORPHAN_AGE).await;
    assert_eq!(compared.unwrap(), orphans(0));
    let compared = compare(&db, None, &page, started, Duration::ZERO).await;
    assert_eq!(compared.unwrap(), orphans(1));
    assert_eq!(
        queue(&db).await,
        [old.as_str(), young.as_str(), queued.as_str()]
    );
    assert_eq!(blobs(&db).await, 1);
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn reports_the_blobs_that_have_no_object(db: PgPool) {
    let keys = [1, 2, 3, 4, 5, 6].map(key);
    for key in &keys[..5] {
        blob_at(&db, key, HOUR).await;
    }
    let started = now(&db).await;
    blob_at(&db, &keys[5], Duration::ZERO).await;
    let listed = |number: usize| Listed {
        key: keys[number - 1].clone(),
        modified: started - HOUR,
    };
    let after = |number: usize| Some(&keys[number - 1]);
    let compared = async |after: Option<&Key>, page: &[Listed]| {
        let compared = compare(&db, after, page, started, ORPHAN_AGE).await;
        compared.unwrap()
    };

    assert_eq!(compared(None, &[listed(1), listed(3)]).await, missing(1));
    assert_eq!(compared(after(3), &[]).await, missing(2));
    assert_eq!(compared(None, &[listed(1), listed(2)]).await, missing(0));
    assert_eq!(compared(after(2), &[listed(5)]).await, missing(2));
    assert_eq!(compared(after(3), &[listed(4)]).await, missing(0));
    assert_eq!(compared(after(4), &[listed(5)]).await, missing(0));
    assert_eq!(compared(after(5), &[]).await, missing(0));
    assert_eq!(compared(None, &[]).await, missing(5));

    assert_eq!(blobs(&db).await, 6);
    assert!(queue(&db).await.is_empty());
}

/// The other tests write to the bucket while these scrub it. So these go
/// by their own objects only, and delete nothing that the scrub queued:
/// to a database of a test, what the others keep there are orphans.
#[sqlx::test(migrations = false)]
async fn compares_the_bucket_with_the_database(db: PgPool) {
    let server = TestServer::start(&db).await;
    let store = dev_store();
    let blob = pushed(&server, &db, 1).await;
    let lost = pushed(&server, &db, 2).await;
    store.delete(&lost).await.unwrap();
    let url = format!("{}/v2/{REPO}/blobs/uploads/", server.url);
    let response = server.client().post(url).send().await.unwrap();
    let url = format!(
        "{}{}",
        server.url,
        response.headers()[LOCATION].to_str().unwrap()
    );
    let response = server.client().patch(url).body("the rest").send().await;
    assert_eq!(response.unwrap().status(), StatusCode::ACCEPTED);
    let rest = sqlx::query_scalar!(r#"SELECT rest_key AS "key!" FROM uploads"#)
        .fetch_one(&db)
        .await
        .unwrap();
    let orphan = Key::random();
    store
        .put(&orphan, Bytes::from_static(b"orphan"))
        .await
        .unwrap();

    let scrubbed = scrub(&db, &store, ORPHAN_AGE, 0).await.unwrap();
    assert!(scrubbed.objects >= 3, "{scrubbed:?}");
    assert_eq!(scrubbed.missing, 1);
    assert_eq!(
        (scrubbed.rehashed, scrubbed.corrupt, scrubbed.unread),
        (0, 0, 0)
    );
    assert!(!queue(&db).await.contains(&orphan.as_str().to_owned()));

    let scrubbed = scrub(&db, &store, Duration::ZERO, 10).await.unwrap();
    assert!(scrubbed.orphans >= 1, "{scrubbed:?}");
    assert_eq!(scrubbed.missing, 1);
    assert_eq!(
        (scrubbed.rehashed, scrubbed.corrupt, scrubbed.unread),
        (1, 0, 1)
    );
    let queue = queue(&db).await;
    assert!(queue.contains(&orphan.as_str().to_owned()));
    assert!(!queue.contains(&blob.as_str().to_owned()));
    assert!(!queue.contains(&rest));
    assert_eq!(blobs(&db).await, 2);

    for key in [&blob, &orphan, &Key::parse(&rest).unwrap()] {
        store.delete(key).await.unwrap();
    }
}

#[sqlx::test(migrations = false)]
async fn hashes_blobs_again(db: PgPool) {
    let server = TestServer::start(&db).await;
    let store = dev_store();
    let intact = pushed(&server, &db, 1).await;
    let changed = pushed(&server, &db, 2).await;
    let lost = pushed(&server, &db, 3).await;
    store
        .put(&changed, Bytes::from_static(b"other bytes"))
        .await
        .unwrap();
    store.delete(&lost).await.unwrap();

    assert_eq!(rehash(&db, &store, 0).await.unwrap(), Rehashed::default());
    let one = rehash(&db, &store, 1).await.unwrap();
    assert_eq!(one.rehashed + one.unread, 1);
    assert_eq!(
        rehash(&db, &store, 10).await.unwrap(),
        Rehashed {
            rehashed: 2,
            corrupt: 1,
            unread: 1
        }
    );
    assert_eq!(blobs(&db).await, 3);

    for key in [&intact, &changed] {
        store.delete(key).await.unwrap();
    }
}

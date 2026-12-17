//! The janitor: the upload sessions it ends and the ones it leaves.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use reqwest::header::LOCATION;
use reqwest::{Response, StatusCode};
use shelter::api::uploads::claim::Claim;
use shelter::api::uploads::janitor::{self, Swept, sweep};
use shelter::config::{Config, Secret};
use shelter::metrics::Metrics;
use shelter::name::RepoName;
use shelter::storage::{Key, MIN_PART_SIZE, Store};
use sqlx::PgPool;
use tokio::time::{sleep, timeout};
use uuid::Uuid;

use crate::common::{self, TestServer, content, dev_config, dev_storage, dev_store, failure};

const REPO: &str = "library/app";
const MIB: usize = 1024 * 1024;
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
const NEVER: Duration = Duration::from_secs(3600);

/// The dev stack's configuration with the smallest parts there are, so
/// that a session with a few megabytes has a multipart upload.
fn small_parts(db: &PgPool) -> Config {
    let mut config = dev_config(db);
    config.storage.part_size = MIN_PART_SIZE;
    config
}

/// Opens a session and returns its location.
async fn start(server: &TestServer) -> String {
    let url = format!("{}/v2/{REPO}/blobs/uploads/", server.url);
    let response = server.client().post(url).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    response.headers()[LOCATION].to_str().unwrap().to_owned()
}

async fn patch(server: &TestServer, location: &str, chunk: &[u8]) -> Response {
    let url = format!("{}{location}", server.url);
    let request = server.client().patch(url).body(chunk.to_vec());
    request.send().await.unwrap()
}

/// Opens a session and gives it `size` bytes.
async fn session_of(server: &TestServer, size: usize) -> String {
    let location = start(server).await;
    for chunk in content(size as u32, size).chunks(5 * MIB) {
        let response = patch(server, &location, chunk).await;
        assert_eq!(response.status(), StatusCode::ACCEPTED);
    }
    location
}

fn id_of(location: &str) -> Uuid {
    Uuid::try_parse(location.rsplit('/').next().unwrap()).unwrap()
}

/// Whether the registry still has the session.
async fn is_there(server: &TestServer, location: &str) -> bool {
    let url = format!("{}{location}", server.url);
    let response = server.client().get(url).send().await.unwrap();
    if response.status() == StatusCode::NO_CONTENT {
        return true;
    }
    assert_eq!(
        failure(response).await,
        (StatusCode::NOT_FOUND, "BLOB_UPLOAD_UNKNOWN".to_owned())
    );
    false
}

/// The rest object of a session, and its multipart upload: the key and
/// the id.
async fn objects(db: &PgPool, location: &str) -> (Option<String>, Option<(String, String)>) {
    let row = sqlx::query!(
        "SELECT rest_key, multipart_key, multipart_id FROM uploads WHERE id = $1",
        id_of(location)
    )
    .fetch_one(db)
    .await
    .unwrap();
    (row.rest_key, row.multipart_key.zip(row.multipart_id))
}

/// Whether the store still takes parts for a multipart upload.
async fn takes_parts(multipart: &(String, String)) -> bool {
    let (key, upload) = multipart;
    let key = Key::parse(key).unwrap();
    let part = Bytes::from_static(b"more");
    dev_store().put_part(&key, upload, 2, part).await.is_ok()
}

/// Makes the sessions look to the janitor as they will in `time`, an
/// interval as PostgreSQL reads it.
async fn age(db: &PgPool, time: &str) {
    sqlx::query!(
        "UPDATE uploads SET updated_at = updated_at - $1::text::interval",
        time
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

async fn is_claimed(db: &PgPool, location: &str) -> bool {
    sqlx::query_scalar!(
        r#"SELECT claim IS NOT NULL AS "claimed!" FROM uploads WHERE id = $1"#,
        id_of(location)
    )
    .fetch_one(db)
    .await
    .unwrap()
}

fn ended(ended: u64) -> Swept {
    Swept { ended, failed: 0 }
}

#[sqlx::test(migrations = false)]
async fn ends_the_sessions_that_took_nothing_for_long(db: PgPool) {
    let server = TestServer::start_with(small_parts(&db)).await;
    let store = dev_store();
    let empty = start(&server).await;
    let small = session_of(&server, 1000).await;
    let large = session_of(&server, 5 * MIB + 1000).await;
    let resumed = session_of(&server, 2000).await;
    let (small_rest, _) = objects(&db, &small).await;
    let (large_rest, multipart) = objects(&db, &large).await;
    let (small_rest, large_rest) = (small_rest.unwrap(), large_rest.unwrap());
    let multipart = multipart.unwrap();
    // A request that died with its instance left its claim on a session.
    sqlx::query!(
        "UPDATE uploads SET claim = gen_random_uuid(), claimed_until = now() WHERE id = $1",
        id_of(&small)
    )
    .execute(&db)
    .await
    .unwrap();

    age(&db, "23 hours").await;
    assert_eq!(sweep(&db, &store, DAY).await.unwrap(), ended(0));
    age(&db, "1 hour").await;
    let (replaced_rest, _) = objects(&db, &resumed).await;
    let response = patch(&server, &resumed, b"more").await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let new = start(&server).await;

    assert_eq!(sweep(&db, &store, DAY).await.unwrap(), ended(3));
    for gone in [&empty, &small, &large] {
        assert!(!is_there(&server, gone).await, "{gone}");
    }
    let mut spare = [small_rest, large_rest, replaced_rest.unwrap()];
    spare.sort();
    assert_eq!(queue(&db).await, spare);
    assert!(!takes_parts(&multipart).await);

    for kept in [&resumed, &new] {
        assert!(is_there(&server, kept).await, "{kept}");
        let response = patch(&server, kept, b"more").await;
        assert_eq!(response.status(), StatusCode::ACCEPTED);
    }
    assert_eq!(sweep(&db, &store, DAY).await.unwrap(), ended(0));
    common::sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn leaves_a_session_that_a_request_works_on(db: PgPool) {
    let server = TestServer::start(&db).await;
    let store = dev_store();
    let location = session_of(&server, 1000).await;
    age(&db, "2 days").await;
    let repo = RepoName::parse(REPO).unwrap();
    let claim = Claim::take(&db, &repo, id_of(&location), NEVER, NEVER).await;
    let claim = claim.unwrap();

    assert_eq!(sweep(&db, &store, DAY).await.unwrap(), ended(0));
    assert!(is_there(&server, &location).await);
    assert!(is_claimed(&db, &location).await);
    assert!(queue(&db).await.is_empty());

    claim.release(&db).await;
    assert_eq!(sweep(&db, &store, DAY).await.unwrap(), ended(1));
    assert!(!is_there(&server, &location).await);
    common::sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn leaves_a_session_whose_upload_it_could_not_abort(db: PgPool) {
    let server = TestServer::start_with(small_parts(&db)).await;
    let small = session_of(&server, 1000).await;
    let large = session_of(&server, 5 * MIB).await;
    let (_, multipart) = objects(&db, &large).await;
    let multipart = multipart.unwrap();
    age(&db, "2 days").await;
    let mut storage = dev_storage();
    storage.credentials.secret_access_key = Secret::new("0".repeat(64));

    let swept = sweep(&db, &Store::new(&storage).unwrap(), DAY).await;
    assert_eq!(
        swept.unwrap(),
        Swept {
            ended: 1,
            failed: 1
        }
    );
    assert!(!is_there(&server, &small).await);
    assert!(is_there(&server, &large).await);
    assert!(!is_claimed(&db, &large).await);
    assert!(takes_parts(&multipart).await);

    assert_eq!(sweep(&db, &dev_store(), DAY).await.unwrap(), ended(1));
    assert!(!is_there(&server, &large).await);
    assert!(!takes_parts(&multipart).await);
    common::sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn ends_stale_sessions_time_after_time(db: PgPool) {
    let server = TestServer::start(&db).await;
    let interval = Duration::from_millis(10);
    let metrics = Arc::new(Metrics::new());
    let janitor = janitor::run(
        db.clone().into(),
        dev_store(),
        Arc::clone(&metrics),
        Duration::ZERO,
        interval,
    );
    let janitor = tokio::spawn(janitor);

    for _ in 0..2 {
        let location = start(&server).await;
        timeout(Duration::from_secs(10), async {
            while is_there(&server, &location).await {
                sleep(interval).await;
            }
        })
        .await
        .unwrap();
    }
    common::eventually("the passes were never counted", async || {
        let metrics = metrics.render();
        let ended = common::sample(&metrics, "shelter_janitor_uploads_ended_total");
        let passes = r#"shelter_job_passes_total{shelter_job="janitor",result="ok"}"#;
        ended == Some(2.0) && common::sample(&metrics, passes) >= Some(2.0)
    })
    .await;

    janitor.abort();
    assert!(janitor.await.unwrap_err().is_cancelled());
    common::sweep(&db).await;
}

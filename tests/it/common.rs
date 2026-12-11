use std::env;
use std::ops::Range;
use std::path::Path;
use std::time::Duration;

use anyhow::Result;
use bytes::Bytes;
use futures_util::TryStreamExt;
use reqwest::{Response, StatusCode};
use serde_json::Value;
use sha2::{Digest as _, Sha256, Sha512};
use shelter::config::{Config, Secret, Storage};
use shelter::server::Server;
use shelter::storage::{Key, Store};
use sqlx::{ConnectOptions, PgPool};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};

/// The configuration of the dev stack, `dev/config.toml`. `SHELTER_DEV_HOST`
/// replaces the address the object store is reached at, as it does for
/// Docker Compose.
fn dev_stack() -> Config {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("dev/config.toml");
    let mut config = Config::load(&path).unwrap();
    if let Ok(host) = env::var("SHELTER_DEV_HOST") {
        config.storage.endpoint.set_host(Some(&host)).unwrap();
    }
    config
}

/// The configuration of the dev stack, with the database of `db` in place
/// of the stack's own and a free port to listen on.
pub fn dev_config(db: &PgPool) -> Config {
    let mut config = dev_stack();
    config.listen = "127.0.0.1:0".parse().unwrap();
    config.database.url = Secret::new(db.connect_options().to_url_lossy());
    config
}

/// The `[storage]` section of the dev stack's configuration.
pub fn dev_storage() -> Storage {
    dev_stack().storage
}

/// The bucket of the dev stack.
pub fn dev_store() -> Store {
    Store::new(&dev_storage()).unwrap()
}

/// The bytes of an object, or of a range of it.
pub async fn read(store: &Store, key: &Key, range: Option<Range<u64>>) -> Result<Vec<u8>> {
    let pieces: Vec<Bytes> = store.get(key, range).await?.try_collect().await?;
    Ok(pieces.concat())
}

/// An HTTP client that goes straight to the server, whatever proxy the
/// environment names.
pub fn client() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().build().unwrap()
}

/// A shelter instance on the dev stack, serving on a port of its own.
pub struct TestServer {
    /// The URL of the server, without a trailing slash.
    pub url: String,
    stop: oneshot::Sender<()>,
    server: JoinHandle<Result<()>>,
}

impl TestServer {
    /// Starts a server on the database of `db`, the pool that
    /// `#[sqlx::test]` hands to a test. With `migrations = false` that
    /// database is empty, and the server creates the schema as it does in
    /// production. It needs the dev stack, like the tests that use it.
    ///
    /// The server stops when this is dropped. Its connections to the
    /// database go with it, and a test's database can't be dropped before
    /// they do.
    pub async fn start(db: &PgPool) -> Self {
        Self::start_with(dev_config(db)).await
    }

    /// Starts a server that is configured as `config` says.
    pub async fn start_with(config: Config) -> Self {
        let server = Server::start(&config)
            .await
            .expect("shelter should start on the dev stack (`docker compose up -d --wait`)");
        let url = format!("http://{}", server.local_addr().unwrap());
        let (stop, stopped) = oneshot::channel::<()>();
        let server = tokio::spawn(server.run(async move {
            stopped.await.ok();
        }));
        Self { url, stop, server }
    }

    /// Stops the server the way a signal does and waits for it to finish.
    pub async fn stop(self) {
        self.stop.send(()).unwrap();
        self.server.await.unwrap().unwrap();
    }
}

/// `size` bytes that look random, so that a piece of them out of place
/// shows.
pub fn content(seed: u32, size: usize) -> Vec<u8> {
    let mut state = seed.wrapping_mul(2_654_435_761) | 1;
    let bytes = std::iter::repeat_with(|| {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        (state >> 8) as u8
    });
    bytes.take(size).collect()
}

fn hex(hash: &[u8]) -> String {
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The SHA-256 digest of `data`, as a client spells it.
pub fn sha256(data: &[u8]) -> String {
    format!("sha256:{}", hex(&Sha256::digest(data)))
}

/// The SHA-512 digest of `data`, as a client spells it.
pub fn sha512(data: &[u8]) -> String {
    format!("sha512:{}", hex(&Sha512::digest(data)))
}

/// Pushes `data` to repository `repo` as the blob `digest`.
pub async fn push_blob(server: &TestServer, repo: &str, digest: &str, data: &[u8]) {
    let url = format!("{}/v2/{repo}/blobs/uploads/?digest={digest}", server.url);
    let request = client().post(url).body(data.to_vec());
    let response = request.send().await.unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
}

/// The events about repository `repo`, oldest first: the kind, the tag and
/// the digest of each.
pub async fn events(db: &PgPool, repo: &str) -> Vec<(String, Option<String>, Option<String>)> {
    let events = sqlx::query!(
        "SELECT kind, tag, digest FROM events WHERE repo = $1 ORDER BY id",
        repo
    )
    .fetch_all(db)
    .await
    .unwrap();
    let events = events.into_iter();
    events
        .map(|event| (event.kind, event.tag, event.digest))
        .collect()
}

/// The status of a response and the code of the error in it.
pub async fn failure(response: Response) -> (StatusCode, String) {
    let status = response.status();
    let body: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    let errors = body["errors"].as_array().unwrap();
    assert_eq!(errors.len(), 1);
    (status, errors[0]["code"].as_str().unwrap().to_owned())
}

/// Waits until a lock holds a statement of the server up.
pub async fn held_up(db: &PgPool) {
    let waiting = async {
        loop {
            let held_up = sqlx::query_scalar!(
                r#"SELECT count(*) AS "count!" FROM pg_stat_activity
                   WHERE datname = current_database() AND wait_event_type = 'Lock'"#
            )
            .fetch_one(db)
            .await
            .unwrap();
            if held_up > 0 {
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
    };
    timeout(Duration::from_secs(10), waiting)
        .await
        .expect("no statement was held up by a lock");
}

/// Deletes from the bucket what the uploads to this database put there.
pub async fn sweep(db: &PgPool) {
    let store = dev_store();
    let keys = sqlx::query_scalar!(
        r#"SELECT storage_key AS "key!" FROM blobs
           UNION SELECT storage_key FROM deletions
           UNION SELECT rest_key FROM uploads WHERE rest_key IS NOT NULL"#
    )
    .fetch_all(db)
    .await
    .unwrap();
    for key in keys.iter().filter_map(|key| Key::parse(key)) {
        store.delete(&key).await.unwrap();
    }
    let uploads = sqlx::query!(
        r#"SELECT multipart_key AS "key!", multipart_id AS "id!" FROM uploads
           WHERE multipart_key IS NOT NULL"#
    )
    .fetch_all(db)
    .await
    .unwrap();
    for upload in uploads {
        if let Some(key) = Key::parse(&upload.key) {
            store.abort_multipart(&key, &upload.id).await.ok();
        }
    }
}

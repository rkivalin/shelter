use std::env;
use std::ops::Range;
use std::path::Path;

use anyhow::Result;
use bytes::Bytes;
use futures_util::TryStreamExt;
use shelter::config::{Config, Secret, Storage};
use shelter::server::Server;
use shelter::storage::{Key, Store};
use sqlx::{ConnectOptions, PgPool};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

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

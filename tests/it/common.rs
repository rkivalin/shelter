use std::env;
use std::future::pending;
use std::io;
use std::net::SocketAddr;
use std::ops::Range;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use anyhow::Result;
use bytes::Bytes;
use futures_util::{TryStreamExt, stream};
use reqwest::header::AUTHORIZATION;
use reqwest::header::{CONTENT_TYPE, LINK};
use reqwest::{Body, Method, RequestBuilder, Response, StatusCode, Url};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256, Sha512};
use shelter::access::Principal;
use shelter::access::bearer::{Access, Signer};
use shelter::access::managed::Principals;
use shelter::access::tokens::{AccessToken, Uses};
use shelter::api::Endpoint;
use shelter::config::{Config, Secret, Storage};
use shelter::server::Server;
use shelter::storage::{Key, Store};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{ConnectOptions, Connection, PgConnection, PgPool};
use tokio::io::copy_bidirectional;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};

pub const OCI_MANIFEST: &str = "application/vnd.oci.image.manifest.v1+json";
pub const OCI_INDEX: &str = "application/vnd.oci.image.index.v1+json";
pub const OCI_CONFIG: &str = "application/vnd.oci.image.config.v1+json";
pub const OCI_LAYER: &str = "application/vnd.oci.image.layer.v1.tar+gzip";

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
/// of the stack's own and free ports to listen on.
pub fn dev_config(db: &PgPool) -> Config {
    let mut config = dev_stack();
    config.listen = "127.0.0.1:0".parse().unwrap();
    config.metrics_listen = Some(config.listen);
    config.database.url = Secret::new(db.connect_options().to_url_lossy());
    config
}

/// The port that the dev stack publishes the hot standby of its database
/// server on.
const STANDBY_PORT: u16 = 15433;

fn on_standby(db: &PgPool) -> PgConnectOptions {
    let options = PgConnectOptions::clone(&db.connect_options());
    options.port(STANDBY_PORT)
}

/// Waits until the hot standby has everything that the database server of
/// `db` has committed so far, and returns a pool of connections to the
/// standby's copy of the database of `db`.
pub async fn standby(db: &PgPool) -> PgPool {
    let written = sqlx::query_scalar!(r#"SELECT pg_current_wal_lsn()::text AS "lsn!""#)
        .fetch_one(db)
        .await
        .unwrap();
    let options = on_standby(db);
    let mut server = PgConnection::connect_with(&options.clone().database("postgres"))
        .await
        .expect("the dev stack should have a hot standby (`docker compose up -d --wait`)");
    let waiting = async {
        loop {
            let replayed = sqlx::query_scalar!(
                r#"SELECT pg_last_wal_replay_lsn() >= $1::text::pg_lsn AS "replayed!""#,
                written
            );
            if replayed.fetch_one(&mut server).await.unwrap() {
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
    };
    timeout(Duration::from_secs(60), waiting)
        .await
        .expect("the standby never caught up");
    server.close().await.unwrap();
    PgPoolOptions::new().connect_lazy_with(options)
}

/// [`dev_config`] with the hot standby's copy of the database of `db`.
pub fn standby_config(db: &PgPool) -> Config {
    let mut config = dev_config(db);
    config.database.url = Secret::new(on_standby(db).to_url_lossy());
    config
}

/// `config` with the hot standby's copy of the database of `db` to fall
/// back to.
pub fn with_fallback(mut config: Config, db: &PgPool) -> Config {
    config.database.fallback_url = Some(Secret::new(on_standby(db).to_url_lossy()));
    config
}

/// Where a [`Switch`] leads.
#[derive(Clone, PartialEq)]
enum Target {
    /// To the server at this host and port.
    Server(String, u16),
    /// Nowhere: a connection is closed at once, as by a host whose
    /// database server is down.
    Down,
    /// Nowhere, without a word: a connection is never answered, as by a
    /// host that went away. Connections that it held are cut once it
    /// leads elsewhere, as by a host that comes back.
    Silent,
}

/// An address that leads to a database server, as an address that follows
/// the primary does: to the hot standby of the database server of a pool
/// and later to that server itself, while a standby takes over, or to a
/// server that goes away and comes back.
pub struct Switch {
    address: SocketAddr,
    target: watch::Sender<Target>,
    primary: (String, u16),
    connections: Arc<Mutex<Vec<JoinHandle<()>>>>,
    accepting: JoinHandle<()>,
}

impl Switch {
    /// An address that leads to the hot standby of the server of `db`.
    pub async fn to_standby(db: &PgPool) -> Self {
        let options = db.connect_options();
        let host = options.get_host().to_owned();
        Self::to(db, Target::Server(host, STANDBY_PORT)).await
    }

    /// An address that leads to the server of `db`.
    pub async fn to_primary(db: &PgPool) -> Self {
        let options = db.connect_options();
        let host = options.get_host().to_owned();
        Self::to(db, Target::Server(host, options.get_port())).await
    }

    async fn to(db: &PgPool, target: Target) -> Self {
        let options = db.connect_options();
        let primary = (options.get_host().to_owned(), options.get_port());
        let (target, leads) = watch::channel(target);
        let connections = Arc::new(Mutex::new(Vec::new()));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let accepting = tokio::spawn({
            let connections = Arc::clone(&connections);
            async move {
                loop {
                    let (client, _) = listener.accept().await.unwrap();
                    let connection = tokio::spawn(relay(client, leads.clone()));
                    connections.lock().unwrap().push(connection);
                }
            }
        });
        Self {
            address,
            target,
            primary,
            connections,
            accepting,
        }
    }

    fn options(&self, db: &PgPool) -> PgConnectOptions {
        let options = PgConnectOptions::clone(&db.connect_options());
        let address = self.address;
        options.host(&address.ip().to_string()).port(address.port())
    }

    /// A pool of connections through the address to the database of `db`,
    /// or to the standby's copy of it.
    pub fn pool(&self, db: &PgPool) -> PgPool {
        PgPoolOptions::new().connect_lazy_with(self.options(db))
    }

    /// [`dev_config`] with the database of `db` at the address.
    pub fn config(&self, db: &PgPool) -> Config {
        let mut config = dev_config(db);
        config.database.url = Secret::new(self.options(db).to_url_lossy());
        config
    }

    /// Makes the address lead to the server that the standby follows, and
    /// cuts the connections through it to anywhere else.
    pub fn lead_to_primary(&self) {
        let (host, port) = self.primary.clone();
        self.target.send_replace(Target::Server(host, port));
    }

    /// Makes the address lead nowhere: what a host does whose database
    /// server is down. It cuts the connections through it.
    pub fn go_down(&self) {
        self.target.send_replace(Target::Down);
    }

    /// Makes the address lead nowhere without a word: what a host does that
    /// went away. The connections through it are no longer answered.
    pub fn fall_silent(&self) {
        self.target.send_replace(Target::Silent);
    }
}

/// Passes the bytes of `client` on to where `leads` leads, until it leads
/// elsewhere.
async fn relay(mut client: TcpStream, mut leads: watch::Receiver<Target>) {
    let target = leads.borrow_and_update().clone();
    let (host, port) = match target {
        Target::Server(host, port) => (host, port),
        Target::Down => return,
        Target::Silent => {
            leads.changed().await.ok();
            return;
        }
    };
    let Ok(mut server) = TcpStream::connect((host, port)).await else {
        return;
    };
    tokio::select! {
        _ = copy_bidirectional(&mut client, &mut server) => {}
        _ = leads.changed() => {
            if *leads.borrow_and_update() == Target::Silent {
                leads.changed().await.ok();
            }
        }
    }
}

impl Drop for Switch {
    fn drop(&mut self) {
        self.accepting.abort();
        for connection in self.connections.lock().unwrap().drain(..) {
            connection.abort();
        }
    }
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
/// environment names. It sends no credentials.
pub fn client() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().build().unwrap()
}

/// The name of the principal that the tokens of [`TestServer::client`] are
/// issued to: the global admin of `dev/principals.toml`.
pub const ADMIN: &str = "dev-admin";

/// An HTTP client whose requests carry a bearer token that allows them, as
/// if the client had been to the token service as [`ADMIN`] first.
pub struct Authorized {
    client: reqwest::Client,
    signer: Arc<Signer>,
}

impl Authorized {
    /// A request with a token that allows pulling, pushing and deleting in
    /// the repository the URL names, pulling from the repository of a
    /// `from` parameter, and listing the repositories.
    pub fn request(&self, method: Method, url: impl AsRef<str>) -> RequestBuilder {
        let url = url.as_ref();
        let request = self.client.request(method, url);
        match bearer(&self.signer, url) {
            Some(token) => request.header(AUTHORIZATION, format!("Bearer {token}")),
            None => request,
        }
    }

    pub fn get(&self, url: impl AsRef<str>) -> RequestBuilder {
        self.request(Method::GET, url)
    }

    pub fn head(&self, url: impl AsRef<str>) -> RequestBuilder {
        self.request(Method::HEAD, url)
    }

    pub fn post(&self, url: impl AsRef<str>) -> RequestBuilder {
        self.request(Method::POST, url)
    }

    pub fn put(&self, url: impl AsRef<str>) -> RequestBuilder {
        self.request(Method::PUT, url)
    }

    pub fn patch(&self, url: impl AsRef<str>) -> RequestBuilder {
        self.request(Method::PATCH, url)
    }

    pub fn delete(&self, url: impl AsRef<str>) -> RequestBuilder {
        self.request(Method::DELETE, url)
    }
}

/// A token from `signer` for [`ADMIN`] that allows a request to `url` what
/// [`Authorized::request`] says, or nothing for a URL that names no
/// endpoint.
fn bearer(signer: &Signer, url: &str) -> Option<String> {
    let url = Url::parse(url).unwrap();
    let access = |kind: &str, name: &str, actions: &[&str]| Access {
        kind: kind.to_owned(),
        name: name.to_owned(),
        actions: actions.iter().map(|&action| action.to_owned()).collect(),
    };
    let mut granted = vec![access("registry", "catalog", &["*"])];
    let name = match Endpoint::parse(url.path(), usize::MAX).ok()? {
        Endpoint::Base | Endpoint::Catalog => None,
        Endpoint::Manifest { name, .. }
        | Endpoint::Blob { name, .. }
        | Endpoint::Uploads { name }
        | Endpoint::Upload { name, .. }
        | Endpoint::Tags { name }
        | Endpoint::Referrers { name, .. } => Some(name),
    };
    if let Some(name) = name {
        granted.push(access(
            "repository",
            name.as_str(),
            &["pull", "push", "delete"],
        ));
    }
    if let Some((_, from)) = url.query_pairs().find(|(key, _)| key == "from") {
        granted.push(access("repository", &from, &["pull"]));
    }
    Some(
        signer
            .issue(Some(ADMIN), granted, SystemTime::now())
            .unwrap(),
    )
}

/// A shelter instance on the dev stack, serving on a port of its own.
pub struct TestServer {
    /// The URL of the server, without a trailing slash.
    pub url: String,
    /// The URL of the server's metrics, if it serves them.
    pub metrics_url: Option<String>,
    /// The managed principals of the server.
    pub managed: Arc<Principals>,
    /// What issues the bearer tokens of the server.
    pub signer: Arc<Signer>,
    /// The uses of access tokens that the server is yet to write to its
    /// database.
    pub token_uses: Arc<Uses>,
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

    /// Starts a server that is configured as `config` says. Its registry
    /// has the root namespace, so every repository name can be pushed to.
    pub async fn start_with(config: Config) -> Self {
        let database = config.database.url.expose().to_owned();
        let server = Self::serve(config).await;
        let mut db = PgConnection::connect(&database).await.unwrap();
        root_namespace(&mut db).await;
        db.close().await.unwrap();
        server
    }

    /// Starts a server that is configured as `config` says and leaves its
    /// database as the server makes it, which is as it is when the
    /// database is read-only.
    pub async fn serve(config: Config) -> Self {
        let server = Server::start(&config)
            .await
            .expect("shelter should start on the dev stack (`docker compose up -d --wait`)");
        let url = format!("http://{}", server.local_addr().unwrap());
        let metrics_addr = server.metrics_addr().unwrap();
        let metrics_url = metrics_addr.map(|address| format!("http://{address}/metrics"));
        let managed = server.managed();
        let token_uses = server.token_uses();
        let signer = Arc::new(Signer::new(&config.auth, &config.external_url));
        let (stop, stopped) = oneshot::channel::<()>();
        let shutdown = async move {
            stopped.await.ok();
        };
        let server = tokio::spawn(server.run(shutdown, pending()));
        Self {
            url,
            metrics_url,
            managed,
            signer,
            token_uses,
            stop,
            server,
        }
    }

    /// An HTTP client whose requests the server allows: see [`Authorized`].
    pub fn client(&self) -> Authorized {
        Authorized {
            client: client(),
            signer: Arc::clone(&self.signer),
        }
    }

    /// A bearer token that allows a request to `path`, a path under `/v2/`
    /// with its query, what [`Authorized::request`] says.
    pub fn bearer(&self, path: &str) -> String {
        bearer(&self.signer, &format!("{}{path}", self.url)).unwrap()
    }

    /// The metrics of the server, as its metrics listener gives them.
    pub async fn metrics(&self) -> String {
        let url = self.metrics_url.as_ref().unwrap();
        let response = client().get(url).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        response.text().await.unwrap()
    }

    /// Stops the server the way a signal does and waits for it to finish.
    pub async fn stop(self) {
        self.stop.send(()).unwrap();
        self.server.await.unwrap().unwrap();
    }
}

/// Returns the id of the root namespace, which it creates if the registry
/// has none.
pub async fn root_namespace(db: &mut PgConnection) -> i64 {
    sqlx::query!("INSERT INTO namespaces (prefix) VALUES ('') ON CONFLICT DO NOTHING")
        .execute(&mut *db)
        .await
        .unwrap();
    sqlx::query_scalar!("SELECT id FROM namespaces WHERE prefix = ''")
        .fetch_one(&mut *db)
        .await
        .unwrap()
}

/// A body that is sent piece by piece, as the test hands the pieces over.
/// It ends when the sender is dropped, and is cut off by an error.
pub fn fed() -> (mpsc::Sender<io::Result<Bytes>>, Body) {
    let (pieces, body) = mpsc::channel(1);
    let body = stream::unfold(body, |mut body| async {
        body.recv().await.map(|piece| (piece, body))
    });
    (pieces, Body::wrap_stream(body))
}

/// Waits until `met` is true.
pub async fn eventually(what: &str, met: impl AsyncFn() -> bool) {
    let waiting = async {
        while !met().await {
            sleep(Duration::from_millis(10)).await;
        }
    };
    timeout(Duration::from_secs(60), waiting)
        .await
        .unwrap_or_else(|_| panic!("{what}"));
}

/// The value that `metrics`, the text of `/metrics`, has for `series`: the
/// name of a metric with its labels, as the text spells them.
pub fn sample(metrics: &str, series: &str) -> Option<f64> {
    let value = |line: &str| line.strip_prefix(series)?.strip_prefix(' ')?.parse().ok();
    metrics.lines().find_map(value)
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
    let request = server.client().post(url).body(data.to_vec());
    let response = request.send().await.unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
}

/// The descriptor of a blob that no test has pushed.
pub fn absent(media_type: &str, seed: u32) -> Value {
    let data = content(seed, 500);
    json!({"mediaType": media_type, "digest": sha256(&data), "size": data.len()})
}

/// Pushes a blob of its own to repository `repo` and returns its
/// descriptor.
pub async fn blob(server: &TestServer, repo: &str, media_type: &str, seed: u32) -> Value {
    let data = content(seed, 500);
    push_blob(server, repo, &sha256(&data), &data).await;
    absent(media_type, seed)
}

/// An image manifest of the blobs that the descriptors name.
pub fn image(config: &Value, layers: &[Value]) -> Vec<u8> {
    let manifest = json!({
        "schemaVersion": 2,
        "mediaType": OCI_MANIFEST,
        "config": config,
        "layers": layers,
    });
    manifest.to_string().into_bytes()
}

/// Pushes a config and a layer to repository `repo` and returns an image
/// manifest of them.
pub async fn image_in(server: &TestServer, repo: &str, seed: u32) -> Vec<u8> {
    let config = blob(server, repo, OCI_CONFIG, seed).await;
    let layer = blob(server, repo, OCI_LAYER, seed + 1000).await;
    image(&config, &[layer])
}

/// The descriptor of a manifest.
pub fn descriptor(manifest: &[u8]) -> Value {
    let media_type = serde_json::from_slice::<Value>(manifest).unwrap()["mediaType"].clone();
    json!({"mediaType": media_type, "digest": sha256(manifest), "size": manifest.len()})
}

/// An index of `manifests`.
pub fn index(manifests: &[&[u8]]) -> Vec<u8> {
    let manifests: Vec<Value> = manifests.iter().map(|raw| descriptor(raw)).collect();
    let index = json!({"schemaVersion": 2, "mediaType": OCI_INDEX, "manifests": manifests});
    index.to_string().into_bytes()
}

/// `manifest` with `value` at `key`.
pub fn with(manifest: &[u8], key: &str, value: Value) -> Vec<u8> {
    let mut manifest: Value = serde_json::from_slice(manifest).unwrap();
    manifest[key] = value;
    manifest.to_string().into_bytes()
}

pub async fn put_as(
    server: &TestServer,
    repo: &str,
    reference: &str,
    content_type: &str,
    manifest: impl Into<Body>,
) -> Response {
    let url = format!("{}/v2/{repo}/manifests/{reference}", server.url);
    let request = server.client().put(url).header(CONTENT_TYPE, content_type);
    request.body(manifest).send().await.unwrap()
}

/// Pushes a manifest with the `Content-Type` that its `mediaType` names.
pub async fn put(server: &TestServer, repo: &str, reference: &str, manifest: &[u8]) -> Response {
    let media_type = descriptor(manifest)["mediaType"].clone();
    let media_type = media_type.as_str().unwrap();
    put_as(server, repo, reference, media_type, manifest.to_vec()).await
}

/// Pushes a manifest that the registry has to take, and returns its
/// SHA-256 digest.
pub async fn push(server: &TestServer, repo: &str, reference: &str, manifest: &[u8]) -> String {
    let response = put(server, repo, reference, manifest).await;
    assert_eq!(response.status(), StatusCode::CREATED, "{reference}");
    sha256(manifest)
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

/// The path and the query that the `Link` header of a response names as
/// the next page of a list, if it names one.
pub fn next_page(response: &Response) -> Option<String> {
    let link = response.headers().get(LINK)?.to_str().unwrap();
    let target = link.strip_prefix('<').unwrap();
    let target = target.strip_suffix(">; rel=\"next\"").unwrap();
    assert!(target.starts_with("/v2/"), "{link}");
    Some(target.to_owned())
}

/// Waits until a lock holds a statement of the server up.
pub async fn held_up(db: &PgPool) {
    all_held_up(db, 1).await;
}

/// Waits until locks hold `count` statements up.
pub async fn all_held_up(db: &PgPool, count: i64) {
    let waiting = async {
        // Not one of the pool's: every test takes its connections from a
        // shared few, which can all be busy for longer than this waits.
        let mut connection = db.connect_options().connect().await.unwrap();
        loop {
            let held_up = sqlx::query_scalar!(
                r#"SELECT count(*) AS "count!" FROM pg_stat_activity
                   WHERE datname = current_database() AND wait_event_type = 'Lock'"#
            )
            .fetch_one(&mut connection)
            .await
            .unwrap();
            if held_up >= count {
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
        connection.close().await.unwrap();
    };
    timeout(Duration::from_secs(10), waiting)
        .await
        .expect("no statement was held up by a lock");
}

/// A manifest that needs no blob, another one for each `number`.
pub fn manifest(number: u32) -> Vec<u8> {
    let annotations = json!({"org.example.number": number.to_string()});
    with(&index(&[]), "annotations", annotations)
}

/// A manifest that refers to `subject`, another one for each `number`.
pub fn referrer(number: u32, subject: &[u8]) -> Vec<u8> {
    with(&manifest(number), "subject", descriptor(subject))
}

/// Pushes a manifest by its digest alone, and returns the digest.
pub async fn push_untagged(server: &TestServer, repo: &str, manifest: &[u8]) -> String {
    push(server, repo, &sha256(manifest), manifest).await
}

/// The tags of a repository, in order.
pub async fn tags(db: &PgPool, repo: &str) -> Vec<String> {
    sqlx::query_scalar!(
        "SELECT tags.name FROM tags JOIN repos ON repos.id = tags.repo_id
         WHERE repos.name = $1
         ORDER BY tags.name",
        repo
    )
    .fetch_all(db)
    .await
    .unwrap()
}

/// The digests of the manifests of a repository, in order.
pub async fn manifests(db: &PgPool, repo: &str) -> Vec<String> {
    sqlx::query_scalar!(
        "SELECT manifests.digest FROM manifests JOIN repos ON repos.id = manifests.repo_id
         WHERE repos.name = $1
         ORDER BY manifests.digest",
        repo
    )
    .fetch_all(db)
    .await
    .unwrap()
}

/// `digests` in order, as [`manifests`] has them.
pub fn sorted<const N: usize>(mut digests: [String; N]) -> [String; N] {
    digests.sort();
    digests
}

/// The deletions in the history of a repository, oldest first: the kind,
/// the tag, the digest, the actor and the detail of each.
pub async fn deletions(
    db: &PgPool,
    repo: &str,
) -> Vec<(
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Value,
)> {
    let events = sqlx::query!(
        "SELECT kind, tag, digest, actor, detail FROM events
         WHERE repo = $1 AND kind LIKE '%.delete'
         ORDER BY id",
        repo
    )
    .fetch_all(db)
    .await
    .unwrap();
    let events = events.into_iter();
    events
        .map(|event| {
            (
                event.kind,
                event.tag,
                event.digest,
                event.actor,
                event.detail,
            )
        })
        .collect()
}

/// Whether garbage collection has marked the blob in repository `repo`, or
/// nothing if the repository doesn't have the blob.
pub async fn marked(db: &PgPool, repo: &str, digest: &str) -> Option<bool> {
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

/// Creates a namespace with `prefix` and `visibility`, and returns its
/// id.
pub async fn namespace(db: &PgPool, prefix: &str, visibility: &str) -> i64 {
    sqlx::query_scalar!(
        "INSERT INTO namespaces (prefix, visibility) VALUES ($1, $2) RETURNING id",
        prefix,
        visibility
    )
    .fetch_one(db)
    .await
    .unwrap()
}

/// Creates a robot named `name`.
pub async fn robot(db: &PgPool, name: &str, admin: bool) -> Principal {
    let id = sqlx::query_scalar!(
        "INSERT INTO principals (kind, name, admin) VALUES ('robot', $1, $2) RETURNING id",
        name,
        admin
    )
    .fetch_one(db)
    .await
    .unwrap();
    Principal {
        id,
        name: name.to_owned(),
        admin,
    }
}

/// Grants `perms` in `namespace` to `principal`.
pub async fn grant(db: &PgPool, namespace: i64, principal: &Principal, perms: &[&str]) {
    let perms: Vec<String> = perms.iter().map(|&name| name.to_owned()).collect();
    sqlx::query!(
        "INSERT INTO grants (namespace_id, principal_id, perms) VALUES ($1, $2, $3)",
        namespace,
        principal.id,
        &perms
    )
    .execute(db)
    .await
    .unwrap();
}

/// Stores a token of `principal` that expires after `lifetime`, an
/// interval as PostgreSQL reads it, or never.
pub async fn token(db: &PgPool, principal: &Principal, lifetime: Option<&str>) -> AccessToken {
    let token = AccessToken::generate().unwrap();
    sqlx::query!(
        "INSERT INTO tokens (principal_id, name, hash, expires_at)
         VALUES ($1, $2, $3, now() + $4::text::interval)",
        principal.id,
        token.expose(),
        &token.hash(),
        lifetime
    )
    .execute(db)
    .await
    .unwrap();
    token
}

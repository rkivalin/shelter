//! The HTTP server.

mod linger;
mod proxy;

use std::future::{Future, IntoFuture};
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use axum::Router;
use axum::extract::{ConnectInfo, Request, State};
use axum::middleware::{from_fn_with_state, map_request_with_state};
use axum::response::Response;
use axum::routing::get;
use tokio::net::TcpListener;
use tokio::sync::{Semaphore, oneshot};
use tokio::task::JoinSet;
use tokio::time::sleep;
use tower_http::classify::ServerErrorsFailureClass;
use tower_http::trace::TraceLayer;
use tracing::{Span, error, info, info_span, warn};

use self::linger::{Lingering, Peer};
use self::proxy::Listener;
use crate::access::bearer::Signer;
use crate::access::limits::{self, Limits};
use crate::access::managed::{self, Principals};
use crate::access::oidc::Provider;
use crate::access::sessions;
use crate::access::tokens::{self, Uses};
use crate::api;
use crate::api::uploads::janitor;
use crate::config::Config;
use crate::db;
use crate::deletions;
use crate::events::{self, Keep};
use crate::gc;
use crate::metrics::{self, Metrics};
use crate::name::RepoName;
use crate::retention;
use crate::scrub;
use crate::source::{Proxies, Source};
use crate::storage::Store;
use crate::token;
use crate::ui;
use crate::web::{self, Cookies};

/// How long requests in flight get to finish once the server is told to stop.
pub const SHUTDOWN_DEADLINE: Duration = Duration::from_secs(30);

/// What the request handlers share.
#[derive(Clone)]
pub struct AppState {
    /// The connections to the database, and to the one to fall back to.
    pub db: db::Db,
    /// The bucket that holds the blobs.
    pub store: Store,
    /// The most characters a repository name has: see [`RepoName::max_len`].
    pub max_name_len: usize,
    /// The size in bytes of the parts a large blob is uploaded in.
    pub part_size: u64,
    /// A permit for each request that may bring the bytes of a blob at a
    /// time.
    pub uploads: Arc<Semaphore>,
    /// How many permits `uploads` has when no request holds one.
    pub upload_slots: usize,
    /// What issues bearer tokens and checks them.
    pub signer: Arc<Signer>,
    /// The managed principals and their password hashes.
    pub managed: Arc<Principals>,
    /// The limits on failed credential checks and on anonymous requests.
    pub limits: Arc<Limits>,
    /// The uses of access tokens that the database is yet to learn of.
    pub token_uses: Arc<Uses>,
    /// The OIDC provider that users sign in with, if there is one.
    pub oidc: Option<Arc<Provider>>,
    /// How the cookies of the UI are named and sent.
    pub cookies: Cookies,
    /// The text that the UI shows at the top of every page, if there is
    /// one.
    pub banner: Option<Arc<str>>,
    /// The proxies that are believed about where a request comes from.
    pub proxies: Arc<Proxies>,
    /// What the server counts about itself.
    pub metrics: Arc<Metrics>,
}

/// A server that has migrated its database and bound its listen address.
pub struct Server {
    listener: Listener,
    metrics_listener: Option<TcpListener>,
    router: Router,
    state: AppState,
    gc_grace: Duration,
    upload_ttl: Duration,
    scrub_sample: u32,
    keep: Keep,
}

impl Server {
    /// Checks what [`start`](Self::start) would refuse in `config` whatever
    /// the database and the network are like: the setup of the client of the
    /// object store, the managed principals in their file, the setup of the
    /// client of the OIDC provider, and the URLs of the databases, in this
    /// order. It connects to nothing, and its errors are those of `start`.
    pub fn check(config: &Config) -> Result<()> {
        Self::prepare(config)?;
        db::check(&config.database)
    }

    /// Makes every check of [`check`](Self::check), in the same order, and
    /// only then connects to the database: a mistake that `check` finds
    /// leaves the database as it is. Then it brings the schema up to date,
    /// makes the managed principals of the database match their file, and
    /// binds the listen address, and the one of the metrics if the
    /// configuration has it. With a database to fall back to, it starts on
    /// that one if the primary doesn't answer.
    pub async fn start(config: &Config) -> Result<Self> {
        let (store, oidc) = Self::prepare(config)?;
        let db = db::connect(&config.database).await?;
        let path = config.auth.principals_file.as_deref();
        let managed = Principals::load(db.clone(), path).await?;
        if let Some(path) = path {
            info!(path = %path.display(), robots = managed.len(), "read the managed principals");
        }
        let limits = Limits::shared(config.anonymous_requests_per_minute, db.clone());
        let state = AppState {
            db,
            store,
            max_name_len: RepoName::max_len(&config.external_url),
            part_size: config.storage.part_size,
            uploads: Arc::new(Semaphore::new(config.max_concurrent_uploads)),
            upload_slots: config.max_concurrent_uploads,
            signer: Arc::new(Signer::new(&config.auth, &config.external_url)),
            managed: Arc::new(managed),
            limits: Arc::new(limits),
            token_uses: Arc::default(),
            oidc: oidc.map(Arc::new),
            cookies: Cookies::new(&config.external_url),
            banner: config.ui.banner.as_deref().map(Arc::from),
            proxies: Arc::new(Proxies::new(config.trusted_proxies.clone())),
            metrics: Arc::new(Metrics::new()),
        };

        let listener = TcpListener::bind(config.listen)
            .await
            .with_context(|| format!("listening on {}", config.listen))?;
        info!(address = %listener.local_addr()?, "listening");
        let metrics_listener = match config.metrics_listen {
            Some(address) => {
                let listener = TcpListener::bind(address)
                    .await
                    .with_context(|| format!("listening on {address} for metrics"))?;
                info!(address = %listener.local_addr()?, "serving metrics");
                Some(listener)
            }
            None => None,
        };
        let announced = config.proxy_protocol.then(|| Arc::clone(&state.proxies));
        Ok(Self {
            listener: Listener::new(listener, announced),
            metrics_listener,
            router: router(state.clone()),
            state,
            gc_grace: config.gc_grace,
            upload_ttl: config.upload_ttl,
            scrub_sample: config.scrub_sample,
            keep: Keep {
                content: config.content_events_ttl,
                changes: config.change_events_ttl,
            },
        })
    }

    /// Checks what `config` has for a start besides the URLs of the
    /// databases, which connecting to them checks, and returns the object
    /// store and the OIDC provider, if there is one. It connects to nothing.
    fn prepare(config: &Config) -> Result<(Store, Option<Provider>)> {
        let store = Store::new(&config.storage)?;
        if let Some(path) = &config.auth.principals_file {
            managed::check(path)?;
        }
        let oidc = config.auth.oidc.as_ref();
        let oidc = oidc.map(|oidc| Provider::new(oidc, &config.external_url));
        Ok((store, oidc.transpose()?))
    }

    /// The managed principals, to reload when the file changes.
    pub fn managed(&self) -> Arc<Principals> {
        Arc::clone(&self.state.managed)
    }

    /// The uses of access tokens that the server is yet to write to the
    /// database.
    pub fn token_uses(&self) -> Arc<Uses> {
        Arc::clone(&self.state.token_uses)
    }

    /// The address the server listens on.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// The address that `/metrics` is served on, if it is served.
    pub fn metrics_addr(&self) -> io::Result<Option<SocketAddr>> {
        let listener = self.metrics_listener.as_ref();
        listener.map(TcpListener::local_addr).transpose()
    }

    /// Serves requests until `shutdown` completes. Then it stops accepting
    /// connections and returns once the requests in flight have finished, or
    /// after [`SHUTDOWN_DEADLINE`] if they haven't. When `shutdown_now`
    /// completes, it returns without waiting for them. Until it returns, it
    /// also applies the retention rules, collects garbage, ends stale
    /// upload sessions, scrubs the bucket, deletes the objects that the
    /// deletion queue names, prunes the history if it isn't kept for good,
    /// records when access tokens were used, deletes the sessions of the
    /// UI that have expired and the counts of failed logins that ran out,
    /// keeps the managed principals of the database
    /// in step with their file, serves the metrics and, with a database to
    /// fall back to, sends requests to it while the primary doesn't
    /// answer.
    pub async fn run(
        self,
        shutdown: impl Future<Output = ()> + Send + 'static,
        shutdown_now: impl Future<Output = ()>,
    ) -> Result<()> {
        let AppState {
            db,
            store,
            metrics,
            managed,
            token_uses,
            ..
        } = self.state.clone();
        let mut jobs = JoinSet::new();
        if let Some(listener) = self.metrics_listener {
            let router = metrics::router().with_state(self.state);
            jobs.spawn(async move {
                if let Err(err) = axum::serve(listener, router).await {
                    error!(cause = %err, "stopped serving metrics");
                }
            });
        }
        jobs.spawn(retention::run(
            db.clone(),
            Arc::clone(&metrics),
            retention::INTERVAL,
        ));
        jobs.spawn(gc::run(
            db.clone(),
            Arc::clone(&metrics),
            self.gc_grace,
            gc::INTERVAL,
        ));
        jobs.spawn(janitor::run(
            db.clone(),
            store.clone(),
            Arc::clone(&metrics),
            self.upload_ttl,
            janitor::INTERVAL,
        ));
        jobs.spawn(scrub::run(
            db.clone(),
            store.clone(),
            Arc::clone(&metrics),
            self.scrub_sample,
            scrub::DELAY,
            scrub::INTERVAL,
        ));
        if !self.keep.forever() {
            jobs.spawn(events::run(
                db.clone(),
                Arc::clone(&metrics),
                self.keep,
                events::INTERVAL,
            ));
        }
        jobs.spawn(tokens::record_uses(
            db.clone(),
            token_uses,
            tokens::RECORD_INTERVAL,
        ));
        jobs.spawn(sessions::sweep(db.clone(), sessions::SWEEP_INTERVAL));
        jobs.spawn(limits::sweep(db.clone(), limits::SWEEP_INTERVAL));
        jobs.spawn({
            let db = db.clone();
            async move { db.follow(db::PROBE_INTERVAL, db::PROBE_PATIENCE).await }
        });
        jobs.spawn(async move { managed.follow(db::RECHECK).await });
        jobs.spawn(deletions::run(db, store, metrics, deletions::INTERVAL));
        serve(
            self.listener,
            self.router,
            shutdown,
            shutdown_now,
            SHUTDOWN_DEADLINE,
        )
        .await
    }
}

/// Builds the routes of the server, where the UI has every path that the
/// APIs leave. Every request has the address it comes from as a
/// [`Source`] among its extensions, is logged with it and is counted in
/// the metrics, except the health checks. The router is served with the
/// [`Peer`] of each connection as its `ConnectInfo`.
pub fn router(state: AppState) -> Router {
    let log = TraceLayer::new_for_http()
        .make_span_with(|request: &Request| {
            let source = request.extensions().get::<Source>();
            info_span!(
                "request",
                method = %request.method(),
                uri = %request.uri(),
                version = ?request.version(),
                source = source.map(|source| tracing::field::display(source.0)),
            )
        })
        .on_response(log_response)
        .on_failure(log_failure);
    Router::new()
        .merge(api::router())
        .merge(token::router())
        .merge(web::router())
        .fallback(ui::serve)
        .layer(log)
        .layer(from_fn_with_state(state.clone(), metrics::count))
        .layer(map_request_with_state(state.clone(), locate))
        .route("/healthz", get(healthz))
        .with_state(state)
}

fn log_response(response: &Response, latency: Duration, span: &Span) {
    info!(
        parent: span,
        status = response.status().as_u16(),
        latency_ms = milliseconds(latency),
        "finished processing request"
    );
}

fn log_failure(failure: ServerErrorsFailureClass, latency: Duration, span: &Span) {
    error!(
        parent: span,
        classification = %failure,
        latency_ms = milliseconds(latency),
        "response failed"
    );
}

/// A duration in milliseconds, to the microsecond.
fn milliseconds(duration: Duration) -> f64 {
    duration.as_micros() as f64 / 1000.0
}

async fn locate(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<Peer>,
    mut request: Request,
) -> Request {
    let source = state.proxies.source(peer.0.ip(), request.headers());
    request.extensions_mut().insert(source);
    request
}

async fn healthz() -> &'static str {
    "ok"
}

async fn serve(
    listener: Listener,
    router: Router,
    shutdown: impl Future<Output = ()> + Send + 'static,
    shutdown_now: impl Future<Output = ()>,
    deadline: Duration,
) -> Result<()> {
    let (stopping, stopped) = oneshot::channel();
    let service = router.into_make_service_with_connect_info::<Peer>();
    let server = axum::serve(Lingering(listener), service).with_graceful_shutdown(async move {
        shutdown.await;
        info!("shutting down");
        stopping.send(()).ok();
    });
    let deadline_passed = async move {
        stopped.await.ok();
        sleep(deadline).await;
    };
    tokio::select! {
        biased;
        result = server.into_future() => result.context("serving requests"),
        () = deadline_passed => {
            warn!("requests were still in flight at the shutdown deadline");
            Ok(())
        }
        () = shutdown_now => {
            warn!("shutting down without waiting for the requests in flight");
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::future::pending;

    use axum::http::StatusCode;
    use axum::routing::post;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpStream;
    use tokio::sync::mpsc;
    use tokio::time::timeout;

    use super::*;

    struct Running {
        url: String,
        stop: oneshot::Sender<()>,
        stop_now: oneshot::Sender<()>,
        server: tokio::task::JoinHandle<Result<()>>,
    }

    fn client() -> reqwest::Client {
        reqwest::Client::builder().no_proxy().build().unwrap()
    }

    async fn run(router: Router, deadline: Duration) -> Running {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (stop, stopped) = oneshot::channel::<()>();
        let shutdown = async move {
            stopped.await.ok();
        };
        let (stop_now, stopped_now) = oneshot::channel::<()>();
        let shutdown_now = async move {
            stopped_now.await.ok();
        };
        let listener = Listener::new(listener, None);
        let server = tokio::spawn(serve(listener, router, shutdown, shutdown_now, deadline));
        Running {
            url,
            stop,
            stop_now,
            server,
        }
    }

    #[test]
    fn counts_milliseconds_to_the_microsecond() {
        assert_eq!(milliseconds(Duration::from_nanos(1_234_567)), 1.234);
        assert_eq!(milliseconds(Duration::from_nanos(999)), 0.0);
        assert_eq!(milliseconds(Duration::from_secs(90)), 90_000.0);
    }

    #[tokio::test]
    async fn lets_a_request_in_flight_finish() {
        let (entered, mut requests) = mpsc::channel(1);
        let router = Router::new().route(
            "/slow",
            get(move || async move {
                entered.send(()).await.unwrap();
                sleep(Duration::from_millis(100)).await;
                "done"
            }),
        );
        let running = run(router, Duration::from_secs(60)).await;
        let response = tokio::spawn(client().get(format!("{}/slow", running.url)).send());
        requests.recv().await.unwrap();

        running.stop.send(()).unwrap();
        let response = response.await.unwrap().unwrap();
        assert_eq!(response.text().await.unwrap(), "done");
        running.server.await.unwrap().unwrap();
        assert!(client().get(running.url).send().await.is_err());
    }

    #[tokio::test]
    async fn stops_at_the_deadline_with_a_request_in_flight() {
        let (entered, mut requests) = mpsc::channel(1);
        let router = Router::new().route(
            "/stuck",
            get(move || async move {
                entered.send(()).await.unwrap();
                pending::<()>().await
            }),
        );
        let running = run(router, Duration::from_millis(50)).await;
        let _response = tokio::spawn(client().get(format!("{}/stuck", running.url)).send());
        requests.recv().await.unwrap();

        running.stop.send(()).unwrap();
        timeout(Duration::from_secs(10), running.server)
            .await
            .expect("the server outlived its deadline")
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn stops_at_once_when_told_to_with_a_request_in_flight() {
        let (entered, mut requests) = mpsc::channel(1);
        let router = Router::new().route(
            "/stuck",
            get(move || async move {
                entered.send(()).await.unwrap();
                pending::<()>().await
            }),
        );
        let mut running = run(router, Duration::from_secs(60)).await;
        let _response = tokio::spawn(client().get(format!("{}/stuck", running.url)).send());
        requests.recv().await.unwrap();

        running.stop.send(()).unwrap();
        let waiting = timeout(Duration::from_millis(100), &mut running.server).await;
        assert!(waiting.is_err(), "the server didn't wait for the request");
        running.stop_now.send(()).unwrap();
        timeout(Duration::from_secs(10), running.server)
            .await
            .expect("the server kept waiting for the request")
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn answers_a_request_whose_body_it_does_not_read() {
        let router = Router::new().route("/refused", post(|| async { StatusCode::IM_A_TEAPOT }));
        let running = run(router, Duration::from_secs(60)).await;
        let body = vec![0; 32 * 1024 * 1024];

        let address = running.url.strip_prefix("http://").unwrap();
        let mut stream = TcpStream::connect(address).await.unwrap();
        let head = format!(
            "POST /refused HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes()).await.unwrap();
        stream.write_all(&body).await.unwrap();
        let mut status = String::new();
        BufReader::new(stream).read_line(&mut status).await.unwrap();
        assert_eq!(status, "HTTP/1.1 418 I'm a teapot\r\n");
    }
}

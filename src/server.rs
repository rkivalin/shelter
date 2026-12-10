//! The HTTP server.

use std::future::{Future, IntoFuture};
use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use axum::Router;
use axum::routing::get;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{ConnectOptions, Connection, PgPool};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::time::{sleep, timeout};
use tower_http::trace::{DefaultMakeSpan, DefaultOnResponse, TraceLayer};
use tracing::{Level, info, warn};

use crate::config::Config;

/// How long requests in flight get to finish once the server is told to stop.
pub const SHUTDOWN_DEADLINE: Duration = Duration::from_secs(30);

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// What the request handlers share.
#[derive(Clone)]
pub struct AppState {
    /// The connection pool of the database.
    pub db: PgPool,
}

/// A server that has reached its database and bound its listen address.
pub struct Server {
    listener: TcpListener,
    router: Router,
}

impl Server {
    /// Checks that the database answers and binds the listen address.
    pub async fn start(config: &Config) -> Result<Self> {
        let options: PgConnectOptions = config
            .database
            .url
            .expose()
            .parse()
            .context("reading the database URL")?;
        let mut connection = match timeout(CONNECT_TIMEOUT, options.connect()).await {
            Ok(connection) => connection.context("connecting to the database")?,
            Err(_) => bail!("connecting to the database took too long"),
        };
        let version =
            sqlx::query_scalar!(r#"SELECT current_setting('server_version') AS "version!""#)
                .fetch_one(&mut connection)
                .await
                .context("querying the database")?;
        connection.close().await.ok();
        info!(version, "connected to PostgreSQL");
        let db = PgPoolOptions::new().connect_lazy_with(options);

        let listener = TcpListener::bind(config.listen)
            .await
            .with_context(|| format!("listening on {}", config.listen))?;
        info!(address = %listener.local_addr()?, "listening");
        Ok(Self {
            listener,
            router: router(AppState { db }),
        })
    }

    /// The address the server listens on.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Serves requests until `shutdown` completes. Then it stops accepting
    /// connections and returns once the requests in flight have finished, or
    /// after [`SHUTDOWN_DEADLINE`] if they haven't.
    pub async fn run(self, shutdown: impl Future<Output = ()> + Send + 'static) -> Result<()> {
        serve(self.listener, self.router, shutdown, SHUTDOWN_DEADLINE).await
    }
}

/// Builds the routes of the server. Every request is logged, except the
/// health checks.
pub fn router(state: AppState) -> Router {
    let log = TraceLayer::new_for_http()
        .make_span_with(DefaultMakeSpan::new().level(Level::INFO))
        .on_response(DefaultOnResponse::new().level(Level::INFO));
    Router::new()
        .layer(log)
        .route("/healthz", get(healthz))
        .with_state(state)
}

async fn healthz() -> &'static str {
    "ok"
}

async fn serve(
    listener: TcpListener,
    router: Router,
    shutdown: impl Future<Output = ()> + Send + 'static,
    deadline: Duration,
) -> Result<()> {
    let (stopping, stopped) = oneshot::channel();
    let server = axum::serve(listener, router).with_graceful_shutdown(async move {
        shutdown.await;
        info!("shutting down");
        stopping.send(()).ok();
    });
    let deadline_passed = async move {
        stopped.await.ok();
        sleep(deadline).await;
    };
    tokio::select! {
        result = server.into_future() => result.context("serving requests"),
        () = deadline_passed => {
            warn!("requests were still in flight at the shutdown deadline");
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::future::pending;

    use tokio::sync::mpsc;

    use super::*;

    struct Running {
        url: String,
        stop: oneshot::Sender<()>,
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
        let server = tokio::spawn(serve(listener, router, shutdown, deadline));
        Running { url, stop, server }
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
}

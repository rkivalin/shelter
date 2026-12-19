//! What the server counts about itself, and `/metrics`, where a Prometheus
//! server reads it.
//!
//! The counts are kept in memory, so each instance has its own and a
//! restart begins them again.

use std::collections::BTreeMap;
use std::fmt::{Display, Write};
use std::future::Future;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::extract::{MatchedPath, Request, State};
use axum::http::header::CONTENT_TYPE;
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use sqlx::PgPool;
use tokio::time::timeout;
use tracing::debug;

use crate::access::limits::Limit;
use crate::db;
use crate::server::AppState;

/// How long a read of the metrics waits for the database. A Prometheus
/// server gives up on a read after 10 seconds unless it is told otherwise,
/// and the rest of the metrics matter most when the database is down.
const DATABASE_PATIENCE: Duration = Duration::from_secs(5);

/// The endpoint that requests without a route are counted under.
const UNMATCHED: &str = "unmatched";

/// The label that names a background job. A Prometheus server gives the
/// targets it scrapes a `job` label of its own.
const JOB: &str = "shelter_job";

/// The upper bounds of the buckets that a [`Histogram`] counts durations
/// in, in seconds. Above the last, a duration is only in the bucket that
/// takes every duration.
const BUCKETS: [f64; 13] = [
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0,
];

/// A number that only grows.
#[derive(Debug, Default)]
pub struct Counter(AtomicU64);

impl Counter {
    /// Adds `count` to the number.
    pub fn add(&self, count: u64) {
        self.0.fetch_add(count, Ordering::Relaxed);
    }

    /// The number.
    pub fn get(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

/// A number that is whatever it was last set to. Until it is set, it has
/// no value and isn't reported.
#[derive(Debug)]
pub struct Gauge(AtomicU64);

impl Gauge {
    const UNSET: u64 = u64::MAX;

    /// Sets the number to `value`.
    pub fn set(&self, value: u64) {
        self.0.store(value.min(Self::UNSET - 1), Ordering::Relaxed);
    }

    /// The number, once it was set.
    pub fn get(&self) -> Option<u64> {
        let value = self.0.load(Ordering::Relaxed);
        (value != Self::UNSET).then_some(value)
    }
}

impl Default for Gauge {
    fn default() -> Self {
        Self(AtomicU64::new(Self::UNSET))
    }
}

/// How many durations there were, how long they were in all and how many
/// were no longer than each bound of [`BUCKETS`].
#[derive(Debug, Default)]
struct Histogram {
    /// The durations that were no longer than a bound and longer than the
    /// bound before it, and in the last place those longer than every
    /// bound.
    buckets: [u64; BUCKETS.len() + 1],
    sum: Duration,
}

impl Histogram {
    fn observe(&mut self, duration: Duration) {
        let seconds = duration.as_secs_f64();
        let bucket = BUCKETS.partition_point(|&bound| bound < seconds);
        self.buckets[bucket] += 1;
        self.sum += duration;
    }

    /// Adds to `text` the samples of the histogram `name` for `labels`:
    /// one for each bucket, with the durations of the buckets below it,
    /// then their sum and their count.
    fn render(&self, text: &mut String, name: &str, labels: &[(&str, &str)]) {
        let bucket = format!("{name}_bucket");
        let mut count = 0;
        let bounds = BUCKETS.map(|bound| bound.to_string());
        let bounds = bounds.iter().map(String::as_str).chain(["+Inf"]);
        for (bound, in_bucket) in bounds.zip(self.buckets) {
            count += in_bucket;
            let labels = [labels, &[("le", bound)]].concat();
            sample(text, &bucket, &labels, count);
        }
        sample(text, &format!("{name}_sum"), labels, self.sum.as_secs_f64());
        sample(text, &format!("{name}_count"), labels, count);
    }
}

/// How the passes of a background job went.
#[derive(Debug, Default)]
pub struct Job {
    succeeded: Counter,
    failed: Counter,
    last_success: Gauge,
    last_millis: Gauge,
}

impl Job {
    /// Awaits a pass of the job, and records how long it took and whether
    /// it failed. A pass that is dropped before its end leaves no record.
    pub async fn pass<T, E>(&self, pass: impl Future<Output = Result<T, E>>) -> Result<T, E> {
        let started = Instant::now();
        let result = pass.await;
        let millis = started.elapsed().as_millis();
        self.last_millis
            .set(u64::try_from(millis).unwrap_or(u64::MAX));
        if result.is_ok() {
            self.succeeded.add(1);
            self.last_success.set(unix_time(SystemTime::now()));
        } else {
            self.failed.add(1);
        }
        result
    }
}

/// What the server counts. A handler or a job changes the number that is
/// about what it does, and [`render`](Self::render) reports them all.
#[derive(Debug)]
pub struct Metrics {
    started: SystemTime,
    requests: Mutex<Requests>,
    /// The bytes of blobs that clients have sent.
    pub blob_bytes_received: Counter,
    /// The bytes of blobs that were sent to clients.
    pub blob_bytes_sent: Counter,
    /// The uploads that failed because the object store refused a write.
    pub storage_refused: Counter,
    /// The passes that applied the retention rules.
    pub retention: Job,
    /// The tags that retention deleted.
    pub retention_tags: Counter,
    /// The manifests that retention deleted.
    pub retention_manifests: Counter,
    /// The namespaces and repositories that retention had to leave as
    /// they were.
    pub retention_failures: Counter,
    /// The passes of garbage collection.
    pub gc: Job,
    /// The blobs that garbage collection took out of a repository.
    pub gc_unlinked: Counter,
    /// The blobs that garbage collection deleted.
    pub gc_blobs: Counter,
    /// The repositories that garbage collection removed.
    pub gc_repos: Counter,
    /// The passes of the upload janitor.
    pub janitor: Job,
    /// The upload sessions that the janitor ended.
    pub janitor_ended: Counter,
    /// The upload sessions that the janitor couldn't end.
    pub janitor_failures: Counter,
    /// The passes of the scrub.
    pub scrub: Job,
    /// The objects that the last scrub found in the bucket.
    pub scrub_objects: Gauge,
    /// The objects that scrubs queued for deletion because nothing named
    /// them.
    pub scrub_orphans: Counter,
    /// The blobs that the last scrub found no object of.
    pub scrub_missing: Gauge,
    /// The blobs that scrubs hashed again.
    pub scrub_rehashed: Counter,
    /// The blobs whose object didn't have their digest in the last scrub.
    pub scrub_corrupt: Gauge,
    /// The blobs that the last scrub couldn't read to hash them again.
    pub scrub_unread: Gauge,
    /// The passes of the deletion worker.
    pub deletions: Job,
    /// The objects that the deletion worker deleted from the store.
    pub deletions_deleted: Counter,
    /// The times the deletion worker couldn't delete an object.
    pub deletions_failures: Counter,
    /// The passes that pruned the history.
    pub events: Job,
    /// The events that were deleted from the history.
    pub events_deleted: Counter,
}

/// The requests that were answered, by endpoint and method.
type Requests = BTreeMap<String, BTreeMap<&'static str, Answered>>;

/// The requests to an endpoint with a method that were answered.
#[derive(Debug, Default)]
struct Answered {
    /// How many were answered with each status.
    statuses: BTreeMap<u16, u64>,
    /// How long they took to answer.
    durations: Histogram,
}

impl Metrics {
    /// Metrics of a server that starts now, with nothing counted.
    pub fn new() -> Self {
        Self {
            started: SystemTime::now(),
            requests: Mutex::default(),
            blob_bytes_received: Counter::default(),
            blob_bytes_sent: Counter::default(),
            storage_refused: Counter::default(),
            retention: Job::default(),
            retention_tags: Counter::default(),
            retention_manifests: Counter::default(),
            retention_failures: Counter::default(),
            gc: Job::default(),
            gc_unlinked: Counter::default(),
            gc_blobs: Counter::default(),
            gc_repos: Counter::default(),
            janitor: Job::default(),
            janitor_ended: Counter::default(),
            janitor_failures: Counter::default(),
            scrub: Job::default(),
            scrub_objects: Gauge::default(),
            scrub_orphans: Counter::default(),
            scrub_missing: Gauge::default(),
            scrub_rehashed: Counter::default(),
            scrub_corrupt: Gauge::default(),
            scrub_unread: Gauge::default(),
            deletions: Job::default(),
            deletions_deleted: Counter::default(),
            deletions_failures: Counter::default(),
            events: Job::default(),
            events_deleted: Counter::default(),
        }
    }

    /// Counts a request to `endpoint` that was answered with `status`, and
    /// that `took` that long to answer. A method that no endpoint takes is
    /// counted as `other`, so that clients can't make up series.
    pub fn request(&self, endpoint: &str, method: &Method, status: StatusCode, took: Duration) {
        let method = match *method {
            Method::GET => "GET",
            Method::HEAD => "HEAD",
            Method::POST => "POST",
            Method::PUT => "PUT",
            Method::PATCH => "PATCH",
            Method::DELETE => "DELETE",
            Method::OPTIONS => "OPTIONS",
            _ => "other",
        };
        let mut requests = self.requests.lock().unwrap();
        let by_endpoint = match requests.get_mut(endpoint) {
            Some(by_endpoint) => by_endpoint,
            None => requests.entry(endpoint.to_owned()).or_default(),
        };
        let answered = by_endpoint.entry(method).or_default();
        *answered.statuses.entry(status.as_u16()).or_default() += 1;
        answered.durations.observe(took);
    }

    /// Everything that is counted here, in the text format that Prometheus
    /// reads.
    pub fn render(&self) -> String {
        let mut text = String::new();
        family(
            &mut text,
            "shelter_build_info",
            "gauge",
            "The version of shelter that runs.",
        );
        let version = [("version", crate::VERSION)];
        sample(&mut text, "shelter_build_info", &version, 1);
        family(
            &mut text,
            "process_start_time_seconds",
            "gauge",
            "When the server started, in seconds since the Unix epoch.",
        );
        let started = unix_time(self.started);
        sample(&mut text, "process_start_time_seconds", &[], started);

        family(
            &mut text,
            "shelter_http_requests_total",
            "counter",
            "The requests that were answered, but for health checks.",
        );
        let requests = self.requests.lock().unwrap();
        for (endpoint, by_method) in requests.iter() {
            for (method, answered) in by_method {
                for (status, count) in &answered.statuses {
                    let status = status.to_string();
                    let labels = [
                        ("endpoint", endpoint.as_str()),
                        ("method", method),
                        ("status", status.as_str()),
                    ];
                    sample(&mut text, "shelter_http_requests_total", &labels, count);
                }
            }
        }
        let name = "shelter_http_request_duration_seconds";
        family(
            &mut text,
            name,
            "histogram",
            "How long requests took until the head of their answer, but for health checks.",
        );
        for (endpoint, by_method) in requests.iter() {
            for (method, answered) in by_method {
                let labels = [("endpoint", endpoint.as_str()), ("method", method)];
                answered.durations.render(&mut text, name, &labels);
            }
        }
        drop(requests);
        for (name, help, counter) in [
            (
                "shelter_blob_bytes_received_total",
                "The bytes of blobs that clients have pushed.",
                &self.blob_bytes_received,
            ),
            (
                "shelter_blob_bytes_sent_total",
                "The bytes of blobs that clients have pulled.",
                &self.blob_bytes_sent,
            ),
            (
                "shelter_storage_writes_refused_total",
                "The uploads that failed because the object store refused a write, which it may do when the bucket is full.",
                &self.storage_refused,
            ),
        ] {
            family(&mut text, name, "counter", help);
            sample(&mut text, name, &[], counter.get());
        }

        self.render_jobs(&mut text);
        for (name, help, counter) in [
            (
                "shelter_retention_tags_deleted_total",
                "The tags that retention has deleted.",
                &self.retention_tags,
            ),
            (
                "shelter_retention_manifests_deleted_total",
                "The manifests that retention has deleted.",
                &self.retention_manifests,
            ),
            (
                "shelter_retention_failures_total",
                "The namespaces whose rules retention couldn't read and the \
                 repositories it couldn't apply rules to.",
                &self.retention_failures,
            ),
            (
                "shelter_gc_blobs_unlinked_total",
                "The blobs that garbage collection has taken out of a repository.",
                &self.gc_unlinked,
            ),
            (
                "shelter_gc_blobs_deleted_total",
                "The blobs that garbage collection has deleted.",
                &self.gc_blobs,
            ),
            (
                "shelter_gc_repositories_removed_total",
                "The empty repositories that garbage collection has removed.",
                &self.gc_repos,
            ),
            (
                "shelter_janitor_uploads_ended_total",
                "The stale upload sessions that the janitor has ended.",
                &self.janitor_ended,
            ),
            (
                "shelter_janitor_failures_total",
                "The times the janitor couldn't end a stale upload session.",
                &self.janitor_failures,
            ),
            (
                "shelter_scrub_orphans_total",
                "The objects that scrubs have queued for deletion because nothing named them.",
                &self.scrub_orphans,
            ),
            (
                "shelter_scrub_blobs_rehashed_total",
                "The blobs that scrubs have read back to hash them again.",
                &self.scrub_rehashed,
            ),
            (
                "shelter_deletions_objects_deleted_total",
                "The objects that the deletion worker has deleted from the store.",
                &self.deletions_deleted,
            ),
            (
                "shelter_deletions_failures_total",
                "The times the deletion worker couldn't delete an object, which stayed queued.",
                &self.deletions_failures,
            ),
            (
                "shelter_events_deleted_total",
                "The events that were deleted from the history because it keeps them no longer.",
                &self.events_deleted,
            ),
        ] {
            family(&mut text, name, "counter", help);
            sample(&mut text, name, &[], counter.get());
        }
        for (name, help, gauge) in [
            (
                "shelter_scrub_objects",
                "The objects that the last scrub found in the bucket.",
                &self.scrub_objects,
            ),
            (
                "shelter_scrub_missing_blobs",
                "The blobs that the last scrub found no object of.",
                &self.scrub_missing,
            ),
            (
                "shelter_scrub_corrupt_blobs",
                "The blobs whose object didn't have their digest in the last scrub.",
                &self.scrub_corrupt,
            ),
            (
                "shelter_scrub_unread_blobs",
                "The blobs that the last scrub couldn't read to hash them again.",
                &self.scrub_unread,
            ),
        ] {
            family(&mut text, name, "gauge", help);
            if let Some(value) = gauge.get() {
                sample(&mut text, name, &[], value);
            }
        }
        text
    }

    fn render_jobs(&self, text: &mut String) {
        let jobs = [
            ("retention", &self.retention),
            ("gc", &self.gc),
            ("janitor", &self.janitor),
            ("scrub", &self.scrub),
            ("deletions", &self.deletions),
            ("events", &self.events),
        ];
        let name = "shelter_job_passes_total";
        family(
            text,
            name,
            "counter",
            "The passes of a background job that ended, by how they ended.",
        );
        for (job, passes) in jobs {
            for (result, counter) in [("ok", &passes.succeeded), ("failed", &passes.failed)] {
                let labels = [(JOB, job), ("result", result)];
                sample(text, name, &labels, counter.get());
            }
        }
        let name = "shelter_job_last_success_timestamp_seconds";
        family(
            text,
            name,
            "gauge",
            "When a pass of a background job last ended without failing, \
             in seconds since the Unix epoch.",
        );
        for (job, passes) in jobs {
            if let Some(time) = passes.last_success.get() {
                sample(text, name, &[(JOB, job)], time);
            }
        }
        let name = "shelter_job_last_duration_seconds";
        family(
            text,
            name,
            "gauge",
            "How long the last pass of a background job took.",
        );
        for (job, passes) in jobs {
            if let Some(millis) = passes.last_millis.get() {
                sample(text, name, &[(JOB, job)], millis as f64 / 1000.0);
            }
        }
    }
}

impl Default for Metrics {
    fn default() -> Self {
        Self::new()
    }
}

/// The name that a response is counted under, when it is among the
/// extensions of the response: for a handler whose route doesn't say which
/// endpoint a request was for.
#[derive(Clone, Copy, Debug)]
pub struct Endpoint(pub &'static str);

/// A middleware that counts each request once it is answered, with the
/// time until the head of its response: under the [`Endpoint`] of its
/// response, or else under the path of its route as the router spells it,
/// with the names of its parameters. That time leaves out the body of the
/// response, but not the body of a request that a handler reads before it
/// answers.
pub async fn count(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let started = Instant::now();
    let method = request.method().clone();
    let route = request.extensions().get::<MatchedPath>().cloned();
    let response = next.run(request).await;
    let took = started.elapsed();
    let endpoint = match (response.extensions().get::<Endpoint>(), &route) {
        (Some(endpoint), _) => endpoint.0,
        (None, Some(route)) => route.as_str(),
        (None, None) => UNMATCHED,
    };
    state
        .metrics
        .request(endpoint, &method, response.status(), took);
    response
}

/// Builds the routes of the metrics listener: `/metrics`, which reports
/// what [`Metrics`] has counted, what the limits have refused, how many
/// upload slots there are and how many are taken and, when the database
/// answers, how many upload sessions there are, how long the deletion queue
/// is and whether the database is read-only. With a database to fall back
/// to, it also reports whether that one is in use and whether it answers.
pub fn router() -> Router<AppState> {
    Router::new().route("/metrics", get(read))
}

async fn read(State(state): State<AppState>) -> Response {
    let mut text = state.metrics.render();

    let name = "shelter_rate_limited_requests_total";
    family(
        &mut text,
        name,
        "counter",
        "The requests that were refused because of a limit.",
    );
    for (limit, label) in [
        (Limit::SourceFailures, "source_failures"),
        (Limit::NameFailures, "name_failures"),
        (Limit::Anonymous, "anonymous"),
    ] {
        let refused = state.limits.refused(limit);
        sample(&mut text, name, &[("limit", label)], refused);
    }

    let name = "shelter_upload_slots";
    family(
        &mut text,
        name,
        "gauge",
        "The requests that may bring the bytes of a blob at once: max_concurrent_uploads.",
    );
    sample(&mut text, name, &[], state.upload_slots);
    let name = "shelter_upload_slots_in_use";
    family(
        &mut text,
        name,
        "gauge",
        "The requests that bring the bytes of a blob right now, of max_concurrent_uploads.",
    );
    let in_use = state.upload_slots - state.uploads.available_permits();
    sample(&mut text, name, &[], in_use);

    let fallback_up = async {
        let fallback = state.db.fallback()?;
        Some(answers(fallback).await)
    };
    let (backlog, fallback_up) = tokio::join!(backlog(state.db.pool()), fallback_up);
    let name = "shelter_database_up";
    family(
        &mut text,
        name,
        "gauge",
        "Whether the database in use answered when the metrics were read.",
    );
    sample(&mut text, name, &[], u8::from(backlog.is_some()));
    let name = "shelter_database_read_only";
    family(
        &mut text,
        name,
        "gauge",
        "Whether the database in use refused writes when the metrics were read.",
    );
    if let Some(backlog) = &backlog {
        sample(&mut text, name, &[], u8::from(backlog.read_only));
    }
    let name = "shelter_upload_sessions";
    family(
        &mut text,
        name,
        "gauge",
        "The upload sessions that the registry has.",
    );
    if let Some(backlog) = &backlog {
        sample(&mut text, name, &[], backlog.uploads);
    }
    let name = "shelter_deletion_queue_length";
    family(
        &mut text,
        name,
        "gauge",
        "The objects that are queued for deletion.",
    );
    if let Some(backlog) = &backlog {
        sample(&mut text, name, &[], backlog.deletions);
    }
    if let Some(fallback_up) = fallback_up {
        let name = "shelter_database_fallback_in_use";
        family(
            &mut text,
            name,
            "gauge",
            "Whether requests go to the fallback database, as the primary doesn't answer.",
        );
        sample(&mut text, name, &[], u8::from(state.db.on_fallback()));
        let name = "shelter_database_fallbacks_total";
        family(
            &mut text,
            name,
            "counter",
            "The times that requests went to the fallback database.",
        );
        sample(&mut text, name, &[], state.db.fallbacks());
        let name = "shelter_database_fallback_up";
        family(
            &mut text,
            name,
            "gauge",
            "Whether the fallback database answered when the metrics were read.",
        );
        sample(&mut text, name, &[], u8::from(fallback_up));
    }

    let content_type = "text/plain; version=0.0.4; charset=utf-8";
    ([(CONTENT_TYPE, content_type)], text).into_response()
}

/// What the database holds that is waiting to be dealt with, and whether
/// it is read-only.
struct Backlog {
    uploads: i64,
    deletions: i64,
    read_only: bool,
}

/// Asks the database for its [`Backlog`], and gives up on one that
/// doesn't answer within [`DATABASE_PATIENCE`].
async fn backlog(db: &PgPool) -> Option<Backlog> {
    let counts = sqlx::query_as!(
        Backlog,
        r#"SELECT (SELECT count(*) FROM uploads) AS "uploads!",
                  (SELECT count(*) FROM deletions) AS "deletions!",
                  current_setting('transaction_read_only') = 'on' AS "read_only!""#
    )
    .fetch_one(db);
    match timeout(DATABASE_PATIENCE, counts).await {
        Ok(Ok(backlog)) => Some(backlog),
        Ok(Err(err)) => {
            debug!(cause = %err, "the database didn't answer a read of the metrics");
            None
        }
        Err(_) => {
            debug!("the database took too long to answer a read of the metrics");
            None
        }
    }
}

/// Whether the database of `db` answers within [`DATABASE_PATIENCE`].
async fn answers(db: &PgPool) -> bool {
    match timeout(DATABASE_PATIENCE, db::read_only(db)).await {
        Ok(Ok(_)) => true,
        Ok(Err(err)) => {
            debug!(cause = %err, "the fallback database didn't answer a read of the metrics");
            false
        }
        Err(_) => {
            debug!("the fallback database took too long to answer a read of the metrics");
            false
        }
    }
}

fn unix_time(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// Begins the metric `name` in `text`. Its [`sample`]s follow.
fn family(text: &mut String, name: &str, kind: &str, help: &str) {
    writeln!(text, "# HELP {name} {help}").unwrap();
    writeln!(text, "# TYPE {name} {kind}").unwrap();
}

/// Adds to `text` the value that the metric `name` has for `labels`.
fn sample(text: &mut String, name: &str, labels: &[(&str, &str)], value: impl Display) {
    text.push_str(name);
    for (index, (label, of)) in labels.iter().enumerate() {
        text.push(if index == 0 { '{' } else { ',' });
        write!(text, "{label}=\"").unwrap();
        for character in of.chars() {
            match character {
                '\\' => text.push_str("\\\\"),
                '"' => text.push_str("\\\""),
                '\n' => text.push_str("\\n"),
                character => text.push(character),
            }
        }
        text.push('"');
    }
    if !labels.is_empty() {
        text.push('}');
    }
    writeln!(text, " {value}").unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str, name: &str) -> Vec<String> {
        let of_name = |line: &&str| {
            line.strip_prefix(name)
                .is_some_and(|rest| rest.starts_with(['{', ' ']))
        };
        text.lines().filter(of_name).map(str::to_owned).collect()
    }

    #[test]
    fn writes_samples_with_and_without_labels() {
        let mut text = String::new();
        family(&mut text, "things_total", "counter", "The things.");
        sample(&mut text, "things_total", &[], 3);
        sample(&mut text, "things_total", &[("kind", "a")], 1.5);
        sample(
            &mut text,
            "things_total",
            &[("kind", "a\"b\\c\nd"), ("size", "large")],
            0,
        );
        assert_eq!(
            text,
            "# HELP things_total The things.\n\
             # TYPE things_total counter\n\
             things_total 3\n\
             things_total{kind=\"a\"} 1.5\n\
             things_total{kind=\"a\\\"b\\\\c\\nd\",size=\"large\"} 0\n"
        );
    }

    #[test]
    fn counts_requests_by_endpoint_method_and_status() {
        let metrics = Metrics::new();
        let brewed = Method::from_bytes(b"BREW").unwrap();
        let took = Duration::from_millis(1);
        metrics.request("/token", &Method::GET, StatusCode::OK, took);
        metrics.request("/token", &Method::GET, StatusCode::OK, took);
        metrics.request("/token", &Method::GET, StatusCode::UNAUTHORIZED, took);
        metrics.request("/token", &Method::POST, StatusCode::OK, took);
        metrics.request("/token", &brewed, StatusCode::METHOD_NOT_ALLOWED, took);
        metrics.request("/v2/", &Method::HEAD, StatusCode::OK, took);
        assert_eq!(
            lines(&metrics.render(), "shelter_http_requests_total"),
            [
                r#"shelter_http_requests_total{endpoint="/token",method="GET",status="200"} 2"#,
                r#"shelter_http_requests_total{endpoint="/token",method="GET",status="401"} 1"#,
                r#"shelter_http_requests_total{endpoint="/token",method="POST",status="200"} 1"#,
                r#"shelter_http_requests_total{endpoint="/token",method="other",status="405"} 1"#,
                r#"shelter_http_requests_total{endpoint="/v2/",method="HEAD",status="200"} 1"#,
            ]
        );
    }

    #[test]
    fn counts_how_long_requests_took_by_endpoint_and_method() {
        let metrics = Metrics::new();
        for (method, status, millis) in [
            (Method::GET, StatusCode::OK, 3),
            (Method::GET, StatusCode::OK, 5),
            (Method::GET, StatusCode::NOT_FOUND, 7),
            (Method::GET, StatusCode::OK, 2_000),
            (Method::GET, StatusCode::OK, 90_000),
            (Method::HEAD, StatusCode::OK, 60_000),
        ] {
            let took = Duration::from_millis(millis);
            metrics.request("/v2/{*path}", &method, status, took);
        }
        let text = metrics.render();
        assert!(text.contains(
            "# TYPE shelter_http_request_duration_seconds histogram\n\
             shelter_http_request_duration_seconds_bucket{"
        ));
        let series = |method: &str, bound: &str| {
            format!(
                r#"shelter_http_request_duration_seconds_bucket{{endpoint="/v2/{{*path}}",method="{method}",le="{bound}"}}"#
            )
        };
        let bucket = |method: &str, bound: &str| {
            let series = series(method, bound);
            let value = |line| {
                Some(
                    str::strip_prefix(line, &series)?
                        .strip_prefix(' ')?
                        .to_owned(),
                )
            };
            text.lines().find_map(value).unwrap()
        };
        for (bound, count) in [
            ("0.005", "2"),
            ("0.01", "3"),
            ("1", "3"),
            ("2.5", "4"),
            ("30", "4"),
            ("60", "4"),
            ("+Inf", "5"),
        ] {
            assert_eq!(bucket("GET", bound), count, "le={bound} in\n{text}");
        }
        assert_eq!(bucket("HEAD", "30"), "0");
        assert_eq!(bucket("HEAD", "60"), "1");
        let buckets = lines(&text, "shelter_http_request_duration_seconds_bucket");
        assert_eq!(buckets.len(), 2 * (BUCKETS.len() + 1));
        assert_eq!(
            lines(&text, "shelter_http_request_duration_seconds_sum"),
            [
                r#"shelter_http_request_duration_seconds_sum{endpoint="/v2/{*path}",method="GET"} 92.015"#,
                r#"shelter_http_request_duration_seconds_sum{endpoint="/v2/{*path}",method="HEAD"} 60"#,
            ]
        );
        assert_eq!(
            lines(&text, "shelter_http_request_duration_seconds_count"),
            [
                r#"shelter_http_request_duration_seconds_count{endpoint="/v2/{*path}",method="GET"} 5"#,
                r#"shelter_http_request_duration_seconds_count{endpoint="/v2/{*path}",method="HEAD"} 1"#,
            ]
        );
    }

    #[tokio::test]
    async fn records_how_the_passes_of_a_job_went() {
        let metrics = Metrics::new();
        let text = metrics.render();
        assert_eq!(
            lines(&text, "shelter_job_passes_total")[2..4],
            [
                r#"shelter_job_passes_total{shelter_job="gc",result="ok"} 0"#,
                r#"shelter_job_passes_total{shelter_job="gc",result="failed"} 0"#,
            ]
        );
        assert!(lines(&text, "shelter_job_last_success_timestamp_seconds").is_empty());
        assert!(lines(&text, "shelter_job_last_duration_seconds").is_empty());

        let failed: Result<(), &str> = metrics.gc.pass(async { Err("down") }).await;
        assert_eq!(failed, Err("down"));
        let text = metrics.render();
        assert!(lines(&text, "shelter_job_last_success_timestamp_seconds").is_empty());
        assert_eq!(lines(&text, "shelter_job_last_duration_seconds").len(), 1);

        let before = unix_time(SystemTime::now());
        let passed: Result<u8, &str> = metrics.gc.pass(async { Ok(7) }).await;
        assert_eq!(passed, Ok(7));
        let text = metrics.render();
        assert_eq!(
            lines(&text, "shelter_job_passes_total")[2..4],
            [
                r#"shelter_job_passes_total{shelter_job="gc",result="ok"} 1"#,
                r#"shelter_job_passes_total{shelter_job="gc",result="failed"} 1"#,
            ]
        );
        let last = lines(&text, "shelter_job_last_success_timestamp_seconds");
        let time = last[0]
            .strip_prefix(r#"shelter_job_last_success_timestamp_seconds{shelter_job="gc"} "#)
            .unwrap();
        assert!(time.parse::<u64>().unwrap() >= before);
    }

    #[test]
    fn reports_a_gauge_only_once_it_is_set() {
        let metrics = Metrics::new();
        let text = metrics.render();
        assert!(text.contains("# TYPE shelter_scrub_missing_blobs gauge\n"));
        assert!(lines(&text, "shelter_scrub_missing_blobs").is_empty());

        metrics.scrub_missing.set(0);
        metrics.blob_bytes_sent.add(1500);
        let text = metrics.render();
        assert_eq!(
            lines(&text, "shelter_scrub_missing_blobs"),
            ["shelter_scrub_missing_blobs 0"]
        );
        assert_eq!(
            lines(&text, "shelter_blob_bytes_sent_total"),
            ["shelter_blob_bytes_sent_total 1500"]
        );
    }
}

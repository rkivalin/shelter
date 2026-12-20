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
pub const BUCKETS: [f64; 13] = [
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0,
];

/// How Prometheus reads the samples of a metric.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A number that only grows.
    Counter,
    /// A number that goes up and down.
    Gauge,
    /// Durations counted in [`BUCKETS`], with their sum and their count.
    Histogram,
}

impl Kind {
    /// The name that `# TYPE` gives the kind.
    pub fn name(self) -> &'static str {
        match self {
            Self::Counter => "counter",
            Self::Gauge => "gauge",
            Self::Histogram => "histogram",
        }
    }
}

/// A metric that `/metrics` reports, as its `# HELP` and `# TYPE` lines
/// describe it.
#[derive(Debug)]
pub struct Family {
    /// The name of the metric.
    pub name: &'static str,
    /// How Prometheus reads its samples.
    pub kind: Kind,
    /// The names of its labels, in the order that a sample has their
    /// values. A sample of a histogram has `le` too.
    pub labels: &'static [&'static str],
    /// What it counts, as `# HELP` says.
    pub help: &'static str,
}

impl Family {
    const fn new(
        name: &'static str,
        kind: Kind,
        labels: &'static [&'static str],
        help: &'static str,
    ) -> Self {
        Self {
            name,
            kind,
            labels,
            help,
        }
    }
}

const BUILD_INFO: Family = Family::new(
    "shelter_build_info",
    Kind::Gauge,
    &["version"],
    "The version of shelter that runs.",
);
const START_TIME: Family = Family::new(
    "process_start_time_seconds",
    Kind::Gauge,
    &[],
    "When the server started, in seconds since the Unix epoch.",
);
const HTTP_REQUESTS: Family = Family::new(
    "shelter_http_requests_total",
    Kind::Counter,
    &["endpoint", "method", "status"],
    "The requests that were answered, but for health checks.",
);
const HTTP_REQUEST_DURATION: Family = Family::new(
    "shelter_http_request_duration_seconds",
    Kind::Histogram,
    &["endpoint", "method"],
    "How long requests took until the head of their answer, but for health checks.",
);
const BLOB_BYTES_RECEIVED: Family = Family::new(
    "shelter_blob_bytes_received_total",
    Kind::Counter,
    &[],
    "The bytes of blobs that clients have pushed.",
);
const BLOB_BYTES_SENT: Family = Family::new(
    "shelter_blob_bytes_sent_total",
    Kind::Counter,
    &[],
    "The bytes of blobs that clients have pulled.",
);
const STORAGE_WRITES_REFUSED: Family = Family::new(
    "shelter_storage_writes_refused_total",
    Kind::Counter,
    &[],
    "The uploads that failed because the object store refused a write, which it may do when \
     the bucket is full.",
);
const JOB_PASSES: Family = Family::new(
    "shelter_job_passes_total",
    Kind::Counter,
    &[JOB, "result"],
    "The passes of a background job that ended, by how they ended.",
);
const JOB_LAST_SUCCESS: Family = Family::new(
    "shelter_job_last_success_timestamp_seconds",
    Kind::Gauge,
    &[JOB],
    "When a pass of a background job last ended without failing, in seconds since the Unix \
     epoch.",
);
const JOB_LAST_DURATION: Family = Family::new(
    "shelter_job_last_duration_seconds",
    Kind::Gauge,
    &[JOB],
    "How long the last pass of a background job took.",
);
const RETENTION_TAGS: Family = Family::new(
    "shelter_retention_tags_deleted_total",
    Kind::Counter,
    &[],
    "The tags that retention has deleted.",
);
const RETENTION_MANIFESTS: Family = Family::new(
    "shelter_retention_manifests_deleted_total",
    Kind::Counter,
    &[],
    "The manifests that retention has deleted.",
);
const RETENTION_FAILURES: Family = Family::new(
    "shelter_retention_failures_total",
    Kind::Counter,
    &[],
    "The namespaces whose rules retention couldn't read and the repositories it couldn't apply \
     rules to.",
);
const GC_UNLINKED: Family = Family::new(
    "shelter_gc_blobs_unlinked_total",
    Kind::Counter,
    &[],
    "The blobs that garbage collection has taken out of a repository.",
);
const GC_BLOBS: Family = Family::new(
    "shelter_gc_blobs_deleted_total",
    Kind::Counter,
    &[],
    "The blobs that garbage collection has deleted.",
);
const GC_REPOS: Family = Family::new(
    "shelter_gc_repositories_removed_total",
    Kind::Counter,
    &[],
    "The empty repositories that garbage collection has removed.",
);
const JANITOR_ENDED: Family = Family::new(
    "shelter_janitor_uploads_ended_total",
    Kind::Counter,
    &[],
    "The stale upload sessions that the janitor has ended.",
);
const JANITOR_FAILURES: Family = Family::new(
    "shelter_janitor_failures_total",
    Kind::Counter,
    &[],
    "The times the janitor couldn't end a stale upload session.",
);
const SCRUB_ORPHANS: Family = Family::new(
    "shelter_scrub_orphans_total",
    Kind::Counter,
    &[],
    "The objects that scrubs have queued for deletion because nothing named them.",
);
const SCRUB_REHASHED: Family = Family::new(
    "shelter_scrub_blobs_rehashed_total",
    Kind::Counter,
    &[],
    "The blobs that scrubs have read back to hash them again.",
);
const DELETIONS_DELETED: Family = Family::new(
    "shelter_deletions_objects_deleted_total",
    Kind::Counter,
    &[],
    "The objects that the deletion worker has deleted from the store.",
);
const DELETIONS_FAILURES: Family = Family::new(
    "shelter_deletions_failures_total",
    Kind::Counter,
    &[],
    "The times the deletion worker couldn't delete an object, which stayed queued.",
);
const EVENTS_DELETED: Family = Family::new(
    "shelter_events_deleted_total",
    Kind::Counter,
    &[],
    "The events that were deleted from the history because it keeps them no longer.",
);
const SCRUB_OBJECTS: Family = Family::new(
    "shelter_scrub_objects",
    Kind::Gauge,
    &[],
    "The objects that the last scrub found in the bucket.",
);
const SCRUB_MISSING: Family = Family::new(
    "shelter_scrub_missing_blobs",
    Kind::Gauge,
    &[],
    "The blobs that the last scrub found no object of.",
);
const SCRUB_CORRUPT: Family = Family::new(
    "shelter_scrub_corrupt_blobs",
    Kind::Gauge,
    &[],
    "The blobs whose object didn't have their digest in the last scrub.",
);
const SCRUB_UNREAD: Family = Family::new(
    "shelter_scrub_unread_blobs",
    Kind::Gauge,
    &[],
    "The blobs that the last scrub couldn't read to hash them again.",
);
const RATE_LIMITED: Family = Family::new(
    "shelter_rate_limited_requests_total",
    Kind::Counter,
    &["limit"],
    "The requests that were refused because of a limit.",
);
const UPLOAD_SLOTS: Family = Family::new(
    "shelter_upload_slots",
    Kind::Gauge,
    &[],
    "The requests that may bring the bytes of a blob at once: max_concurrent_uploads.",
);
const UPLOAD_SLOTS_IN_USE: Family = Family::new(
    "shelter_upload_slots_in_use",
    Kind::Gauge,
    &[],
    "The requests that bring the bytes of a blob right now, of max_concurrent_uploads.",
);
const DATABASE_UP: Family = Family::new(
    "shelter_database_up",
    Kind::Gauge,
    &[],
    "Whether the database in use answered when the metrics were read.",
);
const DATABASE_READ_ONLY: Family = Family::new(
    "shelter_database_read_only",
    Kind::Gauge,
    &[],
    "Whether the database in use refused writes when the metrics were read.",
);
const UPLOAD_SESSIONS: Family = Family::new(
    "shelter_upload_sessions",
    Kind::Gauge,
    &[],
    "The upload sessions that the registry has.",
);
const DELETION_QUEUE_LENGTH: Family = Family::new(
    "shelter_deletion_queue_length",
    Kind::Gauge,
    &[],
    "The objects that are queued for deletion.",
);
const FALLBACK_IN_USE: Family = Family::new(
    "shelter_database_fallback_in_use",
    Kind::Gauge,
    &[],
    "Whether requests go to the fallback database, as the primary doesn't answer.",
);
const FALLBACKS: Family = Family::new(
    "shelter_database_fallbacks_total",
    Kind::Counter,
    &[],
    "The times that requests went to the fallback database.",
);
const FALLBACK_UP: Family = Family::new(
    "shelter_database_fallback_up",
    Kind::Gauge,
    &[],
    "Whether the fallback database answered when the metrics were read.",
);

/// Every metric that `/metrics` reports, in the order that it reports
/// them. Those of a fallback database are reported only where there is
/// one.
pub const FAMILIES: [Family; 37] = [
    BUILD_INFO,
    START_TIME,
    HTTP_REQUESTS,
    HTTP_REQUEST_DURATION,
    BLOB_BYTES_RECEIVED,
    BLOB_BYTES_SENT,
    STORAGE_WRITES_REFUSED,
    JOB_PASSES,
    JOB_LAST_SUCCESS,
    JOB_LAST_DURATION,
    RETENTION_TAGS,
    RETENTION_MANIFESTS,
    RETENTION_FAILURES,
    GC_UNLINKED,
    GC_BLOBS,
    GC_REPOS,
    JANITOR_ENDED,
    JANITOR_FAILURES,
    SCRUB_ORPHANS,
    SCRUB_REHASHED,
    DELETIONS_DELETED,
    DELETIONS_FAILURES,
    EVENTS_DELETED,
    SCRUB_OBJECTS,
    SCRUB_MISSING,
    SCRUB_CORRUPT,
    SCRUB_UNREAD,
    RATE_LIMITED,
    UPLOAD_SLOTS,
    UPLOAD_SLOTS_IN_USE,
    DATABASE_UP,
    DATABASE_READ_ONLY,
    UPLOAD_SESSIONS,
    DELETION_QUEUE_LENGTH,
    FALLBACK_IN_USE,
    FALLBACKS,
    FALLBACK_UP,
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

    /// Adds to `text` the samples of the histogram `family` for `values`,
    /// the values of its labels: one for each bucket, with the durations of
    /// the buckets below it, then their sum and their count.
    fn render(&self, text: &mut String, family: &Family, values: &[&str]) {
        let labels = labels(family, values);
        let bucket = format!("{}_bucket", family.name);
        let mut count = 0;
        let bounds = BUCKETS.map(|bound| bound.to_string());
        let bounds = bounds.iter().map(String::as_str).chain(["+Inf"]);
        for (bound, in_bucket) in bounds.zip(self.buckets) {
            count += in_bucket;
            let labels = [labels.as_slice(), &[("le", bound)]].concat();
            series(text, &bucket, &labels, count);
        }
        let sum = self.sum.as_secs_f64();
        series(text, &format!("{}_sum", family.name), &labels, sum);
        series(text, &format!("{}_count", family.name), &labels, count);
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
        family(&mut text, &BUILD_INFO);
        sample(&mut text, &BUILD_INFO, &[crate::VERSION], 1);
        family(&mut text, &START_TIME);
        sample(&mut text, &START_TIME, &[], unix_time(self.started));

        family(&mut text, &HTTP_REQUESTS);
        let requests = self.requests.lock().unwrap();
        for (endpoint, by_method) in requests.iter() {
            for (method, answered) in by_method {
                for (status, count) in &answered.statuses {
                    let values = [endpoint.as_str(), method, &status.to_string()];
                    sample(&mut text, &HTTP_REQUESTS, &values, count);
                }
            }
        }
        family(&mut text, &HTTP_REQUEST_DURATION);
        for (endpoint, by_method) in requests.iter() {
            for (method, answered) in by_method {
                let values = [endpoint.as_str(), method];
                answered
                    .durations
                    .render(&mut text, &HTTP_REQUEST_DURATION, &values);
            }
        }
        drop(requests);
        for (family, counter) in [
            (&BLOB_BYTES_RECEIVED, &self.blob_bytes_received),
            (&BLOB_BYTES_SENT, &self.blob_bytes_sent),
            (&STORAGE_WRITES_REFUSED, &self.storage_refused),
        ] {
            self::family(&mut text, family);
            sample(&mut text, family, &[], counter.get());
        }

        self.render_jobs(&mut text);
        for (family, counter) in [
            (&RETENTION_TAGS, &self.retention_tags),
            (&RETENTION_MANIFESTS, &self.retention_manifests),
            (&RETENTION_FAILURES, &self.retention_failures),
            (&GC_UNLINKED, &self.gc_unlinked),
            (&GC_BLOBS, &self.gc_blobs),
            (&GC_REPOS, &self.gc_repos),
            (&JANITOR_ENDED, &self.janitor_ended),
            (&JANITOR_FAILURES, &self.janitor_failures),
            (&SCRUB_ORPHANS, &self.scrub_orphans),
            (&SCRUB_REHASHED, &self.scrub_rehashed),
            (&DELETIONS_DELETED, &self.deletions_deleted),
            (&DELETIONS_FAILURES, &self.deletions_failures),
            (&EVENTS_DELETED, &self.events_deleted),
        ] {
            self::family(&mut text, family);
            sample(&mut text, family, &[], counter.get());
        }
        for (family, gauge) in [
            (&SCRUB_OBJECTS, &self.scrub_objects),
            (&SCRUB_MISSING, &self.scrub_missing),
            (&SCRUB_CORRUPT, &self.scrub_corrupt),
            (&SCRUB_UNREAD, &self.scrub_unread),
        ] {
            self::family(&mut text, family);
            if let Some(value) = gauge.get() {
                sample(&mut text, family, &[], value);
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
        family(text, &JOB_PASSES);
        for (job, passes) in jobs {
            for (result, counter) in [("ok", &passes.succeeded), ("failed", &passes.failed)] {
                sample(text, &JOB_PASSES, &[job, result], counter.get());
            }
        }
        family(text, &JOB_LAST_SUCCESS);
        for (job, passes) in jobs {
            if let Some(time) = passes.last_success.get() {
                sample(text, &JOB_LAST_SUCCESS, &[job], time);
            }
        }
        family(text, &JOB_LAST_DURATION);
        for (job, passes) in jobs {
            if let Some(millis) = passes.last_millis.get() {
                let seconds = millis as f64 / 1000.0;
                sample(text, &JOB_LAST_DURATION, &[job], seconds);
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

    family(&mut text, &RATE_LIMITED);
    for (limit, label) in [
        (Limit::SourceFailures, "source_failures"),
        (Limit::NameFailures, "name_failures"),
        (Limit::Anonymous, "anonymous"),
    ] {
        let refused = state.limits.refused(limit);
        sample(&mut text, &RATE_LIMITED, &[label], refused);
    }

    family(&mut text, &UPLOAD_SLOTS);
    sample(&mut text, &UPLOAD_SLOTS, &[], state.upload_slots);
    family(&mut text, &UPLOAD_SLOTS_IN_USE);
    let in_use = state.upload_slots - state.uploads.available_permits();
    sample(&mut text, &UPLOAD_SLOTS_IN_USE, &[], in_use);

    let fallback_up = async {
        let fallback = state.db.fallback()?;
        Some(answers(fallback).await)
    };
    let (backlog, fallback_up) = tokio::join!(backlog(state.db.pool()), fallback_up);
    family(&mut text, &DATABASE_UP);
    sample(&mut text, &DATABASE_UP, &[], u8::from(backlog.is_some()));
    family(&mut text, &DATABASE_READ_ONLY);
    if let Some(backlog) = &backlog {
        let read_only = u8::from(backlog.read_only);
        sample(&mut text, &DATABASE_READ_ONLY, &[], read_only);
    }
    family(&mut text, &UPLOAD_SESSIONS);
    if let Some(backlog) = &backlog {
        sample(&mut text, &UPLOAD_SESSIONS, &[], backlog.uploads);
    }
    family(&mut text, &DELETION_QUEUE_LENGTH);
    if let Some(backlog) = &backlog {
        sample(&mut text, &DELETION_QUEUE_LENGTH, &[], backlog.deletions);
    }
    if let Some(fallback_up) = fallback_up {
        family(&mut text, &FALLBACK_IN_USE);
        let in_use = u8::from(state.db.on_fallback());
        sample(&mut text, &FALLBACK_IN_USE, &[], in_use);
        family(&mut text, &FALLBACKS);
        sample(&mut text, &FALLBACKS, &[], state.db.fallbacks());
        family(&mut text, &FALLBACK_UP);
        sample(&mut text, &FALLBACK_UP, &[], u8::from(fallback_up));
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

/// Begins `family` in `text`. Its [`sample`]s follow.
fn family(text: &mut String, family: &Family) {
    writeln!(text, "# HELP {} {}", family.name, family.help).unwrap();
    writeln!(text, "# TYPE {} {}", family.name, family.kind.name()).unwrap();
}

/// Adds to `text` the value that `family` has for `values`, the values of
/// its labels.
fn sample(text: &mut String, family: &Family, values: &[&str], value: impl Display) {
    series(text, family.name, &labels(family, values), value);
}

/// Pairs the labels of `family` with their `values`.
fn labels<'a>(family: &Family, values: &[&'a str]) -> Vec<(&'static str, &'a str)> {
    debug_assert_eq!(
        family.labels.len(),
        values.len(),
        "the labels of {}",
        family.name
    );
    family
        .labels
        .iter()
        .copied()
        .zip(values.iter().copied())
        .collect()
}

/// Adds to `text` the value that the series `name` has for `labels`.
fn series(text: &mut String, name: &str, labels: &[(&str, &str)], value: impl Display) {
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
        const THINGS: Family = Family::new("things", Kind::Gauge, &[], "The things.");
        const SORTED: Family = Family::new(
            "sorted_things_total",
            Kind::Counter,
            &["kind", "size"],
            "The things, by kind and size.",
        );
        let mut text = String::new();
        family(&mut text, &THINGS);
        sample(&mut text, &THINGS, &[], 1.5);
        family(&mut text, &SORTED);
        sample(&mut text, &SORTED, &["a", "large"], 3);
        sample(&mut text, &SORTED, &["a\"b\\c\nd", "large"], 0);
        assert_eq!(
            text,
            "# HELP things The things.\n\
             # TYPE things gauge\n\
             things 1.5\n\
             # HELP sorted_things_total The things, by kind and size.\n\
             # TYPE sorted_things_total counter\n\
             sorted_things_total{kind=\"a\",size=\"large\"} 3\n\
             sorted_things_total{kind=\"a\\\"b\\\\c\\nd\",size=\"large\"} 0\n"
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

//! The metrics: what the server counts and where it reports it.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use regex::Regex;
use reqwest::StatusCode;
use reqwest::header::{CONTENT_TYPE, LOCATION, RANGE};
use serde_json::Value;
use shelter::metrics::{FAMILIES, Metrics};
use shelter::retention;
use shelter::scrub;
use sqlx::PgPool;

use crate::common::{
    TestServer, client, content, dev_config, dev_store, eventually, fed, push_blob, sample, sha256,
    with_fallback,
};

const REPO: &str = "library/app";

fn requests(metrics: &str, endpoint: &str, method: &str, status: u16) -> Option<f64> {
    let series = format!(
        r#"shelter_http_requests_total{{endpoint="{endpoint}",method="{method}",status="{status}"}}"#
    );
    sample(metrics, &series)
}

#[sqlx::test(migrations = false)]
async fn serves_the_metrics_on_a_listener_of_their_own(db: PgPool) {
    let server = TestServer::start(&db).await;
    let url = server.metrics_url.as_ref().unwrap();

    let response = client().get(url).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[CONTENT_TYPE],
        "text/plain; version=0.0.4; charset=utf-8"
    );
    let metrics = response.text().await.unwrap();
    let version = format!(r#"shelter_build_info{{version="{}"}}"#, shelter::VERSION);
    assert_eq!(sample(&metrics, &version), Some(1.0));
    assert!(sample(&metrics, "process_start_time_seconds") > Some(0.0));
    assert_eq!(sample(&metrics, "shelter_database_up"), Some(1.0));
    assert_eq!(sample(&metrics, "shelter_database_fallback_in_use"), None);
    assert_eq!(sample(&metrics, "shelter_database_fallback_up"), None);

    let elsewhere = url.replace("/metrics", "/healthz");
    let response = client().get(elsewhere).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = client()
        .get(format!("{}/metrics", server.url))
        .send()
        .await
        .unwrap();
    assert!(
        !response
            .text()
            .await
            .unwrap()
            .contains("shelter_build_info")
    );
}

/// Adds to `queries` the PromQL of every query under `node` of a Grafana
/// dashboard.
fn queries<'a>(node: &'a Value, queries: &mut Vec<&'a str>) {
    match node {
        Value::Object(members) => {
            if let Some(Value::String(query)) = members.get("expr") {
                queries.push(query);
            }
            for member in members.values() {
                self::queries(member, queries);
            }
        }
        Value::Array(items) => items.iter().for_each(|item| self::queries(item, queries)),
        _ => {}
    }
}

#[sqlx::test(migrations = false)]
async fn reports_every_metric_of_the_example_dashboard(db: PgPool) {
    let server = TestServer::start_with(with_fallback(dev_config(&db), &db)).await;
    let metrics = server.metrics().await;
    let families: HashMap<&str, &str> = metrics
        .lines()
        .filter_map(|line| line.strip_prefix("# TYPE ")?.split_once(' '))
        .collect();
    let of_histogram = |name: &str| {
        ["_bucket", "_sum", "_count"].iter().any(|suffix| {
            let family = name.strip_suffix(suffix);
            family.is_some_and(|family| families.get(family) == Some(&"histogram"))
        })
    };

    let dashboard = include_str!("../../examples/grafana/shelter.json");
    let dashboard: Value = serde_json::from_str(dashboard).unwrap();
    let mut found = Vec::new();
    queries(&dashboard, &mut found);
    let selector = Regex::new(r"([a-zA-Z_:][a-zA-Z0-9_:]*)\{([^}]*)\}").unwrap();
    let mut selected = 0;
    for query in found {
        for captures in selector.captures_iter(query) {
            let (name, labels) = (&captures[1], &captures[2]);
            assert!(
                labels.starts_with(r#"job="$job""#),
                "{name} isn't selected by job in {query}"
            );
            assert!(
                name == "up" || families.contains_key(name) || of_histogram(name),
                "the dashboard queries {name}, which /metrics doesn't report"
            );
            selected += 1;
        }
    }
    assert!(selected > 40, "only {selected} metrics in the dashboard");
}

#[sqlx::test(migrations = false)]
async fn reports_the_metrics_of_the_reference_in_its_order(db: PgPool) {
    let server = TestServer::start_with(with_fallback(dev_config(&db), &db)).await;
    let metrics = server.metrics().await;
    let described: Vec<&str> = metrics
        .lines()
        .filter(|line| line.starts_with('#'))
        .collect();
    let families: Vec<String> = FAMILIES
        .iter()
        .flat_map(|family| {
            [
                format!("# HELP {} {}", family.name, family.help),
                format!("# TYPE {} {}", family.name, family.kind.name()),
            ]
        })
        .collect();
    assert_eq!(described, families);
}

#[sqlx::test(migrations = false)]
async fn serves_no_metrics_unless_it_is_told_where(db: PgPool) {
    let mut config = dev_config(&db);
    config.metrics_listen = None;
    let server = TestServer::start_with(config).await;
    assert!(server.metrics_url.is_none());
}

#[sqlx::test(migrations = false)]
async fn counts_requests_by_endpoint_method_and_status(db: PgPool) {
    let server = TestServer::start(&db).await;
    let url = |path: &str| format!("{}{path}", server.url);
    let digest = sha256(b"absent");

    for _ in 0..2 {
        let response = server.client().get(url("/v2/")).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }
    let response = client().get(url("/v2/")).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let blob = url(&format!("/v2/{REPO}/blobs/{digest}"));
    let response = server.client().head(blob).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    push_blob(&server, "other/app", &sha256(b"content"), b"content").await;
    let response = client().get(url("/v2/Library/tags/list")).send().await;
    assert_eq!(response.unwrap().status(), StatusCode::BAD_REQUEST);
    let response = client().get(url("/token")).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let response = client().get(url("/api/v1/namespaces/7")).send().await;
    assert_eq!(response.unwrap().status(), StatusCode::UNAUTHORIZED);
    let response = client().get(url("/api/v1/nothing-here")).send().await;
    assert_eq!(response.unwrap().status(), StatusCode::NOT_FOUND);
    let response = client()
        .get(url("/_app/nothing-here"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = client().get(url("/healthz")).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let metrics = server.metrics().await;
    for (endpoint, method, status, count) in [
        ("/v2/", "GET", 200, 2.0),
        ("/v2/", "GET", 401, 1.0),
        ("/v2/{name}/blobs/{digest}", "HEAD", 404, 1.0),
        ("/v2/{name}/blobs/uploads/", "POST", 201, 1.0),
        ("/v2/{*path}", "GET", 400, 1.0),
        ("/token", "GET", 200, 1.0),
        ("/api/v1/namespaces/{namespace}", "GET", 401, 1.0),
        ("unmatched", "GET", 404, 1.0),
        ("/{*path}", "GET", 404, 1.0),
    ] {
        assert_eq!(
            requests(&metrics, endpoint, method, status),
            Some(count),
            "{method} {endpoint} {status} in\n{metrics}"
        );
    }
    let counted = |line: &&str| line.starts_with("shelter_http_requests_total{");
    assert_eq!(metrics.lines().filter(counted).count(), 9, "{metrics}");

    let timed = |endpoint: &str, method: &str, suffix: &str, le: &str| {
        let series = format!(
            r#"shelter_http_request_duration_seconds_{suffix}{{endpoint="{endpoint}",method="{method}"{le}}}"#
        );
        sample(&metrics, &series)
    };
    assert_eq!(timed("/v2/", "GET", "count", ""), Some(3.0));
    let every = r#",le="+Inf""#;
    assert_eq!(timed("/v2/", "GET", "bucket", every), Some(3.0));
    assert!(timed("/v2/", "GET", "sum", "") > Some(0.0));
    assert_eq!(timed("unmatched", "GET", "count", ""), Some(1.0));
    let timed = |line: &&str| line.starts_with("shelter_http_request_duration_seconds_count{");
    assert_eq!(metrics.lines().filter(timed).count(), 8, "{metrics}");
}

#[sqlx::test(migrations = false)]
async fn times_a_request_with_the_body_that_is_read_before_the_answer(db: PgPool) {
    let server = TestServer::start(&db).await;
    let uploads = format!("{}/v2/{REPO}/blobs/uploads/", server.url);
    let response = server.client().post(&uploads).send().await.unwrap();
    let location = response.headers()[LOCATION].to_str().unwrap();
    let (pieces, body) = fed();
    let request = server
        .client()
        .patch(format!("{}{location}", server.url))
        .body(body)
        .send();
    let request = tokio::spawn(request);
    pieces.send(Ok(Bytes::from_static(b"some"))).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    drop(pieces);
    let response = request.await.unwrap().unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);

    let metrics = server.metrics().await;
    let series = r#"{endpoint="/v2/{name}/blobs/uploads/{id}",method="PATCH"}"#;
    let took = format!("shelter_http_request_duration_seconds_sum{series}");
    assert!(sample(&metrics, &took) >= Some(0.3), "{metrics}");
    let within = r#"{endpoint="/v2/{name}/blobs/uploads/{id}",method="PATCH",le="0.25"}"#;
    let within = format!("shelter_http_request_duration_seconds_bucket{within}");
    assert_eq!(sample(&metrics, &within), Some(0.0));
}

#[sqlx::test(migrations = false)]
async fn counts_the_bytes_of_the_blobs_that_are_pushed_and_pulled(db: PgPool) {
    let server = TestServer::start(&db).await;
    let data = content(1, 500);
    let digest = sha256(&data);
    push_blob(&server, REPO, &digest, &data).await;

    let uploads = format!("{}/v2/{REPO}/blobs/uploads/", server.url);
    let response = server.client().post(uploads).send().await.unwrap();
    let location = response.headers()[LOCATION].to_str().unwrap();
    let location = format!("{}{location}", server.url);
    let request = server.client().patch(&location).body(data[..300].to_vec());
    assert_eq!(request.send().await.unwrap().status(), StatusCode::ACCEPTED);
    let request = server
        .client()
        .put(format!("{location}?digest={digest}"))
        .body(data[300..].to_vec());
    assert_eq!(request.send().await.unwrap().status(), StatusCode::CREATED);

    let blob = format!("{}/v2/{REPO}/blobs/{digest}", server.url);
    let response = server.client().get(&blob).send().await.unwrap();
    assert_eq!(response.bytes().await.unwrap(), data);
    let request = server.client().get(&blob).header(RANGE, "bytes=100-199");
    let response = request.send().await.unwrap();
    assert_eq!(response.bytes().await.unwrap(), data[100..200]);
    let response = server.client().head(&blob).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let metrics = server.metrics().await;
    assert_eq!(
        sample(&metrics, "shelter_blob_bytes_received_total"),
        Some(1000.0)
    );
    assert_eq!(
        sample(&metrics, "shelter_blob_bytes_sent_total"),
        Some(600.0)
    );
}

#[sqlx::test(migrations = false)]
async fn reports_the_uploads_and_the_deletion_queue(db: PgPool) {
    let server = TestServer::start(&db).await;
    let metrics = server.metrics().await;
    assert_eq!(sample(&metrics, "shelter_upload_sessions"), Some(0.0));
    assert_eq!(sample(&metrics, "shelter_upload_slots"), Some(16.0));
    assert_eq!(sample(&metrics, "shelter_upload_slots_in_use"), Some(0.0));
    assert_eq!(sample(&metrics, "shelter_deletion_queue_length"), Some(0.0));

    let uploads = format!("{}/v2/{REPO}/blobs/uploads/", server.url);
    let response = server.client().post(&uploads).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let response = server.client().post(&uploads).send().await.unwrap();
    let location = response.headers()[LOCATION].to_str().unwrap();
    let (pieces, body) = fed();
    let request = server
        .client()
        .patch(format!("{}{location}", server.url))
        .body(body)
        .send();
    let request = tokio::spawn(request);
    pieces.send(Ok(Bytes::from_static(b"some"))).await.unwrap();
    sqlx::query!(
        "INSERT INTO deletions (storage_key)
         VALUES ('blobs/00000000-0000-4000-8000-000000000001'),
                ('blobs/00000000-0000-4000-8000-000000000002'),
                ('blobs/00000000-0000-4000-8000-000000000003')"
    )
    .execute(&db)
    .await
    .unwrap();

    eventually("the request never took a slot", async || {
        sample(&server.metrics().await, "shelter_upload_slots_in_use") == Some(1.0)
    })
    .await;
    let metrics = server.metrics().await;
    assert_eq!(sample(&metrics, "shelter_upload_sessions"), Some(2.0));
    assert_eq!(sample(&metrics, "shelter_deletion_queue_length"), Some(3.0));

    drop(pieces);
    let response = request.await.unwrap().unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let metrics = server.metrics().await;
    assert_eq!(sample(&metrics, "shelter_upload_slots_in_use"), Some(0.0));
    assert_eq!(
        sample(&metrics, "shelter_blob_bytes_received_total"),
        Some(4.0)
    );
}

#[sqlx::test(migrations = false)]
async fn reports_the_rest_when_the_database_does_not_answer(db: PgPool) {
    let server = TestServer::start(&db).await;
    let response = server.client().get(format!("{}/v2/", server.url)).send();
    assert_eq!(response.await.unwrap().status(), StatusCode::OK);
    sqlx::query!("ALTER TABLE deletions RENAME TO renamed")
        .execute(&db)
        .await
        .unwrap();

    let metrics = server.metrics().await;
    assert_eq!(sample(&metrics, "shelter_database_up"), Some(0.0));
    assert_eq!(sample(&metrics, "shelter_upload_sessions"), None);
    assert_eq!(sample(&metrics, "shelter_deletion_queue_length"), None);
    assert_eq!(requests(&metrics, "/v2/", "GET", 200), Some(1.0));
}

#[sqlx::test(migrations = false)]
async fn counts_the_requests_that_a_limit_refuses(db: PgPool) {
    let mut config = dev_config(&db);
    config.anonymous_requests_per_minute = 1;
    let server = TestServer::start_with(config).await;
    let refused = |metrics: &str, limit: &str| {
        let series = format!(r#"shelter_rate_limited_requests_total{{limit="{limit}"}}"#);
        sample(metrics, &series)
    };
    let metrics = server.metrics().await;
    assert_eq!(refused(&metrics, "anonymous"), Some(0.0));

    let token = format!("{}/token", server.url);
    for status in [
        StatusCode::OK,
        StatusCode::TOO_MANY_REQUESTS,
        StatusCode::TOO_MANY_REQUESTS,
    ] {
        let response = client().get(&token).send().await.unwrap();
        assert_eq!(response.status(), status);
    }

    let metrics = server.metrics().await;
    assert_eq!(refused(&metrics, "anonymous"), Some(2.0));
    assert_eq!(refused(&metrics, "source_failures"), Some(0.0));
    assert_eq!(refused(&metrics, "name_failures"), Some(0.0));
    assert_eq!(requests(&metrics, "/token", "GET", 429), Some(2.0));
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn records_the_passes_of_retention_and_of_the_scrub(db: PgPool) {
    let metrics = Arc::new(Metrics::new());
    let hour = Duration::from_secs(3600);
    let passes = |metrics: &str, job: &str| {
        let series = format!(r#"shelter_job_passes_total{{shelter_job="{job}",result="ok"}}"#);
        sample(metrics, &series)
    };
    let last_success = |metrics: &str, job: &str| {
        let series =
            format!(r#"shelter_job_last_success_timestamp_seconds{{shelter_job="{job}"}}"#);
        sample(metrics, &series)
    };
    assert_eq!(last_success(&metrics.render(), "retention"), None);
    assert_eq!(sample(&metrics.render(), "shelter_scrub_objects"), None);

    let interval = Duration::from_millis(10);
    let retention = retention::run(db.clone().into(), Arc::clone(&metrics), interval);
    let retention = tokio::spawn(retention);
    eventually("retention never passed", async || {
        passes(&metrics.render(), "retention") >= Some(2.0)
    })
    .await;
    retention.abort();
    let rendered = metrics.render();
    assert!(last_success(&rendered, "retention") > Some(0.0));
    assert_eq!(
        sample(&rendered, "shelter_retention_tags_deleted_total"),
        Some(0.0)
    );

    let scrub = scrub::run(
        db.clone().into(),
        dev_store(),
        Arc::clone(&metrics),
        0,
        Duration::ZERO,
        hour,
    );
    let scrub = tokio::spawn(scrub);
    eventually("the scrub never passed", async || {
        passes(&metrics.render(), "scrub") == Some(1.0)
    })
    .await;
    scrub.abort();
    let rendered = metrics.render();
    assert!(sample(&rendered, "shelter_scrub_objects").is_some());
    assert_eq!(sample(&rendered, "shelter_scrub_missing_blobs"), Some(0.0));
    assert_eq!(sample(&rendered, "shelter_scrub_corrupt_blobs"), Some(0.0));
    let duration = r#"shelter_job_last_duration_seconds{shelter_job="scrub"}"#;
    assert!(sample(&rendered, duration).is_some());
}

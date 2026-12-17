//! A database to fall back to: what the registry does while its primary
//! database doesn't answer, with the hot standby of the dev stack to fall
//! back to.

use std::time::Duration;

use reqwest::StatusCode;
use reqwest::header::CONTENT_TYPE;
use shelter::config::Secret;
use shelter::db::{self, Db, connect};
use sqlx::postgres::PgConnectOptions;
use sqlx::{ConnectOptions, PgPool};
use tokio::task::JoinHandle;

use crate::common::{
    self, OCI_MANIFEST, Switch, TestServer, content, eventually, failure, image_in, push, sample,
    standby, with_fallback,
};

const REPO: &str = "library/app";

/// How often the tests ask the primary whether it answers, and how long
/// they give it to.
const INTERVAL: Duration = Duration::from_millis(10);
const PATIENCE: Duration = Duration::from_millis(500);

/// Connects to the database of `db` through `switch`, with the hot
/// standby's copy of it to fall back to.
async fn databases(switch: &Switch, db: &PgPool) -> anyhow::Result<Db> {
    connect(&with_fallback(switch.config(db), db).database).await
}

/// Follows the primary of `databases` until the task is aborted.
fn follow(databases: &Db) -> JoinHandle<()> {
    let databases = databases.clone();
    tokio::spawn(async move { databases.follow(INTERVAL, PATIENCE).await })
}

async fn on_fallback(databases: &Db) {
    eventually("requests never went to the fallback", async || {
        databases.on_fallback()
    })
    .await;
    assert!(db::read_only(databases.pool()).await.unwrap());
}

async fn on_primary(databases: &Db) {
    eventually("requests never went back to the primary", async || {
        !databases.on_fallback()
    })
    .await;
    assert!(!db::read_only(databases.pool()).await.unwrap());
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn falls_back_while_the_primary_is_down(db: PgPool) {
    standby(&db).await;
    let switch = Switch::to_primary(&db).await;
    let databases = databases(&switch, &db).await.unwrap();
    assert!(!databases.on_fallback());
    assert!(!db::read_only(databases.pool()).await.unwrap());
    let following = follow(&databases);

    switch.go_down();
    on_fallback(&databases).await;
    assert_eq!(databases.fallbacks(), 1);

    switch.lead_to_primary();
    on_primary(&databases).await;
    switch.go_down();
    on_fallback(&databases).await;
    assert_eq!(databases.fallbacks(), 2);
    following.abort();
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn falls_back_while_the_primary_does_not_answer(db: PgPool) {
    standby(&db).await;
    let switch = Switch::to_primary(&db).await;
    let databases = databases(&switch, &db).await.unwrap();
    let following = follow(&databases);
    assert!(!db::read_only(databases.pool()).await.unwrap());

    switch.fall_silent();
    on_fallback(&databases).await;

    switch.lead_to_primary();
    on_primary(&databases).await;
    following.abort();
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn starts_on_the_fallback_while_the_primary_is_down(db: PgPool) {
    standby(&db).await;
    let switch = Switch::to_primary(&db).await;
    switch.go_down();

    let databases = databases(&switch, &db).await.unwrap();
    assert!(databases.on_fallback());
    assert_eq!(databases.fallbacks(), 1);
    assert!(db::read_only(databases.pool()).await.unwrap());

    let following = follow(&databases);
    switch.lead_to_primary();
    on_primary(&databases).await;
    following.abort();
}

#[sqlx::test(migrations = false)]
async fn does_not_start_on_a_fallback_without_the_schema(db: PgPool) {
    standby(&db).await;
    let switch = Switch::to_primary(&db).await;
    switch.go_down();

    let error = databases(&switch, &db).await.unwrap_err();
    assert_eq!(
        format!("{error:#}"),
        "starting on the fallback database: \
         the database is read-only and its schema is not up to date: \
         it lacks migration 1, which shelter can't apply there"
    );
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn does_not_fall_back_from_a_primary_that_answers_with_an_error(db: PgPool) {
    standby(&db).await;
    let mut config = with_fallback(common::dev_config(&db), &db);
    let elsewhere = PgConnectOptions::clone(&db.connect_options()).database("shelter_none");
    config.database.url = Secret::new(elsewhere.to_url_lossy());

    let error = connect(&config.database).await.unwrap_err();
    let error = format!("{error:#}");
    assert!(error.contains("\"shelter_none\" does not exist"), "{error}");
}

#[sqlx::test(migrations = false)]
async fn serves_pulls_from_the_fallback_while_the_primary_is_down(db: PgPool) {
    let switch = Switch::to_primary(&db).await;
    let server = TestServer::start_with(with_fallback(switch.config(&db), &db)).await;
    let manifest = image_in(&server, REPO, 1).await;
    push(&server, REPO, "latest", &manifest).await;
    standby(&db).await;
    let url = |path: &str| format!("{}/v2/{REPO}/{path}", server.url);
    let put = |reference: &str| {
        let request = server.client().put(url(&format!("manifests/{reference}")));
        let request = request.header(CONTENT_TYPE, OCI_MANIFEST);
        request.body(manifest.clone()).send()
    };
    let in_use = async || {
        let metrics = server.metrics().await;
        sample(&metrics, "shelter_database_fallback_in_use")
    };
    let metrics = server.metrics().await;
    assert_eq!(in_use().await, Some(0.0));
    assert_eq!(sample(&metrics, "shelter_database_fallback_up"), Some(1.0));
    assert_eq!(
        sample(&metrics, "shelter_database_fallbacks_total"),
        Some(0.0)
    );

    switch.go_down();
    eventually("requests never went to the fallback", async || {
        in_use().await == Some(1.0)
    })
    .await;

    let response = server.client().get(url("manifests/latest")).send();
    let response = response.await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.bytes().await.unwrap(), manifest[..]);
    let image: serde_json::Value = serde_json::from_slice(&manifest).unwrap();
    let layer = image["layers"][0]["digest"].as_str().unwrap();
    let response = server.client().get(url(&format!("blobs/{layer}"))).send();
    let response = response.await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.bytes().await.unwrap(), content(1001, 500));
    let refused = failure(put("stable").await.unwrap()).await;
    let unavailable = (StatusCode::SERVICE_UNAVAILABLE, "UNAVAILABLE".to_owned());
    assert_eq!(refused, unavailable);
    let metrics = server.metrics().await;
    assert_eq!(sample(&metrics, "shelter_database_up"), Some(1.0));
    assert_eq!(sample(&metrics, "shelter_database_read_only"), Some(1.0));
    assert_eq!(sample(&metrics, "shelter_database_fallback_up"), Some(1.0));
    assert_eq!(
        sample(&metrics, "shelter_database_fallbacks_total"),
        Some(1.0)
    );

    switch.lead_to_primary();
    eventually("requests never went back to the primary", async || {
        in_use().await == Some(0.0)
    })
    .await;

    assert_eq!(put("stable").await.unwrap().status(), StatusCode::CREATED);
    let metrics = server.metrics().await;
    assert_eq!(sample(&metrics, "shelter_database_read_only"), Some(0.0));
    common::sweep(&db).await;
}

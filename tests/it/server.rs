use reqwest::StatusCode;
use sqlx::PgPool;

use crate::common::{TestServer, client};

#[sqlx::test(migrations = false)]
async fn answers_health_checks_until_it_is_stopped(db: PgPool) {
    let server = TestServer::start(&db).await;
    let healthz = format!("{}/healthz", server.url);

    let response = client().get(&healthz).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.text().await.unwrap(), "ok");

    server.stop().await;
    assert!(client().get(&healthz).send().await.is_err());
}

#[sqlx::test(migrations = false)]
async fn answers_an_unknown_path_with_404(db: PgPool) {
    let server = TestServer::start(&db).await;

    let response = client()
        .get(format!("{}/nothing-here", server.url))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

use reqwest::StatusCode;

use crate::common::{TestServer, client};

#[tokio::test]
async fn answers_health_checks_until_it_is_stopped() {
    let server = TestServer::start().await;
    let healthz = format!("{}/healthz", server.url);

    let response = client().get(&healthz).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.text().await.unwrap(), "ok");

    server.stop().await;
    assert!(client().get(&healthz).send().await.is_err());
}

#[tokio::test]
async fn answers_an_unknown_path_with_404() {
    let server = TestServer::start().await;

    let response = client()
        .get(format!("{}/nothing-here", server.url))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

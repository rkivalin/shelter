//! The web UI: which paths it has, and what it answers with whether or not
//! it was built.

use reqwest::StatusCode;
use reqwest::header::{ALLOW, CONTENT_SECURITY_POLICY, CONTENT_TYPE, X_CONTENT_TYPE_OPTIONS};
use serde_json::Value;
use sqlx::PgPool;

use crate::common::{TestServer, client};

#[sqlx::test(migrations = false)]
async fn has_every_path_that_no_api_takes(db: PgPool) {
    let server = TestServer::start(&db).await;
    let get = async |path: &str| {
        let response = client().get(format!("{}{path}", server.url)).send().await;
        let response = response.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        (status, headers, response.text().await.unwrap())
    };

    let (status, headers, page) = get("/").await;
    assert_eq!(headers[CONTENT_SECURITY_POLICY], "frame-ancestors 'none'");
    assert_eq!(headers[X_CONTENT_TYPE_OPTIONS], "nosniff");
    for path in [
        "/repositories/library/app",
        "/repositories/library/app/-/manifests/latest",
        "/sign-in",
        "/nothing-here",
        "/v2x",
        "/apis",
        "/token/more",
    ] {
        let (other_status, other_headers, other_page) = get(path).await;
        assert_eq!(
            (other_status, &other_headers[CONTENT_TYPE], &other_page),
            (status, &headers[CONTENT_TYPE], &page),
            "{path}"
        );
    }

    let (status, _, _) = get("/_app/immutable/entry/nothing.js").await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let response = client().post(&server.url).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(response.headers()[ALLOW], "GET, HEAD");
}

#[sqlx::test(migrations = false)]
async fn leaves_the_apis_their_paths(db: PgPool) {
    let server = TestServer::start(&db).await;
    let get = async |path: &str| {
        let response = client().get(format!("{}{path}", server.url)).send().await;
        response.unwrap()
    };

    for path in ["/api/v1/nothing", "/api/nothing", "/auth/nothing"] {
        let response = get(path).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
        let text = response.text().await.unwrap();
        let body: Value = serde_json::from_str(&text).unwrap_or_else(|_| panic!("{path}: {text}"));
        assert_eq!(body["error"], "no such endpoint", "{path}");
    }
    for path in ["/v2", "/v2/", "/v2/nothing"] {
        let response = get(path).await;
        assert!(
            response
                .headers()
                .contains_key("docker-distribution-api-version"),
            "{path}"
        );
    }
    let response = get("/token").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(get("/healthz").await.text().await.unwrap(), "ok");
}

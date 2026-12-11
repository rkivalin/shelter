use reqwest::{Method, Response, StatusCode};
use serde_json::Value;
use shelter::name::RepoName;
use sqlx::PgPool;

use crate::common::{TestServer, dev_config};

async fn request(server: &TestServer, method: Method, path: &str) -> Response {
    let response = server
        .client()
        .request(method, format!("{}{path}", server.url))
        .send()
        .await
        .unwrap();
    assert_eq!(
        response.headers()["docker-distribution-api-version"],
        "registry/2.0",
        "{path}"
    );
    response
}

/// The status of the answer to a `GET` and the code of the error in it.
async fn failure(server: &TestServer, path: &str) -> (StatusCode, String) {
    let response = request(server, Method::GET, path).await;
    let status = response.status();
    assert_eq!(response.headers()["content-type"], "application/json");
    let body: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    let errors = body["errors"].as_array().unwrap();
    assert_eq!(errors.len(), 1, "{path}");
    assert!(errors[0]["message"].is_string(), "{path}");
    (status, errors[0]["code"].as_str().unwrap().to_owned())
}

#[sqlx::test(migrations = false)]
async fn tells_a_client_that_it_is_a_registry(db: PgPool) {
    let server = TestServer::start(&db).await;

    for path in ["/v2/", "/v2"] {
        let response = request(&server, Method::GET, path).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["content-type"], "application/json");
        assert_eq!(response.text().await.unwrap(), "{}");
    }

    let response = request(&server, Method::HEAD, "/v2/").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.text().await.unwrap(), "");
}

#[sqlx::test(migrations = false)]
async fn answers_a_malformed_request_with_an_error_of_the_spec(db: PgPool) {
    let server = TestServer::start(&db).await;

    for (path, status, code) in [
        (
            "/v2/Library/app/tags/list",
            StatusCode::BAD_REQUEST,
            "NAME_INVALID",
        ),
        (
            "/v2/library/app/blobs/sha256:0123",
            StatusCode::BAD_REQUEST,
            "DIGEST_INVALID",
        ),
        (
            "/v2/library/app/referrers/sha256:0123",
            StatusCode::BAD_REQUEST,
            "DIGEST_INVALID",
        ),
        (
            "/v2/library/app/manifests/sha256:0123",
            StatusCode::BAD_REQUEST,
            "DIGEST_INVALID",
        ),
        (
            "/v2/library/app/manifests/-latest",
            StatusCode::BAD_REQUEST,
            "MANIFEST_INVALID",
        ),
        ("/v2/library/app", StatusCode::NOT_FOUND, "UNSUPPORTED"),
    ] {
        assert_eq!(
            failure(&server, path).await,
            (status, code.to_owned()),
            "{path}"
        );
    }

    let response = request(&server, Method::HEAD, "/v2/Library/app/tags/list").await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(response.text().await.unwrap(), "");
}

#[sqlx::test(migrations = false)]
async fn names_the_methods_of_an_endpoint_that_does_not_take_the_one_sent(db: PgPool) {
    let server = TestServer::start(&db).await;

    for (method, path, allow) in [
        (Method::DELETE, "/v2/", "GET, HEAD"),
        (Method::POST, "/v2/library/app/tags/list", "GET, HEAD"),
        (
            Method::POST,
            "/v2/library/app/manifests/latest",
            "GET, HEAD, PUT, DELETE",
        ),
        (Method::GET, "/v2/library/app/blobs/uploads/", "POST"),
    ] {
        let response = request(&server, method, path).await;
        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED, "{path}");
        assert_eq!(response.headers()["allow"], allow, "{path}");
        let body: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
        assert_eq!(body["errors"][0]["code"], "UNSUPPORTED", "{path}");
    }
}

#[sqlx::test(migrations = false)]
async fn fits_a_repository_name_to_the_external_url(db: PgPool) {
    let server = TestServer::start(&db).await;
    let longest = "a".repeat(RepoName::max_len(&dev_config(&db).external_url));

    assert_eq!(
        failure(&server, &format!("/v2/{longest}/tags/list")).await,
        (StatusCode::NOT_FOUND, "NAME_UNKNOWN".to_owned())
    );
    assert_eq!(
        failure(&server, &format!("/v2/{longest}a/tags/list")).await,
        (StatusCode::BAD_REQUEST, "NAME_INVALID".to_owned())
    );
}

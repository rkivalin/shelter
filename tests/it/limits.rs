//! The limits on failed credential checks and on anonymous requests, and
//! the source address that they count by.

use reqwest::header::{RETRY_AFTER, WWW_AUTHENTICATE};
use reqwest::{RequestBuilder, Response, StatusCode};
use serde_json::{Value, json};
use shelter::access::limits::{NAME_FAILURES, SOURCE_FAILURES};
use shelter::access::tokens::AccessToken;
use shelter::config::Config;
use sqlx::PgPool;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::common::{ADMIN, TestServer, client, dev_config, failure, robot, token};

const PASSWORD: &str = "dev-admin-password";

const FORWARDED_FOR: &str = "x-forwarded-for";

/// A server that takes this machine for a proxy.
async fn behind_a_proxy(db: &PgPool, configure: impl FnOnce(&mut Config)) -> TestServer {
    let mut config = dev_config(db);
    config.trusted_proxies = vec!["127.0.0.0/8".parse().unwrap()];
    configure(&mut config);
    TestServer::start_with(config).await
}

/// A request for a token without credentials.
fn anonymously(server: &TestServer) -> RequestBuilder {
    client().get(format!("{}/token", server.url))
}

/// A request for a token as `user` with `password`.
fn login(server: &TestServer, user: &str, password: &str) -> RequestBuilder {
    anonymously(server).basic_auth(user, Some(password))
}

/// An access token that the registry doesn't have.
fn unknown_token() -> String {
    AccessToken::generate().unwrap().expose().to_owned()
}

/// The token that `response`, an answer of the token service, carries.
async fn bearer(response: Response) -> String {
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    body["token"].as_str().unwrap().to_owned()
}

/// Checks that `response` refuses its request for a limit, and names a
/// time to wait that is within the minute a limit lasts.
async fn limited(response: Response) {
    let wait = response.headers()[RETRY_AFTER].to_str().unwrap();
    let wait: u64 = wait.parse().unwrap();
    assert!((1..=60).contains(&wait), "{wait}");
    assert!(response.headers().get(WWW_AUTHENTICATE).is_none());
    assert_eq!(
        failure(response).await,
        (StatusCode::TOO_MANY_REQUESTS, "TOOMANYREQUESTS".to_owned())
    );
}

fn unauthorized() -> (StatusCode, String) {
    (StatusCode::UNAUTHORIZED, "UNAUTHORIZED".to_owned())
}

#[sqlx::test(migrations = false)]
async fn refuses_a_source_that_has_sent_too_many_bad_credentials(db: PgPool) {
    let server = TestServer::start(&db).await;
    let ci = robot(&db, "ci", false).await;
    let token = token(&db, &ci, None).await;
    let whoami = format!("{}/api/v1/principals/self", server.url);

    for attempt in 0..SOURCE_FAILURES {
        let response = login(&server, "ci", token.expose()).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{attempt}");
        let response = match attempt % 2 {
            0 => login(&server, "ci", &unknown_token()).send().await.unwrap(),
            _ => {
                let request = client().get(&whoami).bearer_auth(unknown_token());
                let response = request.send().await.unwrap();
                assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
                continue;
            }
        };
        assert_eq!(failure(response).await, unauthorized(), "{attempt}");
    }

    limited(login(&server, "ci", token.expose()).send().await.unwrap()).await;
    limited(login(&server, ADMIN, PASSWORD).send().await.unwrap()).await;
    let form = format!("grant_type=refresh_token&refresh_token={}", token.expose());
    let request = client().post(format!("{}/token", server.url)).body(form);
    limited(request.send().await.unwrap()).await;

    let request = login(&server, "ci", token.expose()).header(FORWARDED_FOR, "203.0.113.9");
    limited(request.send().await.unwrap()).await;

    let request = client().get(&whoami).bearer_auth(token.expose());
    let response = request.send().await.unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    let wait: u64 = response.headers()[RETRY_AFTER]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..=60).contains(&wait), "{wait}");
    let body: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    assert_eq!(
        body,
        json!({"error": "too many failed logins from this address: try again later"})
    );

    let response = anonymously(&server).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let response = login(&server, "ci", "not a token").send().await.unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[sqlx::test(migrations = false)]
async fn does_not_count_what_is_no_credential_check(db: PgPool) {
    let server = TestServer::start(&db).await;
    for _ in 0..=SOURCE_FAILURES {
        let response = client().get(format!("{}/v2/", server.url)).send().await;
        assert_eq!(failure(response.unwrap()).await, unauthorized());
        let request = client()
            .get(format!("{}/v2/", server.url))
            .bearer_auth("e30.e30.e30");
        assert_eq!(failure(request.send().await.unwrap()).await, unauthorized());
        let request = anonymously(&server).header("authorization", "Basic !");
        assert_eq!(failure(request.send().await.unwrap()).await, unauthorized());
        let response = login(&server, ADMIN, PASSWORD).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }
}

#[sqlx::test(migrations = false)]
async fn counts_by_the_source_that_a_proxy_names(db: PgPool) {
    let server = behind_a_proxy(&db, |_| {}).await;
    let from = |source: &str| login(&server, "ci", &unknown_token()).header(FORWARDED_FOR, source);
    for _ in 0..SOURCE_FAILURES {
        let response = from("192.0.2.66, 203.0.113.9").send().await.unwrap();
        assert_eq!(failure(response).await, unauthorized());
    }
    limited(from("203.0.113.9").send().await.unwrap()).await;
    limited(
        from("198.51.100.1, 203.0.113.9, 127.0.0.1")
            .send()
            .await
            .unwrap(),
    )
    .await;

    for source in ["203.0.113.10", "203.0.113.9, 198.51.100.1", "2001:db8::9"] {
        let response = from(source).send().await.unwrap();
        assert_eq!(failure(response).await, unauthorized(), "{source}");
    }
    let response = login(&server, "ci", &unknown_token()).send().await.unwrap();
    assert_eq!(failure(response).await, unauthorized());
}

#[sqlx::test(migrations = false)]
async fn refuses_the_passwords_of_a_name_that_too_many_have_failed_for(db: PgPool) {
    let server = behind_a_proxy(&db, |_| {}).await;
    let ci = robot(&db, "ci", false).await;
    let token = token(&db, &ci, None).await;
    let from = |user: &str, password: &str, source: u32| {
        login(&server, user, password).header(FORWARDED_FOR, format!("203.0.113.{source}"))
    };

    for source in 0..NAME_FAILURES {
        let response = from("ci", "wrong", source).send().await.unwrap();
        assert_eq!(failure(response).await, unauthorized(), "{source}");
    }
    limited(from("ci", "wrong", 101).send().await.unwrap()).await;

    let response = from("ci", token.expose(), 102).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let response = from("ci", &unknown_token(), 103).send().await.unwrap();
    assert_eq!(failure(response).await, unauthorized());
    let response = from(ADMIN, PASSWORD, 104).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

#[sqlx::test(migrations = false)]
async fn refuses_the_right_password_of_a_name_at_its_limit(db: PgPool) {
    let server = behind_a_proxy(&db, |_| {}).await;
    let from = |password: &str, source: u32| {
        login(&server, ADMIN, password).header(FORWARDED_FOR, format!("203.0.113.{source}"))
    };
    let response = from(PASSWORD, 200).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let attempts = (0..NAME_FAILURES).map(|source| from("wrong", source).send());
    for response in futures_util::future::join_all(attempts).await {
        assert_eq!(failure(response.unwrap()).await, unauthorized());
    }
    limited(from(PASSWORD, 200).send().await.unwrap()).await;
}

#[sqlx::test(migrations = false)]
async fn limits_the_anonymous_requests_of_a_source(db: PgPool) {
    let server = behind_a_proxy(&db, |config| config.anonymous_requests_per_minute = 4).await;
    let from = |request: RequestBuilder, source: &str| request.header(FORWARDED_FOR, source);
    let ping = || client().get(format!("{}/v2/", server.url));

    let token = bearer(
        from(anonymously(&server), "203.0.113.9")
            .send()
            .await
            .unwrap(),
    )
    .await;
    for _ in 0..3 {
        let request = from(ping().bearer_auth(&token), "203.0.113.9");
        assert_eq!(request.send().await.unwrap().status(), StatusCode::OK);
    }
    limited(
        from(ping().bearer_auth(&token), "203.0.113.9")
            .send()
            .await
            .unwrap(),
    )
    .await;
    limited(
        from(anonymously(&server), "203.0.113.9")
            .send()
            .await
            .unwrap(),
    )
    .await;

    let response = from(ping(), "203.0.113.9").send().await.unwrap();
    assert_eq!(failure(response).await, unauthorized());
    let request = from(login(&server, ADMIN, PASSWORD), "203.0.113.9");
    let own = bearer(request.send().await.unwrap()).await;
    let request = from(ping().bearer_auth(&own), "203.0.113.9");
    assert_eq!(request.send().await.unwrap().status(), StatusCode::OK);

    let request = from(ping().bearer_auth(&token), "203.0.113.10");
    assert_eq!(request.send().await.unwrap().status(), StatusCode::OK);
    let response = from(anonymously(&server), "2001:db8::9")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

/// The status line of the answer to a request for a token without
/// credentials, on a connection that begins with `header`.
async fn status_after(server: &TestServer, header: &[u8]) -> String {
    let address = server.url.strip_prefix("http://").unwrap();
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream.write_all(header).await.unwrap();
    let request = "GET /token HTTP/1.1\r\nHost: registry.example.com\r\nConnection: close\r\n\r\n";
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    response.lines().next().unwrap_or_default().to_owned()
}

#[sqlx::test(migrations = false)]
async fn counts_by_the_source_of_a_proxy_protocol_header(db: PgPool) {
    let configure = |config: &mut Config| {
        config.proxy_protocol = true;
        config.anonymous_requests_per_minute = 1;
    };
    let server = behind_a_proxy(&db, configure).await;
    let first = b"PROXY TCP4 203.0.113.9 192.0.2.1 54321 443\r\n";
    let second = b"PROXY TCP6 2001:db8::9 2001:db8::1 54321 443\r\n";

    assert_eq!(status_after(&server, first).await, "HTTP/1.1 200 OK");
    assert_eq!(
        status_after(&server, first).await,
        "HTTP/1.1 429 Too Many Requests"
    );
    assert_eq!(status_after(&server, second).await, "HTTP/1.1 200 OK");
    assert_eq!(status_after(&server, b"").await, "");
}

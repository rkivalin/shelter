//! What `/v2/` asks of the bearer token of a request.

use std::time::SystemTime;

use reqwest::header::{AUTHORIZATION, CACHE_CONTROL, CONTENT_TYPE, WWW_AUTHENTICATE};
use reqwest::{Method, Response, StatusCode};
use serde_json::Value;
use shelter::access::bearer::Signer;
use shelter::config::Secret;
use sqlx::PgPool;

use crate::common::{
    ADMIN, OCI_MANIFEST, TestServer, blob, client, content, dev_config, failure, grant, image_in,
    namespace, push, push_blob, robot, sha256, sweep, token,
};

const DIGEST: &str = "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/// The start of every challenge: the token service of the dev
/// configuration, and the registry the token is for.
const REALM: &str = r#"Bearer realm="http://127.0.0.1:5000/token",service="127.0.0.1:5000""#;

/// Sends a request to `path` with `token` as its bearer token, or with none.
async fn send(server: &TestServer, method: Method, path: &str, token: Option<&str>) -> Response {
    let mut request = client().request(method, format!("{}{path}", server.url));
    if let Some(token) = token {
        request = request.header(AUTHORIZATION, format!("Bearer {token}"));
    }
    request.send().await.unwrap()
}

/// A token from the token service for `scope`, which may name several
/// resources, with Basic `credentials` or none.
async fn fetch(server: &TestServer, credentials: Option<(&str, &str)>, scope: &str) -> String {
    let query = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs([("service", "127.0.0.1:5000"), ("scope", scope)])
        .finish();
    let mut request = client().get(format!("{}/token?{query}", server.url));
    if let Some((user, password)) = credentials {
        request = request.basic_auth(user, Some(password));
    }
    let response = request.send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    body["token"].as_str().unwrap().to_owned()
}

/// A token as the managed global admin of the dev configuration.
async fn as_admin(server: &TestServer, scope: &str) -> String {
    fetch(server, Some((ADMIN, "dev-admin-password")), scope).await
}

/// The challenge of a `401` answer, which must have the error body of the
/// spec with `UNAUTHORIZED`.
async fn challenge(response: Response) -> String {
    let challenge = response.headers().get(WWW_AUTHENTICATE).cloned();
    assert_eq!(
        failure(response).await,
        (StatusCode::UNAUTHORIZED, "UNAUTHORIZED".to_owned())
    );
    challenge.unwrap().to_str().unwrap().to_owned()
}

/// The scope that `challenge` names.
fn scope_of(challenge: &str) -> &str {
    let scope = challenge.split_once(r#"scope=""#).unwrap().1;
    scope.split_once('"').unwrap().0
}

/// The actors of the events about repository `repo`, oldest first.
async fn actors(db: &PgPool, repo: &str) -> Vec<(String, Option<String>)> {
    let events = sqlx::query!(
        "SELECT kind, actor FROM events WHERE repo = $1 ORDER BY id",
        repo
    )
    .fetch_all(db)
    .await
    .unwrap();
    events
        .into_iter()
        .map(|event| (event.kind, event.actor))
        .collect()
}

#[sqlx::test(migrations = false)]
async fn challenges_a_request_without_a_token_with_the_scope_it_needs(db: PgPool) {
    let server = TestServer::start(&db).await;
    let upload = "/v2/library/app/blobs/uploads/0d6d4b6c-71a4-4e25-8d0c-6f3b5a3c1f0e";

    for (method, path, scope) in [
        (Method::GET, "/v2/", None),
        (Method::HEAD, "/v2/", None),
        (Method::GET, "/v2/_catalog", Some("registry:catalog:*")),
        (
            Method::GET,
            "/v2/library/app/manifests/latest",
            Some("repository:library/app:pull"),
        ),
        (
            Method::HEAD,
            "/v2/library/app/manifests/latest",
            Some("repository:library/app:pull"),
        ),
        (
            Method::PUT,
            "/v2/library/app/manifests/latest",
            Some("repository:library/app:pull,push"),
        ),
        (
            Method::DELETE,
            "/v2/library/app/manifests/latest",
            Some("repository:library/app:delete"),
        ),
        (
            Method::GET,
            &format!("/v2/library/app/blobs/{DIGEST}"),
            Some("repository:library/app:pull"),
        ),
        (
            Method::DELETE,
            &format!("/v2/library/app/blobs/{DIGEST}"),
            Some("repository:library/app:delete"),
        ),
        (
            Method::POST,
            "/v2/library/app/blobs/uploads/",
            Some("repository:library/app:pull,push"),
        ),
        (
            Method::POST,
            &format!("/v2/library/app/blobs/uploads/?mount={DIGEST}&from=library/base"),
            Some("repository:library/app:pull,push repository:library/base:pull"),
        ),
        (
            Method::PATCH,
            upload,
            Some("repository:library/app:pull,push"),
        ),
        (
            Method::PUT,
            upload,
            Some("repository:library/app:pull,push"),
        ),
        (
            Method::GET,
            upload,
            Some("repository:library/app:pull,push"),
        ),
        (
            Method::DELETE,
            upload,
            Some("repository:library/app:pull,push"),
        ),
        (
            Method::GET,
            "/v2/library/app/tags/list",
            Some("repository:library/app:pull"),
        ),
        (
            Method::GET,
            &format!("/v2/library/app/referrers/{DIGEST}"),
            Some("repository:library/app:pull"),
        ),
    ] {
        let response = send(&server, method.clone(), path, None).await;
        assert_eq!(
            response.status(),
            StatusCode::UNAUTHORIZED,
            "{method} {path}"
        );
        let expected = match scope {
            Some(scope) => format!(r#"{REALM},scope="{scope}""#),
            None => REALM.to_owned(),
        };
        let challenge = response.headers()[WWW_AUTHENTICATE].to_str().unwrap();
        assert_eq!(challenge, expected, "{method} {path}");
    }

    let repos = sqlx::query_scalar!("SELECT count(*) FROM repos")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(repos, Some(0));
}

#[sqlx::test(migrations = false)]
async fn refuses_a_malformed_request_before_it_looks_for_a_token(db: PgPool) {
    let server = TestServer::start(&db).await;

    for (method, path, status) in [
        (
            Method::GET,
            "/v2/Library/app/tags/list",
            StatusCode::BAD_REQUEST,
        ),
        (
            Method::GET,
            "/v2/library/app/manifests/-latest",
            StatusCode::BAD_REQUEST,
        ),
        (Method::GET, "/v2/library/app", StatusCode::NOT_FOUND),
        (
            Method::POST,
            "/v2/library/app/tags/list",
            StatusCode::METHOD_NOT_ALLOWED,
        ),
    ] {
        let response = send(&server, method.clone(), path, None).await;
        assert_eq!(response.status(), status, "{method} {path}");
        assert!(!response.headers().contains_key(WWW_AUTHENTICATE));
    }
}

#[sqlx::test(migrations = false)]
async fn takes_a_token_from_the_service_the_challenge_names(db: PgPool) {
    let server = TestServer::start(&db).await;
    let manifest = image_in(&server, "library/app", 1).await;
    let path = "/v2/library/app/manifests/latest";

    let refused = send(&server, Method::PUT, path, None).await;
    let challenged = challenge(refused).await;
    let token = as_admin(&server, scope_of(&challenged)).await;
    let response = client()
        .put(format!("{}{path}", server.url))
        .bearer_auth(&token)
        .header(CONTENT_TYPE, OCI_MANIFEST)
        .body(manifest.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);

    let response = send(&server, Method::GET, path, Some(&token)).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.bytes().await.unwrap(), manifest);

    let response = send(&server, Method::DELETE, path, Some(&token)).await;
    let challenged = challenge(response).await;
    assert_eq!(scope_of(&challenged), "repository:library/app:delete");
    assert!(challenged.ends_with(r#",error="insufficient_scope""#));
    let token = as_admin(&server, scope_of(&challenged)).await;
    let response = send(&server, Method::DELETE, path, Some(&token)).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);

    let response = send(&server, Method::GET, "/v2/", Some(&token)).await;
    assert_eq!(response.status(), StatusCode::OK);

    assert_eq!(
        actors(&db, "library/app").await,
        [
            ("tag.push".to_owned(), Some(ADMIN.to_owned())),
            ("tag.delete".to_owned(), Some(ADMIN.to_owned())),
        ]
    );
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn refuses_a_token_that_it_did_not_issue_or_that_has_expired(db: PgPool) {
    let server = TestServer::start(&db).await;
    let mut config = dev_config(&db);
    let path = "/v2/library/app/tags/list";
    let access = || {
        vec![shelter::access::bearer::Access {
            kind: "repository".to_owned(),
            name: "library/app".to_owned(),
            actions: vec!["pull".to_owned()],
        }]
    };

    config.auth.secret = Secret::new("another secret of at least 32 bytes");
    let forged = Signer::new(&config.auth, &config.external_url);
    let forged = forged
        .issue(Some(ADMIN), access(), SystemTime::now())
        .unwrap();
    let old = SystemTime::now() - std::time::Duration::from_secs(600);
    let expired = server.signer.issue(Some(ADMIN), access(), old).unwrap();

    for token in [forged.as_str(), expired.as_str(), "not a token"] {
        let response = send(&server, Method::GET, path, Some(token)).await;
        let challenge = challenge(response).await;
        assert_eq!(
            challenge,
            format!(r#"{REALM},scope="repository:library/app:pull",error="invalid_token""#)
        );
    }
}

#[sqlx::test(migrations = false)]
async fn allows_a_principal_what_its_grants_give_it(db: PgPool) {
    let server = TestServer::start(&db).await;
    let manifest = image_in(&server, "library/app", 1).await;
    push(&server, "library/app", "latest", &manifest).await;
    let root = sqlx::query_scalar!("SELECT id FROM namespaces WHERE prefix = ''")
        .fetch_one(&db)
        .await
        .unwrap();
    let reader = robot(&db, "reader", false).await;
    grant(&db, root, &reader, &["pull"]).await;
    let secret = token(&db, &reader, None).await;
    let credentials = Some(("reader", secret.expose()));

    let token = fetch(
        &server,
        credentials,
        "repository:library/app:pull,push,delete",
    )
    .await;
    let path = "/v2/library/app/manifests/latest";
    let response = send(&server, Method::GET, path, Some(&token)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let response = send(
        &server,
        Method::GET,
        "/v2/library/app/tags/list",
        Some(&token),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);

    let response = client()
        .put(format!("{}{path}", server.url))
        .bearer_auth(&token)
        .header(CONTENT_TYPE, OCI_MANIFEST)
        .body(manifest)
        .send()
        .await
        .unwrap();
    assert_eq!(
        scope_of(&challenge(response).await),
        "repository:library/app:pull,push"
    );
    let response = send(&server, Method::DELETE, path, Some(&token)).await;
    assert_eq!(
        challenge(response)
            .await
            .matches("insufficient_scope")
            .count(),
        1
    );

    let response = send(
        &server,
        Method::GET,
        "/v2/library/other/tags/list",
        Some(&token),
    )
    .await;
    assert_eq!(
        scope_of(&challenge(response).await),
        "repository:library/other:pull"
    );
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn lets_anyone_pull_from_a_public_namespace_and_nothing_else(db: PgPool) {
    let server = TestServer::start(&db).await;
    namespace(&db, "public/", "public").await;
    let data = content(1, 500);
    let digest = sha256(&data);
    push_blob(&server, "public/app", &digest, &data).await;
    let manifest = image_in(&server, "public/app", 2).await;
    push(&server, "public/app", "v1", &manifest).await;
    push_blob(&server, "library/app", &digest, &data).await;
    let manifest = image_in(&server, "library/app", 2).await;
    push(&server, "library/app", "v1", &manifest).await;

    let token = fetch(&server, None, "repository:public/app:pull,push").await;
    let response = send(
        &server,
        Method::GET,
        "/v2/public/app/manifests/v1",
        Some(&token),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let blob = format!("/v2/public/app/blobs/{digest}");
    let response = send(&server, Method::GET, &blob, Some(&token)).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[CACHE_CONTROL],
        "public, max-age=31536000, immutable"
    );
    assert_eq!(response.bytes().await.unwrap(), data);
    let response = send(
        &server,
        Method::POST,
        "/v2/public/app/blobs/uploads/",
        Some(&token),
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    let private = format!("/v2/library/app/blobs/{digest}");
    let response = server.client().get(format!("{}{private}", server.url));
    let response = response.send().await.unwrap();
    assert_eq!(
        response.headers()[CACHE_CONTROL],
        "private, max-age=31536000, immutable"
    );
    let token = fetch(&server, None, "repository:library/app:pull").await;
    for path in [
        "/v2/library/app/manifests/v1",
        "/v2/library/app/tags/list",
        "/v2/library/nothing/tags/list",
        &private,
    ] {
        let response = send(&server, Method::GET, path, Some(&token)).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{path}");
    }
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn mounts_only_from_a_repository_that_the_principal_may_pull_from(db: PgPool) {
    let server = TestServer::start(&db).await;
    let team = namespace(&db, "team/", "private").await;
    let source = blob(&server, "library/base", OCI_MANIFEST, 1).await;
    let digest = source["digest"].as_str().unwrap();
    let ci = robot(&db, "ci", false).await;
    grant(&db, team, &ci, &["push"]).await;
    let secret = token(&db, &ci, None).await;
    let credentials = Some(("ci", secret.expose()));
    let path = format!("/v2/team/app/blobs/uploads/?mount={digest}&from=library/base");

    let first = challenge(send(&server, Method::POST, &path, None).await).await;
    let token = fetch(&server, credentials, scope_of(&first)).await;
    let response = send(&server, Method::POST, &path, Some(&token)).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);

    let root = sqlx::query_scalar!("SELECT id FROM namespaces WHERE prefix = ''")
        .fetch_one(&db)
        .await
        .unwrap();
    grant(&db, root, &ci, &["pull"]).await;
    let response = send(&server, Method::POST, &path, Some(&token)).await;
    let challenged = challenge(response).await;
    assert_eq!(scope_of(&challenged), scope_of(&first));
    assert!(challenged.ends_with(r#",error="insufficient_scope""#));
    let token = fetch(&server, credentials, scope_of(&first)).await;
    let response = send(&server, Method::POST, &path, Some(&token)).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn takes_a_head_for_a_sign_of_use_only_from_a_pusher(db: PgPool) {
    let server = TestServer::start(&db).await;
    let data = content(1, 500);
    let digest = sha256(&data);
    push_blob(&server, "library/app", &digest, &data).await;
    sqlx::query!("UPDATE repo_blobs SET orphaned_at = now()")
        .execute(&db)
        .await
        .unwrap();
    let marked = async || {
        sqlx::query_scalar!(r#"SELECT orphaned_at IS NOT NULL AS "marked!" FROM repo_blobs"#)
            .fetch_one(&db)
            .await
            .unwrap()
    };
    let path = format!("/v2/library/app/blobs/{digest}");

    let token = as_admin(&server, "repository:library/app:pull").await;
    let response = send(&server, Method::HEAD, &path, Some(&token)).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(marked().await);

    let token = as_admin(&server, "repository:library/app:pull,push").await;
    let response = send(&server, Method::HEAD, &path, Some(&token)).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(!marked().await);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn lists_the_repositories_that_the_caller_may_pull_from(db: PgPool) {
    let server = TestServer::start(&db).await;
    let team = namespace(&db, "team/", "private").await;
    namespace(&db, "public/", "public").await;
    for repo in ["library/app", "public/app", "team/app"] {
        let manifest = image_in(&server, repo, 1).await;
        push(&server, repo, "v1", &manifest).await;
    }
    let mut credentials = Vec::new();
    for (name, perms) in [
        ("puller", &["pull"][..]),
        ("pusher", &["push"]),
        ("deleter", &["delete"]),
    ] {
        let principal = robot(&db, name, false).await;
        grant(&db, team, &principal, perms).await;
        credentials.push((name, token(&db, &principal, None).await));
    }

    let catalog = async |token: &str| {
        let response = send(&server, Method::GET, "/v2/_catalog", Some(token)).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
        body["repositories"].clone()
    };
    let scope = "registry:catalog:*";
    let anonymous = fetch(&server, None, scope).await;
    assert_eq!(catalog(&anonymous).await, serde_json::json!(["public/app"]));
    let admin = as_admin(&server, scope).await;
    assert_eq!(
        catalog(&admin).await,
        serde_json::json!(["library/app", "public/app", "team/app"])
    );
    let mut tokens = Vec::new();
    for (name, secret) in &credentials {
        tokens.push(fetch(&server, Some((name, secret.expose())), scope).await);
    }
    let expected = [
        serde_json::json!(["public/app", "team/app"]),
        serde_json::json!(["public/app", "team/app"]),
        serde_json::json!(["public/app"]),
    ];
    for (token, expected) in tokens.iter().zip(&expected) {
        assert_eq!(&catalog(token).await, expected);
    }

    sqlx::query!("UPDATE principals SET disabled = true WHERE name = 'puller'")
        .execute(&db)
        .await
        .unwrap();
    assert_eq!(catalog(&tokens[0]).await, serde_json::json!(["public/app"]));

    let token = fetch(&server, None, "repository:public/app:pull").await;
    let response = send(&server, Method::GET, "/v2/_catalog", Some(&token)).await;
    assert_eq!(scope_of(&challenge(response).await), "registry:catalog:*");
    sweep(&db).await;
}

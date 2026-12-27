//! What the JSON API shows of the history of the registry:
//! `/api/v1/events`.

use reqwest::header::{CACHE_CONTROL, CONTENT_TYPE, WWW_AUTHENTICATE};
use reqwest::{RequestBuilder, StatusCode};
use serde_json::{Value, json};
use shelter::access::Principal;
use shelter::access::tokens::AccessToken;
use sqlx::PgPool;

use crate::common::{
    ADMIN, TestServer, client, grant, image_in, manifest, namespace, push, robot, sweep, token,
};

const PASSWORD: &str = "dev-admin-password";

/// A request for the events, with `query`, without credentials.
fn anonymous(server: &TestServer, query: &str) -> RequestBuilder {
    client().get(format!("{}/api/v1/events{query}", server.url))
}

/// A request as the managed global admin of the dev configuration.
fn as_admin(server: &TestServer, query: &str) -> RequestBuilder {
    anonymous(server, query).basic_auth(ADMIN, Some(PASSWORD))
}

/// A request with `token` as its bearer token.
fn as_holder(server: &TestServer, token: &AccessToken, query: &str) -> RequestBuilder {
    anonymous(server, query).bearer_auth(token.expose())
}

/// The status and the JSON body of the response to `request`.
async fn send(request: RequestBuilder) -> (StatusCode, Value) {
    let response = request.send().await.unwrap();
    let status = response.status();
    assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
    let body: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    if !status.is_success() {
        assert!(body["error"].is_string(), "{status}: {body}");
    }
    (status, body)
}

/// The body of the response to `request`, which has to succeed.
async fn ok(request: RequestBuilder) -> Value {
    let (status, body) = send(request).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

/// The ids of the events of a page.
fn ids(page: &Value) -> Vec<i64> {
    let events = page["events"].as_array().unwrap().iter();
    events.map(|event| event["id"].as_i64().unwrap()).collect()
}

/// An event, as the table of events has it.
struct Row<'a> {
    actor: Option<&'a str>,
    kind: &'a str,
    repo: Option<&'a str>,
    tag: Option<&'a str>,
    detail: Value,
}

/// An event about repository `repo` by `actor`.
fn content<'a>(
    actor: Option<&'a str>,
    kind: &'a str,
    repo: &'a str,
    tag: Option<&'a str>,
) -> Row<'a> {
    Row {
        actor,
        kind,
        repo: Some(repo),
        tag,
        detail: json!({}),
    }
}

/// An administrative event by `actor`.
fn change<'a>(actor: &'a str, kind: &'a str, detail: Value) -> Row<'a> {
    Row {
        actor: Some(actor),
        kind,
        repo: None,
        tag: None,
        detail,
    }
}

/// Appends `row` to the history and returns its id.
async fn record(db: &PgPool, row: Row<'_>) -> i64 {
    let of_content = row.repo.is_some() && row.kind != "repository.delete";
    let digest = of_content.then(|| format!("sha256:{}", "a".repeat(64)));
    sqlx::query_scalar!(
        "INSERT INTO events (actor, kind, repo, tag, digest, detail)
         VALUES ($1, $2, $3, $4, $5, $6)
         RETURNING id",
        row.actor,
        row.kind,
        row.repo,
        row.tag,
        digest,
        row.detail
    )
    .fetch_one(db)
    .await
    .unwrap()
}

/// The ids of `rows` once they are appended, newest first, as a list of
/// events has them.
async fn record_all(db: &PgPool, rows: Vec<Row<'_>>) -> Vec<i64> {
    let mut ids = Vec::new();
    for row in rows {
        ids.push(record(db, row).await);
    }
    ids.reverse();
    ids
}

/// The ids of the events that the holder of `token` sees.
async fn seen_by(server: &TestServer, token: &AccessToken) -> Vec<i64> {
    ids(&ok(as_holder(server, token, "")).await)
}

/// `ids` without those at the indexes `left_out`, counted from the
/// oldest.
fn without(ids: &[i64], left_out: &[usize]) -> Vec<i64> {
    let oldest_first = ids.iter().rev().enumerate();
    let kept = oldest_first.filter(|(n, _)| !left_out.contains(n));
    let mut kept: Vec<i64> = kept.map(|(_, &id)| id).collect();
    kept.reverse();
    kept
}

/// A robot with an access token, granted `perms` in each of `grants`.
async fn holder(db: &PgPool, name: &str, grants: &[(i64, &[&str])]) -> (Principal, AccessToken) {
    let principal = robot(db, name, false).await;
    for &(namespace, perms) in grants {
        grant(db, namespace, &principal, perms).await;
    }
    let token = token(db, &principal, None).await;
    (principal, token)
}

#[sqlx::test(migrations = false)]
async fn shows_each_caller_what_concerns_what_it_may_see(db: PgPool) {
    let server = TestServer::start(&db).await;
    namespace(&db, "public/", "public").await;
    let team = namespace(&db, "team/", "private").await;
    namespace(&db, "team/secret/", "private").await;
    let other = namespace(&db, "other/", "private").await;
    namespace(&db, "tools", "public").await;
    let (ci, ci_token) = holder(&db, "ci", &[(team, &["push"]), (other, &["delete"])]).await;
    let (lead, lead_token) = holder(&db, "lead", &[(team, &["admin"])]).await;
    let (_, nobody_token) = holder(&db, "nobody", &[]).await;

    let all = record_all(
        &db,
        vec![
            content(Some("ci"), "tag.push", "public/app", Some("v1")),
            content(Some("ci"), "tag.push", "team/app", Some("v1")),
            content(Some("ci"), "tag.delete", "team/secret/app", Some("v1")),
            content(Some("ci"), "manifest.delete", "other/app", None),
            content(None, "blob.delete", "tools", None),
            content(None, "tag.push", "tools/app", Some("v1")),
            change(
                ADMIN,
                "namespace.create",
                json!({"namespace": "team/", "visibility": "private"}),
            ),
            change(
                ADMIN,
                "grant.set",
                json!({"namespace": "team/", "principal": "ci", "permissions": ["push"]}),
            ),
            change(
                "lead",
                "retention.set",
                json!({"namespace": "team/", "rules": {}}),
            ),
            change(
                ADMIN,
                "grant.set",
                json!({"namespace": "other/", "principal": "ci", "permissions": ["delete"]}),
            ),
            change(ADMIN, "namespace.delete", json!({"namespace": "gone/"})),
            change(
                ADMIN,
                "principal.create",
                json!({"principal": "ci", "kind": "robot", "admin": false}),
            ),
            change(
                ADMIN,
                "token.create",
                json!({"principal": "ci", "token": "deploy"}),
            ),
            change(
                ADMIN,
                "token.delete",
                json!({"principal": "lead", "token": "old"}),
            ),
            change(
                "lead",
                "principal.update",
                json!({"principal": "lead@old.example.com", "name": "lead"}),
            ),
            change(
                ADMIN,
                "principal.update",
                json!({"principal": "nobody", "disabled": false}),
            ),
            change(
                ADMIN,
                "principal.delete",
                json!({"principal": "former", "kind": "robot"}),
            ),
        ],
    )
    .await;

    assert_eq!(ids(&ok(as_admin(&server, "")).await), all);
    assert_eq!(
        seen_by(&server, &ci_token).await,
        without(&all, &[2, 3, 5, 6, 7, 8, 9, 10, 13, 14, 15, 16])
    );
    assert_eq!(
        seen_by(&server, &lead_token).await,
        without(&all, &[2, 3, 5, 9, 10, 11, 12, 15, 16])
    );
    assert_eq!(
        seen_by(&server, &nobody_token).await,
        without(&all, &[1, 2, 3, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 16])
    );

    let (status, body) = send(anonymous(&server, "")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");

    let page = ok(as_admin(&server, "")).await;
    let event = |n: usize| page["events"][all.len() - 1 - n].clone();
    let pushed = event(0);
    assert_eq!(pushed["id"], all[all.len() - 1]);
    assert_eq!(pushed["actor"], "ci");
    assert_eq!(pushed["kind"], "tag.push");
    assert_eq!(pushed["repository"], "public/app");
    assert_eq!(pushed["tag"], "v1");
    assert_eq!(pushed["digest"], format!("sha256:{}", "a".repeat(64)));
    assert_eq!(pushed["detail"], json!({}));
    assert_eq!(pushed["namespace_id"], Value::Null);
    assert_eq!(pushed["principal_id"], Value::Null);
    assert!(pushed["at"].as_str().unwrap().ends_with('Z'));
    assert_eq!(event(4)["actor"], Value::Null);
    assert_eq!(event(4)["tag"], Value::Null);
    let granted = event(7);
    assert_eq!(granted["repository"], Value::Null);
    assert_eq!(granted["digest"], Value::Null);
    assert_eq!(granted["detail"]["permissions"], json!(["push"]));
    assert_eq!(granted["namespace_id"], team);
    assert_eq!(granted["principal_id"], ci.id);
    assert_eq!(event(10)["namespace_id"], Value::Null);
    assert_eq!(event(14)["principal_id"], lead.id);
    assert_eq!(event(16)["principal_id"], Value::Null);
}

#[sqlx::test(migrations = false)]
async fn lists_a_push_and_a_change_made_through_the_apis(db: PgPool) {
    let server = TestServer::start(&db).await;
    let manifest = image_in(&server, "library/app", 1).await;
    let digest = push(&server, "library/app", "v1", &manifest).await;
    let response = client()
        .post(format!("{}/api/v1/namespaces", server.url))
        .basic_auth(ADMIN, Some(PASSWORD))
        .header(CONTENT_TYPE, "application/json")
        .body(json!({"prefix": "team/"}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let created: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();

    let page = ok(as_admin(&server, "")).await;
    let events = page["events"].as_array().unwrap();
    assert_eq!(events.len(), 2, "{page}");
    assert_eq!(events[0]["kind"], "namespace.create");
    assert_eq!(events[0]["actor"], ADMIN);
    assert_eq!(
        events[0]["detail"],
        json!({"namespace": "team/", "visibility": "private"})
    );
    assert_eq!(events[0]["namespace_id"], created["id"]);
    assert_eq!(events[1]["kind"], "tag.push");
    assert_eq!(events[1]["actor"], ADMIN);
    assert_eq!(events[1]["repository"], "library/app");
    assert_eq!(events[1]["tag"], "v1");
    assert_eq!(events[1]["digest"], digest);
    assert_eq!(page["next"], Value::Null);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn lists_the_delete_of_a_repository_for_who_may_pull_from_it(db: PgPool) {
    let server = TestServer::start(&db).await;
    let team = namespace(&db, "team/", "private").await;
    let (_, reader) = holder(&db, "reader", &[(team, &["pull"])]).await;
    let (_, cleaner) = holder(&db, "cleaner", &[(team, &["delete"])]).await;
    push(&server, "team/app", "v1", &manifest(1)).await;
    let response = client()
        .delete(format!("{}/api/v1/repositories/team/app", server.url))
        .bearer_auth(cleaner.expose())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    for query in ["", "?type=deletions", "?repository=team/app", "?search=app"] {
        let page = ok(as_holder(&server, &reader, query)).await;
        let event = &page["events"][0];
        assert_eq!(event["kind"], "repository.delete", "{query}: {page}");
        assert_eq!(event["repository"], "team/app");
        assert_eq!(event["actor"], "cleaner");
        assert_eq!(event["tag"], Value::Null);
        assert_eq!(event["digest"], Value::Null);
        assert_eq!(event["detail"], json!({"tags": 1, "manifests": 1}));
        assert_eq!(event["namespace_id"], Value::Null);
        assert_eq!(event["principal_id"], Value::Null);
        assert_eq!(ok(as_admin(&server, query)).await, page, "{query}");
    }
    for query in ["?type=retention", "?type=changes"] {
        let page = ok(as_holder(&server, &reader, query)).await;
        assert_eq!(page["events"], json!([]), "{query}");
    }
    assert_eq!(seen_by(&server, &cleaner).await, [] as [i64; 0]);
}

#[sqlx::test(migrations = false)]
async fn lists_the_events_of_a_repository_or_of_a_type(db: PgPool) {
    let server = TestServer::start(&db).await;
    let retention = json!({"by": "retention", "namespace": ""});
    let all = record_all(
        &db,
        vec![
            content(Some("ci"), "tag.push", "library/app", Some("v1")),
            content(Some("ci"), "tag.push", "library/app-2", Some("v1")),
            content(Some("ci"), "tag.delete", "library/app", Some("v1")),
            content(Some("ci"), "manifest.delete", "library/app", None),
            content(Some("ci"), "blob.delete", "library/app-2", None),
            Row {
                detail: retention.clone(),
                ..content(None, "tag.delete", "library/app", Some("v2"))
            },
            Row {
                detail: retention,
                ..content(None, "manifest.delete", "library/app-2", None)
            },
            content(None, "tag.push", "library/app", Some("v3")),
            change(
                ADMIN,
                "namespace.create",
                json!({"namespace": "team/", "visibility": "private"}),
            ),
            change(
                ADMIN,
                "principal.delete",
                json!({"principal": "former", "kind": "robot"}),
            ),
            Row {
                detail: json!({"tags": 1, "manifests": 1}),
                ..content(Some("ci"), "repository.delete", "library/app", None)
            },
        ],
    )
    .await;

    for (query, left_out) in [
        ("?repository=library/app", &[1, 4, 6, 8, 9][..]),
        ("?repository=library/app-2", &[0, 2, 3, 5, 7, 8, 9, 10]),
        (
            "?repository=library/other",
            &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
        ),
        ("?type=pushes", &[2, 3, 4, 5, 6, 8, 9, 10]),
        ("?type=deletions", &[0, 1, 5, 6, 7, 8, 9]),
        ("?type=retention", &[0, 1, 2, 3, 4, 7, 8, 9, 10]),
        ("?type=changes", &[0, 1, 2, 3, 4, 5, 6, 7, 10]),
        (
            "?type=deletions&repository=library/app",
            &[0, 1, 4, 5, 6, 7, 8, 9],
        ),
        (
            "?type=changes&repository=library/app",
            &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
        ),
        ("?search=", &[]),
        ("?search=library", &[8, 9]),
        ("?search=APP-", &[0, 2, 3, 5, 7, 8, 9, 10]),
        ("?search=y/app", &[8, 9]),
        ("?search=team", &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10]),
        ("?search=app*", &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10]),
        ("?search=app%25", &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10]),
        ("?search=a%00", &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10]),
        ("?search=app&type=pushes", &[2, 3, 4, 5, 6, 8, 9, 10]),
        (
            "?search=-2&type=retention",
            &[0, 1, 2, 3, 4, 5, 7, 8, 9, 10],
        ),
        (
            "?search=app&type=changes",
            &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
        ),
        ("?search=app&repository=library/app", &[1, 4, 6, 8, 9]),
        (
            "?search=-2&repository=library/app",
            &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
        ),
    ] {
        let page = ok(as_admin(&server, query)).await;
        assert_eq!(ids(&page), without(&all, left_out), "{query}");
        assert_eq!(page["next"], Value::Null, "{query}");
    }

    for query in [
        "?type=push",
        "?type=tag.push",
        "?repository=Library/App",
        "?repository=library/",
        "?after=x",
        "?after=-1",
        "?after=1.5",
        "?after=99999999999999999999",
        "?limit=0",
        "?limit=101",
        "?search=app*&type=push",
        "?search=app*&after=x",
    ] {
        let (status, body) = send(as_admin(&server, query)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}: {body}");
    }
}

#[sqlx::test(migrations = false)]
async fn lists_the_events_in_pages(db: PgPool) {
    let server = TestServer::start(&db).await;
    let all = record_all(
        &db,
        (0..5)
            .map(|_| content(Some("ci"), "tag.push", "library/app", Some("v1")))
            .collect(),
    )
    .await;

    let page = ok(as_admin(&server, "?limit=2")).await;
    assert_eq!(ids(&page), all[..2]);
    assert_eq!(page["next"], all[1].to_string());
    let page = ok(as_admin(&server, &format!("?limit=2&after={}", all[1]))).await;
    assert_eq!(ids(&page), all[2..4]);
    assert_eq!(page["next"], all[3].to_string());
    let page = ok(as_admin(&server, &format!("?limit=2&after={}", all[3]))).await;
    assert_eq!(ids(&page), all[4..]);
    assert_eq!(page["next"], Value::Null);
    let page = ok(as_admin(&server, &format!("?after={}", all[4]))).await;
    assert_eq!(page["events"], json!([]));
    assert_eq!(page["next"], Value::Null);
    let page = ok(as_admin(&server, "?limit=5")).await;
    assert_eq!(ids(&page), all);
    assert_eq!(page["next"], Value::Null);
}

#[sqlx::test(migrations = false)]
async fn finds_only_the_events_that_the_caller_may_see(db: PgPool) {
    let server = TestServer::start(&db).await;
    namespace(&db, "public/", "public").await;
    let team = namespace(&db, "team/", "private").await;
    let other = namespace(&db, "other/", "private").await;
    let (_, ci) = holder(&db, "ci", &[(team, &["pull"])]).await;
    let (_, lead) = holder(&db, "lead", &[(other, &["admin"])]).await;
    let (_, nobody) = holder(&db, "nobody", &[]).await;
    let all = record_all(
        &db,
        vec![
            content(Some("ci"), "tag.push", "public/app", Some("v1")),
            content(Some("ci"), "tag.push", "team/app", Some("v1")),
            content(Some("ci"), "tag.push", "other/app", Some("v1")),
            content(Some("ci"), "tag.push", "secret/app", Some("v1")),
            content(Some("ci"), "tag.push", "team/tool", Some("v1")),
            change(
                ADMIN,
                "namespace.create",
                json!({"namespace": "other/", "visibility": "private"}),
            ),
        ],
    )
    .await;

    let page = ok(as_admin(&server, "?search=app")).await;
    assert_eq!(ids(&page), without(&all, &[4, 5]));
    for (case, token, left_out) in [
        ("a grant", &ci, &[2, 3, 4, 5][..]),
        ("the admin of a namespace", &lead, &[1, 3, 4, 5]),
        ("no grant", &nobody, &[1, 2, 3, 4, 5]),
    ] {
        let page = ok(as_holder(&server, token, "?search=app")).await;
        assert_eq!(ids(&page), without(&all, left_out), "{case}");
    }
    for token in [&lead, &nobody] {
        let page = ok(as_holder(&server, token, "?search=team")).await;
        assert_eq!(page, json!({"events": [], "next": null}));
    }
    for query in ["?search=app", "?search=app*"] {
        let (status, _) = send(anonymous(&server, query)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{query}");
    }

    let page = ok(as_admin(&server, "?search=app&limit=3")).await;
    assert_eq!(ids(&page), without(&all, &[0, 4, 5]));
    let next = page["next"].as_str().unwrap();
    let page = ok(as_admin(&server, &format!("?search=app&after={next}"))).await;
    assert_eq!(ids(&page), without(&all, &[1, 2, 3, 4, 5]));
    assert_eq!(page["next"], Value::Null);
}

#[sqlx::test(migrations = false)]
async fn looks_through_a_bounded_part_of_the_history_for_a_page(db: PgPool) {
    let server = TestServer::start(&db).await;
    namespace(&db, "public/", "public").await;
    let (_, token) = holder(&db, "ci", &[]).await;
    let seen = record(
        &db,
        content(Some("ci"), "tag.push", "public/app", Some("v1")),
    )
    .await;
    let first_hidden = sqlx::query_scalar!(
        r#"INSERT INTO events (actor, kind, repo, tag)
           SELECT 'ci', 'tag.push', 'secret/app', 'v' || n FROM generate_series(1, 10000) AS n
           RETURNING id"#
    )
    .fetch_all(&db)
    .await
    .unwrap()
    .into_iter()
    .min()
    .unwrap();
    let last = record(
        &db,
        content(Some("ci"), "tag.push", "public/app", Some("v2")),
    )
    .await;

    let page = ok(as_holder(&server, &token, "")).await;
    assert_eq!(ids(&page), [last]);
    let next = page["next"].as_str().unwrap();
    assert_eq!(next, (first_hidden + 1).to_string());
    let page = ok(as_holder(&server, &token, &format!("?after={next}"))).await;
    assert_eq!(ids(&page), [seen]);
    assert_eq!(page["next"], Value::Null);

    let page = ok(as_holder(&server, &token, "?repository=public/app")).await;
    assert_eq!(ids(&page), [last, seen]);
    assert_eq!(page["next"], Value::Null);

    let page = ok(as_admin(&server, "?search=public")).await;
    assert_eq!(ids(&page), [last]);
    assert_eq!(page["next"], next);
    let page = ok(as_admin(&server, &format!("?search=public&after={next}"))).await;
    assert_eq!(ids(&page), [seen]);
    assert_eq!(page["next"], Value::Null);
    let page = ok(as_admin(&server, "?search=nothing")).await;
    assert_eq!(page["events"], json!([]));
    assert_eq!(page["next"], next);

    let page = ok(as_admin(&server, "?limit=100")).await;
    assert_eq!(page["events"].as_array().unwrap().len(), 100);

    let (status, _) = send(anonymous(&server, "")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let response = anonymous(&server, "").send().await.unwrap();
    assert_eq!(
        response.headers()[WWW_AUTHENTICATE],
        r#"Bearer realm="shelter""#
    );
}

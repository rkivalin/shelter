//! The description of a repository: who sets it through the JSON API, what
//! it may be, what the history says of a change and what it goes with.

use std::time::Duration;

use reqwest::header::{ALLOW, CACHE_CONTROL, CONTENT_TYPE, LOCATION};
use reqwest::{Method, RequestBuilder, StatusCode};
use serde_json::{Value, json};
use shelter::access::tokens::AccessToken;
use shelter::gc::{self, Collected};
use sqlx::PgPool;

use crate::common::{
    ADMIN, TestServer, client, grant, held_up, manifest, namespace, push, robot, token,
};

const REPO: &str = "library/app";
const PASSWORD: &str = "dev-admin-password";

/// A request to `path` under `/api/v1` without credentials.
fn anonymous(server: &TestServer, method: Method, path: &str) -> RequestBuilder {
    client().request(method, format!("{}/api/v1/{path}", server.url))
}

/// A request as the managed global admin of the dev configuration.
fn as_admin(server: &TestServer, method: Method, path: &str) -> RequestBuilder {
    anonymous(server, method, path).basic_auth(ADMIN, Some(PASSWORD))
}

/// A request that changes repository `repo` with the JSON text `body`,
/// without credentials.
fn patch(server: &TestServer, repo: &str, body: impl ToString) -> RequestBuilder {
    anonymous(server, Method::PATCH, &format!("repositories/{repo}"))
        .header(CONTENT_TYPE, "application/json")
        .body(body.to_string())
}

/// The status and the JSON body of the response to `request`.
async fn send(request: RequestBuilder) -> (StatusCode, Value) {
    let response = request.send().await.unwrap();
    let status = response.status();
    assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
    let body = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    (status, body)
}

/// The body of the response to `request`, which has to succeed.
async fn ok(request: RequestBuilder) -> Value {
    let (status, body) = send(request).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

/// Describes repository `repo` as the global admin, which has to succeed,
/// and returns the answer.
async fn describe(server: &TestServer, repo: &str, text: &str) -> Value {
    let request = patch(server, repo, json!({"description": text}));
    ok(request.basic_auth(ADMIN, Some(PASSWORD))).await
}

/// Repository `repo` as the API shows it.
async fn shown(server: &TestServer, repo: &str) -> Value {
    ok(as_admin(
        server,
        Method::GET,
        &format!("repositories/{repo}"),
    ))
    .await
}

/// The changes of the descriptions of repository `repo`, oldest first: the
/// actor and the detail of each.
async fn changes(db: &PgPool, repo: &str) -> Vec<(String, Value)> {
    let events = sqlx::query!(
        r#"SELECT actor AS "actor!", detail FROM events
           WHERE repo = $1 AND kind = 'repository.update' AND tag IS NULL AND digest IS NULL
           ORDER BY id"#,
        repo
    )
    .fetch_all(db)
    .await
    .unwrap();
    let events = events.into_iter();
    events.map(|event| (event.actor, event.detail)).collect()
}

fn change(actor: &str, text: &str) -> (String, Value) {
    (actor.to_owned(), json!({"description": text}))
}

fn refused(status: StatusCode, message: &str) -> (StatusCode, Value) {
    (status, json!({"error": message}))
}

/// Opens an upload session in repository `repo` and ends it, which leaves a
/// repository that has nothing.
async fn empty_repo(server: &TestServer, repo: &str) {
    let url = format!("{}/v2/{repo}/blobs/uploads/", server.url);
    let response = server.client().post(url).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let location = response.headers()[LOCATION].to_str().unwrap();
    let url = format!("{}{location}", server.url);
    let response = server.client().delete(url).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
}

#[sqlx::test(migrations = false)]
async fn sets_changes_and_removes_the_description_of_a_repository(db: PgPool) {
    let server = TestServer::start(&db).await;
    push(&server, REPO, "v1", &manifest(1)).await;
    push(&server, "library/other", "v1", &manifest(1)).await;
    let listed = async || {
        let list = ok(as_admin(&server, Method::GET, "repositories")).await;
        let list = list["repositories"].as_array().unwrap().clone();
        assert_eq!(list[1]["name"], "library/other");
        assert_eq!(list[1]["description"], "");
        list[0]["description"].clone()
    };
    let before = shown(&server, REPO).await;
    assert_eq!(before["description"], "");
    assert_eq!(listed().await, "");

    for text in ["The app.", "The app, by the team.\n\nAsk ops.", ""] {
        let answer = describe(&server, REPO, text).await;
        let mut expected = before.clone();
        expected["description"] = json!(text);
        assert_eq!(answer, expected, "nothing else of the repository changes");
        assert_eq!(shown(&server, REPO).await, expected);
        assert_eq!(listed().await, text);
        assert_eq!(describe(&server, REPO, text).await, expected);
    }
    assert_eq!(
        changes(&db, REPO).await,
        [
            change(ADMIN, "The app."),
            change(ADMIN, "The app, by the team.\n\nAsk ops."),
            change(ADMIN, ""),
        ],
        "a request that changes nothing records nothing"
    );
    assert_eq!(changes(&db, "library/other").await, []);
}

#[sqlx::test(migrations = false)]
async fn describes_a_repository_for_who_may_push_in_the_namespace(db: PgPool) {
    let server = TestServer::start(&db).await;
    let team = namespace(&db, "team/", "private").await;
    namespace(&db, "public/", "public").await;
    let mut tokens = Vec::new();
    for (name, perms) in [
        ("guest", &[][..]),
        ("reader", &["pull"]),
        ("cleaner", &["delete"]),
        ("ops", &["pull", "delete"]),
        ("ci", &["push"]),
        ("lead", &["admin"]),
    ] {
        let robot = robot(&db, name, false).await;
        if !perms.is_empty() {
            grant(&db, team, &robot, perms).await;
        }
        tokens.push(token(&db, &robot, None).await);
    }
    let root = robot(&db, "root", true).await;
    tokens.push(token(&db, &root, None).await);
    let [guest, reader, cleaner, ops, ci, lead, root]: [AccessToken; 7] =
        tokens.try_into().unwrap();
    for repo in ["team/app", "public/app"] {
        push(&server, repo, "v1", &manifest(1)).await;
    }

    let unknown = refused(StatusCode::NOT_FOUND, "no such repository");
    let forbidden = refused(
        StatusCode::FORBIDDEN,
        "only a principal with the permission to push in the namespace may do this",
    );
    let body = json!({"description": "Words."});
    for (repo, token, expected) in [
        ("team/app", &guest, &unknown),
        ("team/app", &cleaner, &unknown),
        ("team/app", &reader, &forbidden),
        ("team/app", &ops, &forbidden),
        ("public/app", &guest, &forbidden),
        ("public/app", &ci, &forbidden),
        ("team/none", &guest, &unknown),
        ("team/none", &reader, &unknown),
        ("team/none", &ci, &unknown),
        ("team/none", &root, &unknown),
        ("Team/App", &root, &unknown),
    ] {
        let request = patch(&server, repo, &body).bearer_auth(token.expose());
        assert_eq!(&send(request).await, expected, "{repo}");
    }
    for repo in ["team/app", "public/app", "team/none"] {
        let (status, _) = send(patch(&server, repo, &body)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{repo}");
    }
    for repo in ["team/app", "public/app"] {
        assert_eq!(shown(&server, repo).await["description"], "", "{repo}");
        assert_eq!(changes(&db, repo).await, [], "{repo}");
    }
    let repos = sqlx::query_scalar!("SELECT name FROM repos ORDER BY name");
    assert_eq!(
        repos.fetch_all(&db).await.unwrap(),
        ["public/app", "team/app"],
        "a description creates no repository"
    );

    let mut expected = Vec::new();
    for (name, token) in [("ci", &ci), ("lead", &lead), ("root", &root)] {
        let text = format!("As {name} says.");
        let body = json!({"description": text});
        let answer = ok(patch(&server, "team/app", body).bearer_auth(token.expose())).await;
        assert_eq!(answer["description"], text);
        let read = anonymous(&server, Method::GET, "repositories/team/app");
        assert_eq!(answer, ok(read.bearer_auth(token.expose())).await, "{name}");
        expected.push(change(name, &text));
    }
    assert_eq!(changes(&db, "team/app").await, expected);
}

#[sqlx::test(migrations = false)]
async fn takes_a_plain_text_of_a_limited_length(db: PgPool) {
    let server = TestServer::start(&db).await;
    push(&server, REPO, "v1", &manifest(1)).await;
    let longest = "é🦀".repeat(1000);
    let padded = format!(" \r\n{longest}\u{a0}\n");
    let broken = "\r\n".repeat(1998);
    for (text, kept) in [
        ("one\r\ntwo\rthree\n\r\nfour", "one\ntwo\nthree\n\nfour"),
        ("\r\n\t the app \n one \r\n", "the app \n one"),
        ("a\tb", "a\tb"),
        ("<b>&amp;</b> \u{202e}", "<b>&amp;</b> \u{202e}"),
        (&longest, &longest),
        ("short", "short"),
        (&padded, &longest),
        (&format!("a{broken}b"), &format!("a{}b", "\n".repeat(1998))),
        (" \r\n\t\u{3000}", ""),
    ] {
        let answer = describe(&server, REPO, text).await;
        assert_eq!(answer["description"], kept, "{text:?}");
        assert_eq!(shown(&server, REPO).await["description"], kept, "{text:?}");
    }

    describe(&server, REPO, "stays").await;
    let recorded = changes(&db, REPO).await;
    let too_long = json!({"description": format!("{longest}é")}).to_string();
    let control = "the description has a control character other than a line break or a tab";
    for (body, message) in [
        (&*too_long, "the description has more than 2000 characters"),
        (r#"{"description": "a\u0000b"}"#, control),
        (r#"{"description": "\u0000"}"#, control),
        (r#"{"description": "a\u001b[31mb"}"#, control),
        (r#"{"description": "\u000ba"}"#, control),
        (r#"{"description": "a\u007f"}"#, control),
        (r#"{"description": "a\u0085"}"#, control),
    ] {
        let request = patch(&server, REPO, body).basic_auth(ADMIN, Some(PASSWORD));
        let expected = refused(StatusCode::BAD_REQUEST, message);
        assert_eq!(send(request).await, expected, "{body}");
    }
    for body in [
        "",
        "{}",
        "[]",
        r#""text""#,
        r#"{"description": 1}"#,
        r#"{"description": null}"#,
        r#"{"description": ["a"]}"#,
        r#"{"description": "\ud800"}"#,
        r#"{"description": "a", "visibility": "public"}"#,
    ] {
        let request = patch(&server, REPO, body).basic_auth(ADMIN, Some(PASSWORD));
        let (status, answer) = send(request).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {answer}");
        assert!(answer["error"].is_string(), "{body}: {answer}");
    }
    assert_eq!(shown(&server, REPO).await["description"], "stays");
    assert_eq!(changes(&db, REPO).await, recorded);
}

#[sqlx::test(migrations = false)]
async fn changes_nothing_at_the_paths_of_what_a_repository_holds(db: PgPool) {
    let server = TestServer::start(&db).await;
    let digest = push(&server, REPO, "v1", &manifest(1)).await;
    for (path, allow) in [
        ("tags".to_owned(), "GET,HEAD"),
        ("manifests/v1".to_owned(), "GET,HEAD,DELETE"),
        (format!("manifests/{digest}"), "GET,HEAD,DELETE"),
        (format!("manifests/{digest}/config"), "GET,HEAD"),
    ] {
        let repo = format!("{REPO}/-/{path}");
        let described = patch(&server, &repo, json!({"description": "Words."}));
        let empty = anonymous(&server, Method::PATCH, &format!("repositories/{repo}"));
        for request in [described, empty] {
            let request = request.basic_auth(ADMIN, Some(PASSWORD));
            let response = request.send().await.unwrap();
            assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED, "{path}");
            assert_eq!(response.headers()[ALLOW], allow, "{path}");
        }
    }
    let response = as_admin(&server, Method::PUT, &format!("repositories/{REPO}"));
    let response = response.send().await.unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(response.headers()[ALLOW], "GET,HEAD,PATCH,DELETE");
    assert_eq!(shown(&server, REPO).await["description"], "");
}

#[sqlx::test(migrations = false)]
async fn lists_a_new_description_as_a_change_for_who_may_pull(db: PgPool) {
    let server = TestServer::start(&db).await;
    let team = namespace(&db, "team/", "private").await;
    let mut tokens = Vec::new();
    for (name, perms) in [
        ("ci", &["push"][..]),
        ("reader", &["pull"]),
        ("cleaner", &["delete"]),
    ] {
        let robot = robot(&db, name, false).await;
        grant(&db, team, &robot, perms).await;
        tokens.push(token(&db, &robot, None).await);
    }
    let [ci, reader, cleaner]: [AccessToken; 3] = tokens.try_into().unwrap();
    push(&server, "team/app", "v1", &manifest(1)).await;
    let body = json!({"description": "The app.\r\n"});
    ok(patch(&server, "team/app", body).bearer_auth(ci.expose())).await;

    let events = async |token: &AccessToken, query: &str| {
        let request = anonymous(&server, Method::GET, &format!("events{query}"));
        ok(request.bearer_auth(token.expose())).await["events"].clone()
    };
    for query in [
        "",
        "?type=changes",
        "?repository=team/app",
        "?search=APP",
        "?type=changes&repository=team/app",
        "?type=changes&search=app",
    ] {
        let seen = events(&reader, query).await;
        let event = &seen[0];
        assert_eq!(event["kind"], "repository.update", "{query}: {seen}");
        assert_eq!(event["repository"], "team/app");
        assert_eq!(event["actor"], "ci");
        assert_eq!(event["detail"], json!({"description": "The app."}));
        for member in ["tag", "digest", "namespace_id", "principal_id"] {
            assert_eq!(event[member], Value::Null, "{member}");
        }
        assert_eq!(events(&cleaner, query).await, json!([]), "{query}");
    }
    for query in [
        "?type=deletions",
        "?type=retention",
        "?type=changes&repository=team/other",
        "?type=changes&search=other",
    ] {
        assert_eq!(events(&reader, query).await, json!([]), "{query}");
    }
    let pushes = events(&reader, "?type=pushes").await;
    assert_eq!(pushes.as_array().unwrap().len(), 1, "{pushes}");
    assert_eq!(pushes[0]["kind"], "tag.push");
}

#[sqlx::test(migrations = false)]
async fn records_nothing_for_the_text_that_another_request_has_just_set(db: PgPool) {
    let server = TestServer::start(&db).await;
    push(&server, REPO, "v1", &manifest(1)).await;
    let mut tx = db.begin().await.unwrap();
    sqlx::query!("UPDATE repos SET description = 'The app.'")
        .execute(&mut *tx)
        .await
        .unwrap();
    let (answer, ()) = tokio::join!(describe(&server, REPO, "The app."), async {
        held_up(&db).await;
        tx.commit().await.unwrap();
    });
    assert_eq!(answer["description"], "The app.");
    assert_eq!(changes(&db, REPO).await, []);
}

#[sqlx::test(migrations = false)]
async fn forgets_the_description_with_its_repository(db: PgPool) {
    let server = TestServer::start(&db).await;
    push(&server, REPO, "v1", &manifest(1)).await;
    empty_repo(&server, "library/empty").await;
    for repo in [REPO, "library/empty"] {
        describe(&server, repo, "Words.").await;
    }

    let path = format!("repositories/{REPO}");
    ok(as_admin(&server, Method::DELETE, &path)).await;
    let collected = gc::collect(&db, Duration::ZERO).await.unwrap();
    let expected = Collected {
        repos: 1,
        ..Collected::default()
    };
    assert_eq!(collected, expected);

    for repo in [REPO, "library/empty"] {
        let path = format!("repositories/{repo}");
        let gone = refused(StatusCode::NOT_FOUND, "no such repository");
        assert_eq!(send(as_admin(&server, Method::GET, &path)).await, gone);
        push(&server, repo, "v1", &manifest(1)).await;
        assert_eq!(shown(&server, repo).await["description"], "", "{repo}");
    }
}

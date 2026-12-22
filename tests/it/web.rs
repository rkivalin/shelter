//! The JSON API under `/api/v1/`.

use reqwest::header::{ALLOW, CACHE_CONTROL, CONTENT_TYPE, COOKIE, LOCATION, WWW_AUTHENTICATE};
use reqwest::{Method, RequestBuilder, StatusCode};
use serde_json::{Value, json};
use shelter::access::Principal;
use shelter::access::tokens::AccessToken;
use sqlx::PgPool;

use crate::common::{
    ADMIN, TestServer, client, dev_config, grant, image_in, index, namespace, push, robot,
    root_namespace, sha256, sweep, token,
};

const PASSWORD: &str = "dev-admin-password";

/// A request to `path` under `/api/v1` without credentials.
fn request(server: &TestServer, method: Method, path: &str) -> RequestBuilder {
    client().request(method, format!("{}/api/v1{path}", server.url))
}

/// A request as the managed global admin of the dev configuration.
fn as_admin(server: &TestServer, method: Method, path: &str) -> RequestBuilder {
    request(server, method, path).basic_auth(ADMIN, Some(PASSWORD))
}

/// A request with `token` as its bearer token.
fn with(server: &TestServer, token: &AccessToken, method: Method, path: &str) -> RequestBuilder {
    request(server, method, path).bearer_auth(token.expose())
}

/// The status and the JSON body of the response to `request`, which may
/// have a JSON `body` of its own. A response without a body gives null.
async fn send(request: RequestBuilder, body: Option<Value>) -> (StatusCode, Value) {
    let request = match body {
        Some(body) => request
            .header(CONTENT_TYPE, "application/json")
            .body(body.to_string()),
        None => request,
    };
    let response = request.send().await.unwrap();
    let status = response.status();
    assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
    let body = response.bytes().await.unwrap();
    let body = match body.is_empty() {
        true => Value::Null,
        false => serde_json::from_slice(&body).unwrap(),
    };
    (status, body)
}

/// The status of the response to `request`. A response that says the
/// request failed has to carry a message.
async fn status(request: RequestBuilder, body: Option<Value>) -> StatusCode {
    let (status, body) = send(request, body).await;
    if status.is_client_error() || status.is_server_error() {
        assert!(body["error"].is_string(), "{status}: {body}");
    }
    status
}

/// The body of the response to `request`, which has to succeed with
/// `expected`.
async fn ok(request: RequestBuilder, body: Option<Value>, expected: StatusCode) -> Value {
    let (status, body) = send(request, body).await;
    assert_eq!(status, expected, "{body}");
    body
}

/// The administrative events, oldest first: the kind, the actor and the
/// detail of each.
async fn changes(db: &PgPool) -> Vec<(String, String, Value)> {
    let events = sqlx::query!(
        r#"SELECT kind, actor AS "actor!", detail FROM events
           WHERE repo IS NULL AND tag IS NULL AND digest IS NULL
           ORDER BY id"#
    )
    .fetch_all(db)
    .await
    .unwrap();
    let events = events.into_iter();
    events
        .map(|event| (event.kind, event.actor, event.detail))
        .collect()
}

fn change(kind: &str, actor: &str, detail: Value) -> (String, String, Value) {
    (kind.to_owned(), actor.to_owned(), detail)
}

/// The members of `list` named `key`, one for each entry.
fn column(list: &Value, key: &str) -> Vec<Value> {
    let entries = list.as_array().unwrap().iter();
    entries.map(|entry| entry[key].clone()).collect()
}

/// Creates a user, which the API can't.
async fn user(db: &PgPool, name: &str) -> Principal {
    let id = sqlx::query_scalar!(
        "INSERT INTO principals (kind, name, oidc_sub) VALUES ('user', $1, $1) RETURNING id",
        name
    )
    .fetch_one(db)
    .await
    .unwrap();
    Principal {
        id,
        name: name.to_owned(),
        admin: false,
    }
}

/// The actions on `repo` in a token that the token service issues to
/// `user` with `password`, or the status of its refusal.
async fn actions(
    server: &TestServer,
    user: &str,
    password: &str,
    repo: &str,
) -> Result<Vec<String>, StatusCode> {
    let url = format!(
        "{}/token?scope=repository:{repo}:pull,push,delete",
        server.url
    );
    let request = client().get(url).basic_auth(user, Some(password));
    let response = request.send().await.unwrap();
    if response.status() != StatusCode::OK {
        return Err(response.status());
    }
    let body: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    let token = body["token"].as_str().unwrap();
    let claims = server.signer.verify(token, std::time::SystemTime::now());
    let mut access = claims.unwrap().access.into_iter();
    Ok(access
        .next()
        .map(|access| access.actions)
        .unwrap_or_default())
}

#[sqlx::test(migrations = false)]
async fn refuses_a_request_without_credentials_it_takes(db: PgPool) {
    let server = TestServer::start(&db).await;
    let ci = robot(&db, "ci", true).await;
    let valid = token(&db, &ci, None).await;
    let expired = token(&db, &ci, Some("-1 second")).await;
    let off = robot(&db, "off", true).await;
    let disabled = token(&db, &off, None).await;
    sqlx::query!("UPDATE principals SET disabled = true WHERE name = 'off'")
        .execute(&db)
        .await
        .unwrap();
    let unknown = AccessToken::generate().unwrap();
    let path = "/principals/self";

    let response = request(&server, Method::GET, path).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        response.headers()[WWW_AUTHENTICATE],
        r#"Bearer realm="shelter""#
    );
    assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
    let body: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    assert!(body["error"].is_string());

    let registry_token = server.bearer("/v2/_catalog");
    let get = || request(&server, Method::GET, path);
    for (case, request) in [
        ("unknown token", get().bearer_auth(unknown.expose())),
        ("expired token", get().bearer_auth(expired.expose())),
        ("disabled principal", get().bearer_auth(disabled.expose())),
        ("registry token", get().bearer_auth(&registry_token)),
        ("password as token", get().bearer_auth(PASSWORD)),
        ("wrong password", get().basic_auth(ADMIN, Some("wrong"))),
        ("no password", get().basic_auth(ADMIN, None::<&str>)),
        (
            "token of another",
            get().basic_auth(ADMIN, Some(valid.expose())),
        ),
        (
            "expired token as password",
            get().basic_auth("ci", Some(expired.expose())),
        ),
        ("unknown scheme", get().header("Authorization", "Digest ci")),
    ] {
        let response = request.send().await.unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{case}");
        assert_eq!(
            response.headers()[WWW_AUTHENTICATE],
            r#"Bearer realm="shelter", error="invalid_token""#,
            "{case}"
        );
    }

    let post = request(&server, Method::POST, "/namespaces");
    assert_eq!(
        status(post, Some(json!({"prefix": "team/"}))).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(changes(&db).await, []);
}

#[sqlx::test(migrations = false)]
async fn takes_an_access_token_or_the_credentials_of_the_token_service(db: PgPool) {
    let server = TestServer::start(&db).await;
    let ci = robot(&db, "ci", false).await;
    let secret = token(&db, &ci, Some("1 hour")).await;
    let get = || request(&server, Method::GET, "/principals/self");

    let by_token = ok(get().bearer_auth(secret.expose()), None, StatusCode::OK).await;
    assert_eq!(by_token["id"], ci.id);
    assert_eq!(by_token["name"], "ci");
    assert_eq!(by_token["kind"], "robot");
    for flag in ["admin", "disabled", "managed"] {
        assert_eq!(by_token[flag], false, "{flag}");
    }
    let created_at = by_token["created_at"].as_str().unwrap();
    assert!(humantime::parse_rfc3339(created_at).is_ok(), "{created_at}");

    let basic = get().basic_auth("ci", Some(secret.expose()));
    assert_eq!(ok(basic, None, StatusCode::OK).await, by_token);

    let managed = ok(
        get().basic_auth(ADMIN, Some(PASSWORD)),
        None,
        StatusCode::OK,
    )
    .await;
    assert_eq!(managed["name"], ADMIN);
    assert_eq!(managed["admin"], true);
    assert_eq!(managed["managed"], true);
}

#[sqlx::test(migrations = false)]
async fn answers_what_it_does_not_take_with_an_error_in_json(db: PgPool) {
    let server = TestServer::start(&db).await;
    let get = |path| as_admin(&server, Method::GET, path);

    for path in [
        "",
        "/",
        "/nothing",
        "/namespaces/",
        "/namespaces/1/nothing",
        "/principals/self/tokens/1/nothing",
    ] {
        assert_eq!(
            status(get(path), None).await,
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
    let other_version = client().get(format!("{}/api/v2/namespaces", server.url));
    assert_eq!(status(other_version, None).await, StatusCode::NOT_FOUND);
    let anonymous = request(&server, Method::GET, "/nothing");
    assert_eq!(status(anonymous, None).await, StatusCode::NOT_FOUND);

    for path in [
        "/namespaces/root",
        "/namespaces/-1",
        "/namespaces/+1",
        "/namespaces/1.0",
        "/namespaces/99999999999999999999",
        "/namespaces/0",
        "/namespaces/self",
        "/principals/ci",
        "/principals/0",
        "/principals/0/tokens",
        "/namespaces/x/grants",
    ] {
        assert_eq!(
            status(get(path), None).await,
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }

    let response = as_admin(&server, Method::PUT, "/namespaces")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(response.headers()[ALLOW], "GET,HEAD,POST");
    let body: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    assert!(body["error"].is_string());

    let post = || as_admin(&server, Method::POST, "/namespaces");
    let no_type = post().body(r#"{"prefix": "team/"}"#);
    assert_eq!(
        status(no_type, None).await,
        StatusCode::UNSUPPORTED_MEDIA_TYPE
    );
    let json_type = || post().header(CONTENT_TYPE, "application/json");
    for body in [
        "",
        "{",
        "[]",
        "{}",
        r#"{"prefix": 1}"#,
        r#"{"prefix": "team/", "visibilty": "public"}"#,
        r#"{"prefix": "team/", "visibility": true}"#,
    ] {
        let request = json_type().body(body);
        assert_eq!(
            status(request, None).await,
            StatusCode::BAD_REQUEST,
            "{body}"
        );
    }
    let large = format!(r#"{{"prefix": "{}"}}"#, "a".repeat(3 * 1024 * 1024));
    assert_eq!(
        status(json_type().body(large), None).await,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    assert_eq!(changes(&db).await, []);
}

#[sqlx::test(migrations = false)]
async fn creates_changes_and_deletes_namespaces(db: PgPool) {
    let server = TestServer::start(&db).await;
    let root = root_namespace(&mut db.acquire().await.unwrap()).await;
    let post = |body| send(as_admin(&server, Method::POST, "/namespaces"), Some(body));

    let response = as_admin(&server, Method::POST, "/namespaces")
        .header(CONTENT_TYPE, "application/json")
        .body(r#"{"prefix": "team/"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let location = response.headers()[LOCATION].to_str().unwrap().to_owned();
    let team: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    let id = team["id"].as_i64().unwrap();
    assert_eq!(location, format!("/api/v1/namespaces/{id}"));
    assert_eq!(team["prefix"], "team/");
    assert_eq!(team["visibility"], "private");
    assert_eq!(
        team["permissions"],
        json!(["pull", "push", "delete", "admin"])
    );
    assert!(humantime::parse_rfc3339(team["created_at"].as_str().unwrap()).is_ok());

    let (created, tools) = post(json!({"prefix": "tools", "visibility": "public"})).await;
    assert_eq!(created, StatusCode::CREATED);
    assert_eq!(tools["visibility"], "public");

    assert_eq!(
        post(json!({"prefix": "team/"})).await.0,
        StatusCode::CONFLICT
    );
    let too_long = format!("{}/", "a".repeat(250));
    for prefix in ["Team/", "/", "team//", "team/*", " ", &too_long] {
        let (status, _) = post(json!({"prefix": prefix})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{prefix}");
    }
    let (code, _) = post(json!({"prefix": "other/", "visibility": "internal"})).await;
    assert_eq!(code, StatusCode::BAD_REQUEST);

    let path = format!("/namespaces/{id}");
    let read = ok(as_admin(&server, Method::GET, &path), None, StatusCode::OK).await;
    assert_eq!(read, team);
    let list = ok(
        as_admin(&server, Method::GET, "/namespaces"),
        None,
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        column(&list["namespaces"], "prefix"),
        ["", "team/", "tools"]
    );
    assert_eq!(list["namespaces"][1], team);

    let patch = |body| send(as_admin(&server, Method::PATCH, &path), Some(body));
    let (code, changed) = patch(json!({"visibility": "public"})).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(changed["visibility"], "public");
    assert_eq!(changed["id"], id);
    let (code, same) = patch(json!({"visibility": "public"})).await;
    assert_eq!((code, &same), (StatusCode::OK, &changed));
    for body in [
        json!({"visibility": "internal"}),
        json!({}),
        json!({"visibility": "private", "prefix": "other/"}),
    ] {
        assert_eq!(patch(body).await.0, StatusCode::BAD_REQUEST);
    }
    let read = ok(as_admin(&server, Method::GET, &path), None, StatusCode::OK).await;
    assert_eq!(read, changed);

    let delete = |id: i64| {
        let path = format!("/namespaces/{id}");
        status(as_admin(&server, Method::DELETE, &path), None)
    };
    assert_eq!(delete(id).await, StatusCode::NO_CONTENT);
    assert_eq!(delete(id).await, StatusCode::NOT_FOUND);
    assert_eq!(
        status(as_admin(&server, Method::GET, &path), None).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        status(
            as_admin(&server, Method::PATCH, &path),
            Some(json!({"visibility": "private"}))
        )
        .await,
        StatusCode::NOT_FOUND
    );

    let manifest = image_in(&server, "library/app", 1).await;
    push(&server, "library/app", "latest", &manifest).await;
    assert_eq!(delete(root).await, StatusCode::CONFLICT);
    assert_eq!(
        delete(tools["id"].as_i64().unwrap()).await,
        StatusCode::NO_CONTENT
    );

    assert_eq!(
        changes(&db).await,
        [
            change(
                "namespace.create",
                ADMIN,
                json!({"namespace": "team/", "visibility": "private"})
            ),
            change(
                "namespace.create",
                ADMIN,
                json!({"namespace": "tools", "visibility": "public"})
            ),
            change(
                "namespace.update",
                ADMIN,
                json!({"namespace": "team/", "visibility": "public"})
            ),
            change("namespace.delete", ADMIN, json!({"namespace": "team/"})),
            change("namespace.delete", ADMIN, json!({"namespace": "tools"})),
        ]
    );
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn puts_a_new_namespace_to_use_at_once(db: PgPool) {
    let server = TestServer::start(&db).await;
    let manifest = image_in(&server, "public/app", 1).await;
    push(&server, "public/app", "latest", &manifest).await;
    let anonymous = async |repo: &str| {
        let url = format!("{}/token?scope=repository:{repo}:pull", server.url);
        let response = client().get(url).send().await.unwrap();
        let body: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
        let token = body["token"].as_str().unwrap().to_owned();
        let claims = server.signer.verify(&token, std::time::SystemTime::now());
        claims.unwrap().access.len()
    };
    assert_eq!(anonymous("public/app").await, 0);

    let created = ok(
        as_admin(&server, Method::POST, "/namespaces"),
        Some(json!({"prefix": "public/", "visibility": "public"})),
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(anonymous("public/app").await, 1);
    assert_eq!(anonymous("library/app").await, 0);
    let moved = sqlx::query_scalar!("SELECT namespace_id FROM repos WHERE name = 'public/app'")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(created["id"], moved);

    let path = format!("/namespaces/{moved}");
    ok(
        as_admin(&server, Method::PATCH, &path),
        Some(json!({"visibility": "private"})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(anonymous("public/app").await, 0);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn shows_a_principal_the_namespaces_it_has_a_grant_in(db: PgPool) {
    let server = TestServer::start(&db).await;
    let root = root_namespace(&mut db.acquire().await.unwrap()).await;
    let team = namespace(&db, "team/", "public").await;
    let tools = namespace(&db, "tools", "private").await;
    let open = namespace(&db, "open/", "public").await;
    let ci = robot(&db, "ci", false).await;
    grant(&db, team, &ci, &["push"]).await;
    grant(&db, tools, &ci, &["admin"]).await;
    let secret = token(&db, &ci, None).await;
    let get = |path: String| with(&server, &secret, Method::GET, &path);

    let list = ok(get("/namespaces".to_owned()), None, StatusCode::OK).await;
    assert_eq!(column(&list["namespaces"], "prefix"), ["team/", "tools"]);
    assert_eq!(
        column(&list["namespaces"], "permissions"),
        [
            json!(["pull", "push"]),
            json!(["pull", "push", "delete", "admin"])
        ]
    );
    let read = ok(get(format!("/namespaces/{team}")), None, StatusCode::OK).await;
    assert_eq!(read, list["namespaces"][0]);
    for hidden in [root, open, 0] {
        let path = format!("/namespaces/{hidden}");
        assert_eq!(status(get(path.clone()), None).await, StatusCode::NOT_FOUND);
        let patch = with(&server, &secret, Method::PATCH, &path);
        assert_eq!(
            status(patch, Some(json!({"visibility": "private"}))).await,
            StatusCode::NOT_FOUND
        );
        let grants = get(format!("{path}/grants"));
        assert_eq!(status(grants, None).await, StatusCode::NOT_FOUND);
    }

    let patch = |id: i64| {
        let path = format!("/namespaces/{id}");
        let request = with(&server, &secret, Method::PATCH, &path);
        send(request, Some(json!({"visibility": "public"})))
    };
    assert_eq!(patch(team).await.0, StatusCode::FORBIDDEN);
    let (code, changed) = patch(tools).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(changed["visibility"], "public");

    let post = with(&server, &secret, Method::POST, "/namespaces");
    assert_eq!(
        status(post, Some(json!({"prefix": "mine/"}))).await,
        StatusCode::FORBIDDEN
    );
    for id in [tools, team, root, 0] {
        let delete = with(
            &server,
            &secret,
            Method::DELETE,
            &format!("/namespaces/{id}"),
        );
        assert_eq!(status(delete, None).await, StatusCode::FORBIDDEN);
    }
    assert_eq!(
        changes(&db).await,
        [change(
            "namespace.update",
            "ci",
            json!({"namespace": "tools", "visibility": "public"})
        )]
    );
}

#[sqlx::test(migrations = false)]
async fn counts_the_repositories_of_a_namespace_for_who_may_pull(db: PgPool) {
    let server = TestServer::start(&db).await;
    let team = namespace(&db, "team/", "private").await;
    namespace(&db, "team/sub/", "private").await;
    let open = namespace(&db, "open/", "public").await;
    let tools = namespace(&db, "tools", "private").await;
    let empty = namespace(&db, "empty/", "private").await;
    let manifest = index(&[]);
    for repo in ["team/app", "team/web", "team/sub/app", "open/app", "tools"] {
        push(&server, repo, "latest", &manifest).await;
    }

    let list = ok(
        as_admin(&server, Method::GET, "/namespaces"),
        None,
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        column(&list["namespaces"], "prefix"),
        ["", "empty/", "open/", "team/", "team/sub/", "tools"]
    );
    assert_eq!(
        column(&list["namespaces"], "repositories"),
        [0, 0, 1, 2, 1, 1]
    );

    let ci = robot(&db, "ci", false).await;
    grant(&db, team, &ci, &["push"]).await;
    grant(&db, open, &ci, &["delete"]).await;
    grant(&db, tools, &ci, &["delete"]).await;
    grant(&db, empty, &ci, &["admin"]).await;
    let secret = token(&db, &ci, None).await;
    let list = ok(
        with(&server, &secret, Method::GET, "/namespaces"),
        None,
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        column(&list["namespaces"], "prefix"),
        ["empty/", "open/", "team/", "tools"]
    );
    assert_eq!(
        column(&list["namespaces"], "repositories"),
        [json!(0), json!(1), json!(2), Value::Null]
    );
    for entry in list["namespaces"].as_array().unwrap() {
        let members = entry.as_object().unwrap();
        assert!(members.contains_key("repositories"), "{entry}");
        assert!(!members.contains_key("outer"), "{entry}");
        let path = format!("/namespaces/{}", entry["id"]);
        let read = with(&server, &secret, Method::GET, &path);
        assert_eq!(&ok(read, None, StatusCode::OK).await, entry);
    }

    let changed = ok(
        with(
            &server,
            &secret,
            Method::PATCH,
            &format!("/namespaces/{empty}"),
        ),
        Some(json!({"visibility": "public"})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(changed["repositories"], 0);
    assert_eq!(changed.get("outer"), None);
}

#[sqlx::test(migrations = false)]
async fn names_the_namespace_that_takes_the_repositories_of_a_deleted_one(db: PgPool) {
    let server = TestServer::serve(dev_config(&db)).await;
    let create = |prefix: &'static str| {
        let request = as_admin(&server, Method::POST, "/namespaces");
        ok(
            request,
            Some(json!({"prefix": prefix})),
            StatusCode::CREATED,
        )
    };
    let read = |id: Value| {
        let request = as_admin(&server, Method::GET, &format!("/namespaces/{id}"));
        ok(request, None, StatusCode::OK)
    };
    let delete = |id: Value| {
        let request = as_admin(&server, Method::DELETE, &format!("/namespaces/{id}"));
        status(request, None)
    };
    let named = |namespace: &Value| json!({"id": namespace["id"], "prefix": namespace["prefix"]});
    let namespace_of = async |repo: &str| {
        let id = sqlx::query_scalar!("SELECT namespace_id FROM repos WHERE name = $1", repo);
        json!(id.fetch_one(&db).await.unwrap())
    };

    let team = create("team/").await;
    assert_eq!(team["repositories"], 0);
    assert_eq!(team.get("outer"), Some(&Value::Null));
    let manifest = index(&[]);
    for repo in ["team/a/b/app", "team/a/b/web", "team/a/tool"] {
        push(&server, repo, "latest", &manifest).await;
    }
    assert_eq!(delete(team["id"].clone()).await, StatusCode::CONFLICT);

    let root = create("").await;
    assert_eq!(root["repositories"], 0);
    assert_eq!(root.get("outer"), Some(&Value::Null));
    assert_eq!(read(team["id"].clone()).await["outer"], named(&root));

    let deep = create("team/a/b/").await;
    assert_eq!(deep["repositories"], 2);
    assert_eq!(deep["outer"], named(&team));
    create("team/a").await;
    create("team/a/bc/").await;
    create("te/").await;
    let near = create("team/a/").await;
    assert_eq!(near["repositories"], 1);
    assert_eq!(near["outer"], named(&team));
    let exact = create("team/a/b/app").await;
    assert_eq!(exact["repositories"], 1);
    assert_eq!(exact["outer"], named(&deep));

    let list = ok(
        as_admin(&server, Method::GET, "/namespaces"),
        None,
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        column(&list["namespaces"], "prefix"),
        [
            "",
            "te/",
            "team/",
            "team/a",
            "team/a/",
            "team/a/b/",
            "team/a/b/app",
            "team/a/bc/",
        ]
    );
    assert_eq!(
        column(&list["namespaces"], "outer"),
        [
            Value::Null,
            named(&root),
            named(&root),
            named(&team),
            named(&team),
            named(&near),
            named(&deep),
            named(&near),
        ]
    );
    let patched = ok(
        as_admin(
            &server,
            Method::PATCH,
            &format!("/namespaces/{}", deep["id"]),
        ),
        Some(json!({"visibility": "public"})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(patched["outer"], named(&near));
    assert_eq!(patched["repositories"], 1);

    for (id, repo) in [
        (&exact["id"], "team/a/b/app"),
        (&deep["id"], "team/a/b/web"),
        (&near["id"], "team/a/tool"),
        (&team["id"], "team/a/tool"),
    ] {
        assert_eq!(&namespace_of(repo).await, id);
        let outer = read(id.clone()).await["outer"]["id"].clone();
        assert_eq!(delete(id.clone()).await, StatusCode::NO_CONTENT);
        assert_eq!(namespace_of(repo).await, outer, "{repo}");
    }

    let left = read(root["id"].clone()).await;
    assert_eq!(left["repositories"], 3);
    assert_eq!(left["outer"], Value::Null);
    assert_eq!(delete(root["id"].clone()).await, StatusCode::CONFLICT);
    assert_eq!(namespace_of("team/a/tool").await, root["id"]);
}

#[sqlx::test(migrations = false)]
async fn sets_and_deletes_the_grants_of_a_namespace(db: PgPool) {
    let server = TestServer::start(&db).await;
    let team = namespace(&db, "team/", "private").await;
    let ci = robot(&db, "ci", false).await;
    let secret = token(&db, &ci, None).await;
    let reader = user(&db, "reader@example.com").await;
    let grants = format!("/namespaces/{team}/grants");
    let of = |principal: i64| format!("{grants}/{principal}");
    let put = |principal: i64, permissions: Value| {
        let request = as_admin(&server, Method::PUT, &of(principal));
        send(request, Some(json!({"permissions": permissions})))
    };
    let pull = |user: &'static str| actions(&server, user, secret.expose(), "team/app");

    assert_eq!(pull("ci").await.unwrap(), [""; 0]);
    let (code, set) = put(ci.id, json!(["push"])).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(
        set,
        json!({
            "principal": {"id": ci.id, "name": "ci", "kind": "robot"},
            "permissions": ["push"],
        })
    );
    assert_eq!(pull("ci").await.unwrap(), ["pull", "push"]);

    let (code, set) = put(ci.id, json!(["delete", "pull", "delete"])).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(set["permissions"], json!(["pull", "delete"]));
    assert_eq!(pull("ci").await.unwrap(), ["pull", "delete"]);
    assert_eq!(
        put(ci.id, json!(["pull", "delete"])).await.0,
        StatusCode::OK
    );
    let (code, set) = put(ci.id, json!(["pull", "admin"])).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(set["permissions"], json!(["admin"]));
    assert_eq!(pull("ci").await.unwrap(), ["pull", "push", "delete"]);
    let (code, set) = put(ci.id, json!(["admin", "push", "delete", "pull"])).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(set["permissions"], json!(["admin"]));
    let (code, set) = put(ci.id, json!(["delete", "pull", "push"])).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(set["permissions"], json!(["push", "delete"]));
    assert_eq!(put(reader.id, json!(["pull"])).await.0, StatusCode::OK);

    let list = ok(
        as_admin(&server, Method::GET, &grants),
        None,
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        list,
        json!({"grants": [
            {
                "principal": {"id": ci.id, "name": "ci", "kind": "robot"},
                "permissions": ["push", "delete"],
            },
            {
                "principal": {"id": reader.id, "name": "reader@example.com", "kind": "user"},
                "permissions": ["pull"],
            },
        ]})
    );

    for permissions in [
        json!([]),
        json!(["read"]),
        json!(["pull", "*"]),
        json!("pull"),
    ] {
        let (status, _) = put(ci.id, permissions.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{permissions}");
    }
    assert_eq!(put(0, json!(["pull"])).await.0, StatusCode::NOT_FOUND);
    let nowhere = as_admin(
        &server,
        Method::PUT,
        &format!("/namespaces/0/grants/{}", ci.id),
    );
    assert_eq!(
        status(nowhere, Some(json!({"permissions": ["pull"]}))).await,
        StatusCode::NOT_FOUND
    );

    let delete = |principal: i64| status(as_admin(&server, Method::DELETE, &of(principal)), None);
    assert_eq!(delete(ci.id).await, StatusCode::NO_CONTENT);
    assert_eq!(delete(ci.id).await, StatusCode::NOT_FOUND);
    assert_eq!(delete(0).await, StatusCode::NOT_FOUND);
    assert_eq!(pull("ci").await.unwrap(), [""; 0]);
    let list = ok(
        as_admin(&server, Method::GET, &grants),
        None,
        StatusCode::OK,
    )
    .await;
    assert_eq!(column(&list["grants"], "permissions"), [json!(["pull"])]);

    assert_eq!(
        changes(&db).await,
        [
            change(
                "grant.set",
                ADMIN,
                json!({"namespace": "team/", "principal": "ci", "permissions": ["push"]})
            ),
            change(
                "grant.set",
                ADMIN,
                json!({"namespace": "team/", "principal": "ci", "permissions": ["pull", "delete"]})
            ),
            change(
                "grant.set",
                ADMIN,
                json!({"namespace": "team/", "principal": "ci", "permissions": ["admin"]})
            ),
            change(
                "grant.set",
                ADMIN,
                json!({"namespace": "team/", "principal": "ci", "permissions": ["push", "delete"]})
            ),
            change(
                "grant.set",
                ADMIN,
                json!({
                    "namespace": "team/",
                    "principal": "reader@example.com",
                    "permissions": ["pull"],
                })
            ),
            change(
                "grant.delete",
                ADMIN,
                json!({"namespace": "team/", "principal": "ci"})
            ),
        ]
    );
}

#[sqlx::test(migrations = false)]
async fn lets_the_admin_of_a_namespace_manage_its_grants_and_no_others(db: PgPool) {
    let server = TestServer::start(&db).await;
    let team = namespace(&db, "team/", "private").await;
    let tools = namespace(&db, "tools", "private").await;
    let lead = robot(&db, "lead", false).await;
    let ci = robot(&db, "ci", false).await;
    grant(&db, team, &lead, &["admin"]).await;
    grant(&db, tools, &lead, &["push", "delete"]).await;
    let secret = token(&db, &lead, None).await;
    let put = |namespace: i64, principal: &str| {
        let path = format!("/namespaces/{namespace}/grants/{principal}");
        let request = with(&server, &secret, Method::PUT, &path);
        status(request, Some(json!({"permissions": ["pull"]})))
    };
    let call = |method: Method, path: String| status(with(&server, &secret, method, &path), None);

    assert_eq!(put(team, &ci.id.to_string()).await, StatusCode::OK);
    assert_eq!(put(tools, &ci.id.to_string()).await, StatusCode::FORBIDDEN);
    assert_eq!(
        call(Method::GET, format!("/namespaces/{tools}/grants")).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(
            Method::DELETE,
            format!("/namespaces/{tools}/grants/{}", lead.id)
        )
        .await,
        StatusCode::FORBIDDEN
    );
    let list = with(
        &server,
        &secret,
        Method::GET,
        &format!("/namespaces/{team}/grants"),
    );
    let list = ok(list, None, StatusCode::OK).await;
    assert_eq!(
        column(&list["grants"], "permissions"),
        [json!(["pull"]), json!(["admin"])]
    );

    assert_eq!(put(team, "self").await, StatusCode::OK);
    assert_eq!(put(team, &ci.id.to_string()).await, StatusCode::FORBIDDEN);
    assert_eq!(
        call(Method::GET, format!("/namespaces/{team}/grants")).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        changes(&db).await,
        [
            change(
                "grant.set",
                "lead",
                json!({"namespace": "team/", "principal": "ci", "permissions": ["pull"]})
            ),
            change(
                "grant.set",
                "lead",
                json!({"namespace": "team/", "principal": "lead", "permissions": ["pull"]})
            ),
        ]
    );
}

#[sqlx::test(migrations = false)]
async fn creates_changes_and_deletes_principals(db: PgPool) {
    let server = TestServer::start(&db).await;
    let post = |body| send(as_admin(&server, Method::POST, "/principals"), Some(body));

    let response = as_admin(&server, Method::POST, "/principals")
        .header(CONTENT_TYPE, "application/json")
        .body(r#"{"name": "ci"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let location = response.headers()[LOCATION].to_str().unwrap().to_owned();
    let ci: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    let id = ci["id"].as_i64().unwrap();
    assert_eq!(location, format!("/api/v1/principals/{id}"));
    assert_eq!(ci["name"], "ci");
    assert_eq!(ci["kind"], "robot");
    for flag in ["admin", "disabled", "managed"] {
        assert_eq!(ci[flag], false, "{flag}");
    }

    let (code, deploy) = post(json!({"name": "deploy@example.com", "admin": true})).await;
    assert_eq!(code, StatusCode::CREATED);
    assert_eq!(deploy["admin"], true);
    assert_eq!(post(json!({"name": "ci"})).await.0, StatusCode::CONFLICT);
    assert_eq!(post(json!({"name": ADMIN})).await.0, StatusCode::CONFLICT);
    let too_long = "a".repeat(256);
    for name in ["", " ci", "c:i", "ci\n", &too_long] {
        let (status, _) = post(json!({"name": name})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name:?}");
    }
    for body in [
        json!({"name": "user", "kind": "user"}),
        json!({"name": "x", "disabled": true}),
    ] {
        assert_eq!(post(body).await.0, StatusCode::BAD_REQUEST);
    }

    let path = format!("/principals/{id}");
    let read = ok(as_admin(&server, Method::GET, &path), None, StatusCode::OK).await;
    assert_eq!(read, ci);
    let list = ok(
        as_admin(&server, Method::GET, "/principals"),
        None,
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        column(&list["principals"], "name"),
        ["ci", "deploy@example.com", ADMIN]
    );
    assert_eq!(list["principals"][0], ci);

    let secret = ok(
        as_admin(&server, Method::POST, &format!("{path}/tokens")),
        Some(json!({"name": "first"})),
        StatusCode::CREATED,
    )
    .await;
    let secret = AccessToken::parse(secret["token"].as_str().unwrap()).unwrap();
    let whoami = || with(&server, &secret, Method::GET, "/principals/self");
    assert_eq!(ok(whoami(), None, StatusCode::OK).await, ci);

    let patch = |body| send(as_admin(&server, Method::PATCH, &path), Some(body));
    let (code, changed) = patch(json!({"admin": true})).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(changed["admin"], true);
    assert_eq!(changed["disabled"], false);
    let (code, changed) = patch(json!({"admin": true, "disabled": true})).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(
        (&changed["admin"], &changed["disabled"]),
        (&json!(true), &json!(true))
    );
    assert_eq!(status(whoami(), None).await, StatusCode::UNAUTHORIZED);
    assert_eq!(
        actions(&server, "ci", secret.expose(), "library/app").await,
        Err(StatusCode::UNAUTHORIZED)
    );
    assert_eq!(patch(json!({"disabled": true})).await.0, StatusCode::OK);
    let (code, changed) = patch(json!({"admin": false, "disabled": false})).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(changed, ci);
    assert_eq!(ok(whoami(), None, StatusCode::OK).await, ci);
    for body in [
        json!({}),
        json!({"name": "other"}),
        json!({"admin": "yes"}),
        json!({"managed": true}),
    ] {
        assert_eq!(
            patch(body.clone()).await.0,
            StatusCode::BAD_REQUEST,
            "{body}"
        );
    }

    let delete = |id: i64| {
        let path = format!("/principals/{id}");
        status(as_admin(&server, Method::DELETE, &path), None)
    };
    assert_eq!(delete(id).await, StatusCode::NO_CONTENT);
    assert_eq!(delete(id).await, StatusCode::NOT_FOUND);
    assert_eq!(status(whoami(), None).await, StatusCode::UNAUTHORIZED);
    assert_eq!(
        status(as_admin(&server, Method::GET, &path), None).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        status(
            as_admin(&server, Method::PATCH, &path),
            Some(json!({"admin": true}))
        )
        .await,
        StatusCode::NOT_FOUND
    );
    let tokens = sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM tokens"#);
    assert_eq!(tokens.fetch_one(&db).await.unwrap(), 0);

    assert_eq!(
        changes(&db).await,
        [
            change(
                "principal.create",
                ADMIN,
                json!({"principal": "ci", "kind": "robot", "admin": false})
            ),
            change(
                "principal.create",
                ADMIN,
                json!({"principal": "deploy@example.com", "kind": "robot", "admin": true})
            ),
            change(
                "token.create",
                ADMIN,
                json!({"principal": "ci", "token": "first"})
            ),
            change(
                "principal.update",
                ADMIN,
                json!({"principal": "ci", "admin": true})
            ),
            change(
                "principal.update",
                ADMIN,
                json!({"principal": "ci", "disabled": true})
            ),
            change(
                "principal.update",
                ADMIN,
                json!({"principal": "ci", "admin": false, "disabled": false})
            ),
            change(
                "principal.delete",
                ADMIN,
                json!({"principal": "ci", "kind": "robot"})
            ),
        ]
    );
}

#[sqlx::test(migrations = false)]
async fn keeps_a_principal_from_itself_and_from_the_managed_ones(db: PgPool) {
    let server = TestServer::start(&db).await;
    let boss = robot(&db, "boss", true).await;
    let secret = token(&db, &boss, None).await;
    let admin = ok(
        as_admin(&server, Method::GET, "/principals/self"),
        None,
        StatusCode::OK,
    )
    .await;
    let admin = admin["id"].as_i64().unwrap();
    let gone = sqlx::query_scalar!(
        "INSERT INTO principals (kind, name, managed, disabled)
         VALUES ('robot', 'gone', true, true)
         RETURNING id"
    )
    .fetch_one(&db)
    .await
    .unwrap();
    let call = |method: Method, path: String, body: Option<Value>| {
        status(with(&server, &secret, method, &path), body)
    };
    let off = || Some(json!({"disabled": true}));

    for itself in ["self".to_owned(), boss.id.to_string()] {
        let path = format!("/principals/{itself}");
        assert_eq!(
            call(Method::PATCH, path.clone(), Some(json!({"admin": false}))).await,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            call(Method::PATCH, path.clone(), off()).await,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            call(Method::DELETE, path, None).await,
            StatusCode::FORBIDDEN
        );
    }

    for managed in [admin, gone] {
        let path = format!("/principals/{managed}");
        assert_eq!(
            call(Method::PATCH, path.clone(), off()).await,
            StatusCode::CONFLICT
        );
        assert_eq!(
            call(Method::PATCH, path, Some(json!({"admin": false}))).await,
            StatusCode::CONFLICT
        );
    }
    assert_eq!(
        call(Method::DELETE, format!("/principals/{admin}"), None).await,
        StatusCode::CONFLICT
    );
    assert_eq!(
        call(Method::DELETE, format!("/principals/{gone}"), None).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        changes(&db).await,
        [change(
            "principal.delete",
            "boss",
            json!({"principal": "gone", "kind": "robot"})
        )]
    );
}

#[sqlx::test(migrations = false)]
async fn shows_the_principals_to_admins_only(db: PgPool) {
    let server = TestServer::start(&db).await;
    let team = namespace(&db, "team/", "private").await;
    let lead = robot(&db, "lead", false).await;
    let ci = robot(&db, "ci", false).await;
    grant(&db, team, &lead, &["admin"]).await;
    grant(&db, team, &ci, &["push", "delete"]).await;
    let lead_secret = token(&db, &lead, None).await;
    let ci_secret = token(&db, &ci, None).await;
    let call = |secret: &AccessToken, method: Method, path: String, body: Option<Value>| {
        status(with(&server, secret, method, &path), body)
    };
    let other = |id: i64| format!("/principals/{id}");

    let own = with(&server, &ci_secret, Method::GET, &other(ci.id));
    assert_eq!(ok(own, None, StatusCode::OK).await["name"], "ci");
    for (method, path, body) in [
        (Method::GET, "/principals".to_owned(), None),
        (Method::GET, other(lead.id), None),
        (Method::GET, other(0), None),
        (
            Method::POST,
            "/principals".to_owned(),
            Some(json!({"name": "more"})),
        ),
        (
            Method::PATCH,
            other(lead.id),
            Some(json!({"disabled": true})),
        ),
        (Method::PATCH, other(ci.id), Some(json!({"admin": true}))),
        (Method::DELETE, other(lead.id), None),
        (Method::DELETE, other(ci.id), None),
    ] {
        let case = format!("{method} {path}");
        assert_eq!(
            call(&ci_secret, method, path, body).await,
            StatusCode::FORBIDDEN,
            "{case}"
        );
    }

    let list = with(&server, &lead_secret, Method::GET, "/principals");
    let list = ok(list, None, StatusCode::OK).await;
    assert_eq!(column(&list["principals"], "name"), ["ci", ADMIN, "lead"]);
    let read = with(&server, &lead_secret, Method::GET, &other(ci.id));
    assert_eq!(ok(read, None, StatusCode::OK).await, list["principals"][0]);
    assert_eq!(
        call(&lead_secret, Method::GET, other(0), None).await,
        StatusCode::NOT_FOUND
    );
    for (method, path, body) in [
        (
            Method::POST,
            "/principals".to_owned(),
            Some(json!({"name": "more"})),
        ),
        (Method::PATCH, other(ci.id), Some(json!({"disabled": true}))),
        (Method::DELETE, other(ci.id), None),
    ] {
        let case = format!("{method} {path}");
        assert_eq!(
            call(&lead_secret, method, path, body).await,
            StatusCode::FORBIDDEN,
            "{case}"
        );
    }
    assert_eq!(changes(&db).await, []);
}

#[sqlx::test(migrations = false)]
async fn shows_the_grants_of_a_principal_where_the_caller_administers(db: PgPool) {
    let server = TestServer::start(&db).await;
    let open = namespace(&db, "open/", "public").await;
    let team = namespace(&db, "team/", "private").await;
    let tools = namespace(&db, "tools", "private").await;
    let lead = robot(&db, "lead", false).await;
    let ci = robot(&db, "ci", false).await;
    let guest = robot(&db, "guest", false).await;
    grant(&db, open, &ci, &["admin"]).await;
    grant(&db, team, &ci, &["push"]).await;
    grant(&db, tools, &ci, &["pull", "delete"]).await;
    grant(&db, team, &lead, &["admin"]).await;
    grant(&db, tools, &lead, &["push", "delete"]).await;
    grant(&db, tools, &guest, &["pull"]).await;
    let ci_secret = token(&db, &ci, None).await;
    let lead_secret = token(&db, &lead, None).await;
    let guest_secret = token(&db, &guest, None).await;
    let of = |id: i64| format!("/principals/{id}/grants");
    let held = |id: i64, prefix: &str, visibility: &str, permissions: Value| {
        json!({
            "namespace": {"id": id, "prefix": prefix, "visibility": visibility},
            "permissions": permissions,
        })
    };
    let read = |secret: &AccessToken, path: &str| {
        let request = with(&server, secret, Method::GET, path);
        ok(request, None, StatusCode::OK)
    };
    let own = "/principals/self/grants";

    let all = json!({"grants": [
        held(open, "open/", "public", json!(["admin"])),
        held(team, "team/", "private", json!(["push"])),
        held(tools, "tools", "private", json!(["pull", "delete"])),
    ]});
    let by_admin = as_admin(&server, Method::GET, &of(ci.id));
    assert_eq!(ok(by_admin, None, StatusCode::OK).await, all);
    assert_eq!(read(&ci_secret, &of(ci.id)).await, all);
    assert_eq!(read(&ci_secret, own).await, all);

    assert_eq!(
        read(&lead_secret, &of(ci.id)).await,
        json!({"grants": [held(team, "team/", "private", json!(["push"]))]})
    );
    assert_eq!(
        read(&lead_secret, own).await,
        json!({"grants": [
            held(team, "team/", "private", json!(["admin"])),
            held(tools, "tools", "private", json!(["push", "delete"])),
        ]})
    );
    let admin = as_admin(&server, Method::GET, "/principals/self");
    let admin = ok(admin, None, StatusCode::OK).await;
    let admin = admin["id"].as_i64().unwrap();
    assert_eq!(read(&lead_secret, &of(admin)).await, json!({"grants": []}));
    for path in [of(0), "/principals/lead/grants".to_owned()] {
        let request = with(&server, &lead_secret, Method::GET, &path);
        assert_eq!(status(request, None).await, StatusCode::NOT_FOUND, "{path}");
    }

    assert_eq!(
        read(&guest_secret, own).await,
        json!({"grants": [held(tools, "tools", "private", json!(["pull"]))]})
    );
    for id in [ci.id, lead.id, 0] {
        let request = with(&server, &guest_secret, Method::GET, &of(id));
        assert_eq!(status(request, None).await, StatusCode::FORBIDDEN, "{id}");
    }
    let anonymous = request(&server, Method::GET, &of(ci.id));
    assert_eq!(status(anonymous, None).await, StatusCode::UNAUTHORIZED);
    assert_eq!(changes(&db).await, []);
}

#[sqlx::test(migrations = false)]
async fn lets_a_principal_manage_its_own_tokens(db: PgPool) {
    let server = TestServer::start(&db).await;
    let root = root_namespace(&mut db.acquire().await.unwrap()).await;
    let ci = robot(&db, "ci", false).await;
    grant(&db, root, &ci, &["pull"]).await;
    let first = token(&db, &ci, None).await;
    sqlx::query!("UPDATE tokens SET name = 'first'")
        .execute(&db)
        .await
        .unwrap();
    let post = |body| {
        send(
            with(&server, &first, Method::POST, "/principals/self/tokens"),
            Some(body),
        )
    };

    let (code, created) = post(json!({"name": "laptop"})).await;
    assert_eq!(code, StatusCode::CREATED);
    let second = AccessToken::parse(created["token"].as_str().unwrap()).unwrap();
    assert_eq!(created["name"], "laptop");
    assert_eq!(created["expires_at"], Value::Null);
    assert_eq!(created["last_used_at"], Value::Null);
    assert!(humantime::parse_rfc3339(created["created_at"].as_str().unwrap()).is_ok());
    let id = created["id"].as_i64().unwrap();
    assert_eq!(
        actions(&server, "ci", second.expose(), "library/app")
            .await
            .unwrap(),
        ["pull"]
    );
    assert_eq!(
        actions(&server, ADMIN, second.expose(), "library/app").await,
        Err(StatusCode::UNAUTHORIZED)
    );

    let (code, expiring) =
        post(json!({"name": "ci job", "expires_at": "2999-01-02T03:04:05+01:00"})).await;
    assert_eq!(code, StatusCode::CREATED);
    assert_eq!(expiring["expires_at"], "2999-01-02T02:04:05Z");
    assert_eq!(
        post(json!({"name": "laptop"})).await.0,
        StatusCode::CONFLICT
    );
    let too_long = "a".repeat(256);
    for body in [
        json!({}),
        json!({"name": ""}),
        json!({"name": " laptop"}),
        json!({"name": "lap\ttop"}),
        json!({"name": too_long}),
        json!({"name": "old", "expires_at": "2020-01-01T00:00:00Z"}),
        json!({"name": "old", "expires_at": "tomorrow"}),
        json!({"name": "old", "expires_at": 4102444800u64}),
        json!({"name": "old", "token": second.expose()}),
    ] {
        assert_eq!(
            post(body.clone()).await.0,
            StatusCode::BAD_REQUEST,
            "{body}"
        );
    }

    let by_id = format!("/principals/{}/tokens", ci.id);
    for path in ["/principals/self/tokens", &by_id] {
        let list = ok(
            with(&server, &second, Method::GET, path),
            None,
            StatusCode::OK,
        )
        .await;
        assert_eq!(
            column(&list["tokens"], "name"),
            ["ci job", "first", "laptop"]
        );
        assert_eq!(list["tokens"][0]["expires_at"], "2999-01-02T02:04:05Z");
        assert_eq!(list["tokens"][2]["id"], id);
        assert!(!list.to_string().contains("shelter_"), "{list}");
    }

    let delete = |token: i64| {
        let path = format!("/principals/self/tokens/{token}");
        status(with(&server, &first, Method::DELETE, &path), None)
    };
    assert_eq!(delete(id).await, StatusCode::NO_CONTENT);
    assert_eq!(delete(id).await, StatusCode::NOT_FOUND);
    assert_eq!(delete(0).await, StatusCode::NOT_FOUND);
    assert_eq!(
        status(with(&server, &second, Method::GET, &by_id), None).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        actions(&server, "ci", second.expose(), "library/app").await,
        Err(StatusCode::UNAUTHORIZED)
    );

    let events = changes(&db).await;
    assert_eq!(
        events,
        [
            change(
                "token.create",
                "ci",
                json!({"principal": "ci", "token": "laptop"})
            ),
            change(
                "token.create",
                "ci",
                json!({"principal": "ci", "token": "ci job", "expires_at": "2999-01-02T02:04:05Z"})
            ),
            change(
                "token.delete",
                "ci",
                json!({"principal": "ci", "token": "laptop"})
            ),
        ]
    );
}

#[sqlx::test(migrations = false)]
async fn lets_a_global_admin_manage_the_tokens_of_others(db: PgPool) {
    let server = TestServer::start(&db).await;
    let ci = robot(&db, "ci", false).await;
    let ci_secret = token(&db, &ci, None).await;
    let other = robot(&db, "other", false).await;
    let person = user(&db, "person@example.com").await;
    let person_secret = token(&db, &person, None).await;
    let tokens = |id: i64| format!("/principals/{id}/tokens");
    let only_id = |list: Value| list["tokens"][0]["id"].as_i64().unwrap();

    for (method, path, body) in [
        (Method::GET, tokens(other.id), None),
        (Method::GET, tokens(0), None),
        (
            Method::POST,
            tokens(other.id),
            Some(json!({"name": "mine"})),
        ),
        (Method::DELETE, format!("{}/1", tokens(other.id)), None),
        (Method::DELETE, format!("{}/1", tokens(person.id)), None),
    ] {
        let case = format!("{method} {path}");
        let request = with(&server, &ci_secret, method, &path);
        assert_eq!(status(request, body).await, StatusCode::FORBIDDEN, "{case}");
    }

    let created = ok(
        as_admin(&server, Method::POST, &tokens(other.id)),
        Some(json!({"name": "deploy"})),
        StatusCode::CREATED,
    )
    .await;
    let secret = AccessToken::parse(created["token"].as_str().unwrap()).unwrap();
    let whoami = with(&server, &secret, Method::GET, "/principals/self");
    assert_eq!(ok(whoami, None, StatusCode::OK).await["name"], "other");

    let for_user = as_admin(&server, Method::POST, &tokens(person.id));
    assert_eq!(
        status(for_user, Some(json!({"name": "impersonation"}))).await,
        StatusCode::FORBIDDEN
    );
    let own = with(&server, &person_secret, Method::POST, &tokens(person.id));
    ok(own, Some(json!({"name": "laptop"})), StatusCode::CREATED).await;
    assert_eq!(
        status(
            as_admin(&server, Method::POST, &tokens(0)),
            Some(json!({"name": "x"}))
        )
        .await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        status(as_admin(&server, Method::GET, &tokens(0)), None).await,
        StatusCode::NOT_FOUND
    );

    let list = ok(
        as_admin(&server, Method::GET, &tokens(person.id)),
        None,
        StatusCode::OK,
    )
    .await;
    assert_eq!(list["tokens"].as_array().unwrap().len(), 2);
    let ci_token = only_id(
        ok(
            as_admin(&server, Method::GET, &tokens(ci.id)),
            None,
            StatusCode::OK,
        )
        .await,
    );
    let misplaced = format!("{}/{ci_token}", tokens(other.id));
    assert_eq!(
        status(as_admin(&server, Method::DELETE, &misplaced), None).await,
        StatusCode::NOT_FOUND
    );
    let mut leaked = list["tokens"].as_array().unwrap().iter();
    let leaked = leaked.find(|token| token["name"] != "laptop").unwrap()["id"]
        .as_i64()
        .unwrap();
    let revoke = format!("{}/{leaked}", tokens(person.id));
    assert_eq!(
        status(as_admin(&server, Method::DELETE, &revoke), None).await,
        StatusCode::NO_CONTENT
    );
    let whoami = with(&server, &person_secret, Method::GET, "/principals/self");
    assert_eq!(status(whoami, None).await, StatusCode::UNAUTHORIZED);

    let kinds: Vec<(String, String)> = changes(&db)
        .await
        .into_iter()
        .map(|(kind, actor, _)| (kind, actor))
        .collect();
    let expected = [
        ("token.create", ADMIN),
        ("token.create", "person@example.com"),
        ("token.delete", ADMIN),
    ];
    assert_eq!(
        kinds,
        expected.map(|(kind, actor)| (kind.to_owned(), actor.to_owned()))
    );
}

/// The tags of a repository, in order.
async fn tags(db: &PgPool, repo: &str) -> Vec<String> {
    sqlx::query_scalar!(
        "SELECT tags.name FROM tags JOIN repos ON repos.id = tags.repo_id
         WHERE repos.name = $1
         ORDER BY tags.name",
        repo
    )
    .fetch_all(db)
    .await
    .unwrap()
}

#[sqlx::test(migrations = false)]
async fn sets_and_shows_the_retention_rules_of_a_namespace(db: PgPool) {
    let server = TestServer::start(&db).await;
    let team = namespace(&db, "team/", "private").await;
    let path = format!("/namespaces/{team}/retention");
    let get = || ok(as_admin(&server, Method::GET, &path), None, StatusCode::OK);
    let put = |rules: Value| {
        let request = as_admin(&server, Method::PUT, &path);
        ok(request, Some(rules), StatusCode::OK)
    };
    let stored = || async {
        let rules =
            sqlx::query_scalar!("SELECT rules FROM retention WHERE namespace_id = $1", team);
        rules.fetch_optional(&db).await.unwrap()
    };

    assert_eq!(get().await, json!({}));
    let rules = json!({
        "keep": [
            {"pattern": "^latest$"},
            {"pattern": "^[0-9a-f]{7}$", "most_recent": 5},
            {"pattern": "^v\\d+", "younger_than": "180d"},
        ],
        "delete_untagged_after": "24h",
    });
    assert_eq!(put(rules.clone()).await, rules);
    assert_eq!(get().await, rules);
    assert_eq!(stored().await, Some(rules.clone()));
    assert_eq!(put(rules.clone()).await, rules);

    let fewer = json!({"keep": [{"pattern": "^v", "most_recent": 10}]});
    let spelled = json!({
        "keep": [{"younger_than": null, "most_recent": 10, "pattern": "^v"}],
        "delete_untagged_after": null,
    });
    assert_eq!(put(spelled).await, fewer);
    assert_eq!(get().await, fewer);

    assert_eq!(put(json!({})).await, json!({}));
    assert_eq!(get().await, json!({}));
    assert_eq!(stored().await, None);
    assert_eq!(put(json!({})).await, json!({}));

    assert_eq!(put(fewer.clone()).await, fewer);
    let delete = as_admin(&server, Method::DELETE, &format!("/namespaces/{team}"));
    assert_eq!(status(delete, None).await, StatusCode::NO_CONTENT);
    assert_eq!(stored().await, None);
    assert_eq!(
        status(as_admin(&server, Method::GET, &path), None).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        status(as_admin(&server, Method::PUT, &path), Some(fewer.clone())).await,
        StatusCode::NOT_FOUND
    );

    assert_eq!(
        changes(&db).await,
        [
            change(
                "retention.set",
                ADMIN,
                json!({"namespace": "team/", "rules": rules})
            ),
            change(
                "retention.set",
                ADMIN,
                json!({"namespace": "team/", "rules": fewer})
            ),
            change(
                "retention.set",
                ADMIN,
                json!({"namespace": "team/", "rules": {}})
            ),
            change(
                "retention.set",
                ADMIN,
                json!({"namespace": "team/", "rules": fewer})
            ),
            change("namespace.delete", ADMIN, json!({"namespace": "team/"})),
        ]
    );
}

#[sqlx::test(migrations = false)]
async fn refuses_retention_rules_that_it_cannot_apply(db: PgPool) {
    let server = TestServer::start(&db).await;
    let team = namespace(&db, "team/", "private").await;
    let rules = format!("/namespaces/{team}/retention");
    let dry_run = format!("{rules}/dry-run");

    for (invalid, problem, errors) in [
        (
            json!({"keep": []}),
            "keep has no rule, which keeps no tag at all: leave it out to keep every tag",
            json!([{
                "field": "keep",
                "message": "keep has no rule, which keeps no tag at all: \
                            leave it out to keep every tag",
            }]),
        ),
        (
            json!({"keep": [{"pattern": "^v"}, {"pattern": "^v", "most_recent": 0}]}),
            "rule 2: most_recent is 1 or more",
            json!([
                {"rule": 2, "field": "most_recent", "message": "most_recent is 1 or more"},
            ]),
        ),
        (
            json!({"keep": [{"pattern": "^v", "younger_than": "6 months"}]}),
            "rule 1: younger_than: expected a duration such as \"90m\", \"6h\" or \"2d\"",
            json!([{
                "rule": 1,
                "field": "younger_than",
                "message": "younger_than: expected a duration such as \"90m\", \"6h\" or \"2d\"",
            }]),
        ),
        (
            json!({"delete_untagged_after": "0h"}),
            "delete_untagged_after: expected a duration from 1s to 36500d",
            json!([{
                "field": "delete_untagged_after",
                "message": "delete_untagged_after: expected a duration from 1s to 36500d",
            }]),
        ),
        (
            json!({
                "keep": [
                    {"pattern": "^v"},
                    {"pattern": "((a{100}){100}){100}", "younger_than": "0d"},
                    {"pattern": "^pr-", "most_recent": 0},
                ],
                "delete_untagged_after": "1.5d",
            }),
            "rule 2: the pattern is too large once it is compiled",
            json!([
                {
                    "rule": 2,
                    "field": "pattern",
                    "message": "the pattern is too large once it is compiled",
                },
                {
                    "rule": 2,
                    "field": "younger_than",
                    "message": "younger_than: expected a duration from 1s to 36500d",
                },
                {"rule": 3, "field": "most_recent", "message": "most_recent is 1 or more"},
                {
                    "field": "delete_untagged_after",
                    "message": "delete_untagged_after: \
                                expected a duration such as \"90m\", \"6h\" or \"2d\"",
                },
            ]),
        ),
    ] {
        for (method, path) in [(Method::PUT, &rules), (Method::POST, &dry_run)] {
            let request = as_admin(&server, method, path);
            let (status, body) = send(request, Some(invalid.clone())).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
            assert_eq!(body, json!({"error": problem, "errors": errors}));
        }
    }
    for (method, path) in [(Method::PUT, &rules), (Method::POST, &dry_run)] {
        let unclosed = json!({"keep": [{"pattern": "(v"}]});
        let (status, body) = send(as_admin(&server, method, path), Some(unclosed)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["errors"].as_array().unwrap().len(), 1, "{body}");
        assert_eq!(body["errors"][0]["rule"], 1);
        assert_eq!(body["errors"][0]["field"], "pattern");
        let message = body["errors"][0]["message"].as_str().unwrap();
        assert!(
            message.starts_with("the pattern is not a regular expression: "),
            "{message}"
        );
        assert_eq!(body["error"], format!("rule 1: {message}"));
    }
    for malformed in [
        json!({"keep": [{"most_recent": 5}]}),
        json!({"keep": [{"pattern": "^v", "most_recent": -1}]}),
        json!({"keep": [{"pattern": "^v", "pulled_within": "90d"}]}),
        json!({"delete_untagged": "24h"}),
        json!("keep"),
    ] {
        for (method, path) in [(Method::PUT, &rules), (Method::POST, &dry_run)] {
            let request = as_admin(&server, method, path);
            let (status, body) = send(request, Some(malformed.clone())).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{malformed}");
            assert!(body["error"].is_string(), "{malformed}");
            assert_eq!(body.get("errors"), None, "{malformed}");
        }
    }
    for (method, path) in [(Method::PUT, &rules), (Method::POST, &dry_run)] {
        let status = status(as_admin(&server, method, path), None).await;
        assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }

    let stored = sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM retention"#);
    assert_eq!(stored.fetch_one(&db).await.unwrap(), 0);
    assert_eq!(changes(&db).await, []);
}

#[sqlx::test(migrations = false)]
async fn lets_the_admin_of_a_namespace_manage_its_retention_and_no_others(db: PgPool) {
    let server = TestServer::start(&db).await;
    let team = namespace(&db, "team/", "private").await;
    let tools = namespace(&db, "tools", "private").await;
    let hidden = namespace(&db, "hidden/", "public").await;
    let lead = robot(&db, "lead", false).await;
    grant(&db, team, &lead, &["admin"]).await;
    grant(&db, tools, &lead, &["push", "delete"]).await;
    let secret = token(&db, &lead, None).await;
    let rules = json!({"keep": [{"pattern": "^v"}]});
    let calls = |namespace: i64| {
        let path = format!("/namespaces/{namespace}/retention");
        let get = with(&server, &secret, Method::GET, &path);
        let put = with(&server, &secret, Method::PUT, &path);
        let dry_run = with(&server, &secret, Method::POST, &format!("{path}/dry-run"));
        let rules = rules.clone();
        async move {
            [
                status(get, None).await,
                status(put, Some(rules.clone())).await,
                status(dry_run, Some(rules)).await,
            ]
        }
    };

    assert_eq!(calls(team).await, [StatusCode::OK; 3]);
    assert_eq!(calls(tools).await, [StatusCode::FORBIDDEN; 3]);
    assert_eq!(calls(hidden).await, [StatusCode::NOT_FOUND; 3]);
    assert_eq!(calls(0).await, [StatusCode::NOT_FOUND; 3]);
    let anonymous = request(
        &server,
        Method::GET,
        &format!("/namespaces/{team}/retention"),
    );
    assert_eq!(status(anonymous, None).await, StatusCode::UNAUTHORIZED);

    assert_eq!(
        changes(&db).await,
        [change(
            "retention.set",
            "lead",
            json!({"namespace": "team/", "rules": rules})
        )]
    );
    let stored = sqlx::query_scalar!("SELECT namespace_id FROM retention");
    assert_eq!(stored.fetch_all(&db).await.unwrap(), [team]);
}

#[sqlx::test(migrations = false)]
async fn tells_which_tags_a_set_of_rules_would_delete(db: PgPool) {
    let server = TestServer::start(&db).await;
    let team = namespace(&db, "team/", "private").await;
    let manifest = index(&[]);
    let digest = sha256(&manifest);
    for (repo, tag) in [
        ("team/app", "v1"),
        ("team/app", "pr-8"),
        ("team/app", "pr-7"),
        ("team/app", "latest"),
        ("team/tools/lint", "pr-7"),
        ("team/tools/lint", "v2"),
        ("team/empty", "latest"),
        ("library/app", "pr-7"),
    ] {
        push(&server, repo, tag, &manifest).await;
    }
    let dry_run = |rules: Value| {
        let path = format!("/namespaces/{team}/retention/dry-run");
        let request = as_admin(&server, Method::POST, &path);
        ok(request, Some(rules), StatusCode::OK)
    };
    let named = |body: &Value| -> Vec<(String, String)> {
        let tags = body["tags"].as_array().unwrap().iter();
        tags.map(|tag| {
            let text = |key: &str| tag[key].as_str().unwrap().to_owned();
            (text("repository"), text("tag"))
        })
        .collect()
    };
    let name = |repo: &str, tag: &str| (repo.to_owned(), tag.to_owned());

    let body = dry_run(json!({"keep": [
        {"pattern": "^(latest|v\\d+)$"},
        {"pattern": "^pr-", "most_recent": 1},
    ]}))
    .await;
    assert_eq!(body["total"], 1);
    assert_eq!(named(&body), [name("team/app", "pr-8")]);
    let pushed_at = sqlx::query_scalar!("SELECT pushed_at FROM tags WHERE name = 'pr-8'");
    let pushed_at = pushed_at.fetch_one(&db).await.unwrap();
    assert_eq!(
        body["tags"][0],
        json!({
            "repository": "team/app",
            "tag": "pr-8",
            "digest": digest,
            "pushed_at": pushed_at,
        })
    );

    let body = dry_run(json!({"keep": [{"pattern": "^v"}]})).await;
    assert_eq!(body["total"], 5);
    assert_eq!(
        named(&body),
        [
            name("team/app", "latest"),
            name("team/app", "pr-7"),
            name("team/app", "pr-8"),
            name("team/empty", "latest"),
            name("team/tools/lint", "pr-7"),
        ]
    );
    for nothing in [json!({}), json!({"delete_untagged_after": "1s"})] {
        assert_eq!(dry_run(nothing).await, json!({"tags": [], "total": 0}));
    }

    sqlx::query!(
        "INSERT INTO tags (repo_id, name, manifest)
         SELECT repos.id, 'build-' || number, $1
         FROM repos JOIN generate_series(1, 1200) AS number ON repos.name = 'team/tools/lint'",
        digest
    )
    .execute(&db)
    .await
    .unwrap();
    let body = dry_run(json!({"keep": [{"pattern": "^v"}]})).await;
    assert_eq!(body["total"], 1205);
    let listed = named(&body);
    assert_eq!(listed.len(), 1000);
    assert_eq!(listed[3], name("team/empty", "latest"));
    assert_eq!(listed[4], name("team/tools/lint", "build-1"));
    assert_eq!(listed[5], name("team/tools/lint", "build-10"));

    assert_eq!(
        tags(&db, "team/app").await,
        ["latest", "pr-7", "pr-8", "v1"]
    );
    assert_eq!(tags(&db, "team/tools/lint").await.len(), 1202);
    let stored = sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM retention"#);
    assert_eq!(stored.fetch_one(&db).await.unwrap(), 0);
    assert_eq!(changes(&db).await, []);
}

#[sqlx::test(migrations = false)]
async fn notes_the_use_of_a_token_that_a_request_carries(db: PgPool) {
    let server = TestServer::start(&db).await;
    let ci = robot(&db, "ci", false).await;
    let secret = token(&db, &ci, None).await;
    let uses = &server.token_uses;
    let path = "/principals/self/tokens";
    let last_used = async || {
        let tokens = ok(
            with(&server, &secret, Method::GET, path),
            None,
            StatusCode::OK,
        )
        .await;
        tokens["tokens"][0]["last_used_at"].clone()
    };

    let unknown = AccessToken::generate().unwrap();
    let request = with(&server, &unknown, Method::GET, path);
    assert_eq!(status(request, None).await, StatusCode::UNAUTHORIZED);
    let request = as_admin(&server, Method::GET, path);
    assert_eq!(status(request, None).await, StatusCode::OK);
    assert!(!uses.has_unrecorded());

    assert_eq!(last_used().await, Value::Null);
    assert!(uses.has_unrecorded());
    assert_eq!(uses.record(&db, chrono::Utc::now()).await.unwrap(), 1);
    assert!(last_used().await.is_string());

    let request = self::request(&server, Method::GET, path);
    let request = request.basic_auth("ci", Some(secret.expose()));
    assert_eq!(status(request, None).await, StatusCode::OK);
    assert!(!uses.has_unrecorded());
}

#[sqlx::test(migrations = false)]
async fn says_what_the_ui_shows_on_every_page(db: PgPool) {
    let server = TestServer::start(&db).await;
    let ui = ok(request(&server, Method::GET, "/ui"), None, StatusCode::OK).await;
    assert_eq!(ui, json!({"banner": null}));
    drop(server);

    let banner = "A demo: https://registry.example.com/docs\n\nSign in as demo.";
    let mut config = dev_config(&db);
    config.ui.banner = Some(banner.to_owned());
    let server = TestServer::start_with(config).await;
    let get = || request(&server, Method::GET, "/ui");
    for (case, request) in [
        ("anonymous", get()),
        ("over", get().header(COOKIE, "shelter-session=over")),
        ("wrong password", get().basic_auth(ADMIN, Some("wrong"))),
        ("admin", as_admin(&server, Method::GET, "/ui")),
    ] {
        let ui = ok(request, None, StatusCode::OK).await;
        assert_eq!(ui, json!({"banner": banner}), "{case}");
    }
    let response = request(&server, Method::POST, "/ui").send().await.unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
}

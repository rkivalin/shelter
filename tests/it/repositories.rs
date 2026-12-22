//! What the JSON API shows of repositories: `/api/v1/repositories`.

use reqwest::header::{CACHE_CONTROL, CONTENT_TYPE, SET_COOKIE};
use reqwest::{RequestBuilder, StatusCode};
use serde_json::{Value, json};
use shelter::access::tokens::AccessToken;
use sqlx::PgPool;

use crate::common::{
    ADMIN, OCI_CONFIG, OCI_INDEX, OCI_LAYER, OCI_MANIFEST, TestServer, blob, client, descriptor,
    dev_config, grant, image, image_in, namespace, push, push_blob, robot, root_namespace, sha256,
    sweep, token,
};

const PASSWORD: &str = "dev-admin-password";

/// A request to `path` under `/api/v1/repositories` without credentials.
fn anonymous(server: &TestServer, path: &str) -> RequestBuilder {
    client().get(format!("{}/api/v1/repositories{path}", server.url))
}

/// A request as the managed global admin of the dev configuration.
fn as_admin(server: &TestServer, path: &str) -> RequestBuilder {
    anonymous(server, path).basic_auth(ADMIN, Some(PASSWORD))
}

/// A request with `token` as its bearer token.
fn as_holder(server: &TestServer, token: &AccessToken, path: &str) -> RequestBuilder {
    anonymous(server, path).bearer_auth(token.expose())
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

/// The members of `list` named `key`, one for each entry.
fn column(list: &Value, key: &str) -> Vec<Value> {
    let entries = list.as_array().unwrap().iter();
    entries.map(|entry| entry[key].clone()).collect()
}

/// The names of the entries of `list`.
fn names(list: &Value) -> Vec<String> {
    let names = column(list, "name").into_iter();
    names
        .map(|name| name.as_str().unwrap().to_owned())
        .collect()
}

/// Pushes an image of its own to repository `repo`, tagged `tag`.
async fn tagged(server: &TestServer, repo: &str, tag: &str, seed: u32) -> String {
    let manifest = image_in(server, repo, seed).await;
    push(server, repo, tag, &manifest).await
}

#[sqlx::test(migrations = false)]
async fn lists_the_repositories_that_the_viewer_may_pull_from(db: PgPool) {
    let server = TestServer::start(&db).await;
    let root = root_namespace(&mut db.acquire().await.unwrap()).await;
    let public = namespace(&db, "public/", "public").await;
    let team = namespace(&db, "team/", "private").await;
    let other = namespace(&db, "other/", "private").await;
    let ci = robot(&db, "ci", false).await;
    grant(&db, team, &ci, &["push"]).await;
    grant(&db, other, &ci, &["delete"]).await;
    let secret = token(&db, &ci, None).await;
    for (n, repo) in ["public/app", "team/app", "other/app", "secret/app"]
        .into_iter()
        .enumerate()
    {
        tagged(&server, repo, "latest", n as u32).await;
    }

    let list = ok(anonymous(&server, "")).await;
    assert_eq!(names(&list["repositories"]), ["public/app"]);
    assert_eq!(list["next"], Value::Null);
    let entry = &list["repositories"][0];
    assert_eq!(entry["namespace"], "public/");
    assert_eq!(entry["namespace_id"], Value::Null);
    assert_eq!(entry["visibility"], "public");
    assert!(entry["last_push_at"].as_str().unwrap().ends_with('Z'));

    let list = ok(as_holder(&server, &secret, "")).await;
    assert_eq!(names(&list["repositories"]), ["public/app", "team/app"]);
    assert_eq!(
        column(&list["repositories"], "namespace_id"),
        [Value::Null, json!(team)]
    );

    let list = ok(as_admin(&server, "")).await;
    assert_eq!(
        names(&list["repositories"]),
        ["other/app", "public/app", "secret/app", "team/app"]
    );
    assert_eq!(
        column(&list["repositories"], "namespace"),
        ["other/", "public/", "", "team/"]
    );
    assert_eq!(
        column(&list["repositories"], "namespace_id"),
        [other, public, root, team]
    );
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn searches_the_repositories_and_lists_them_in_pages(db: PgPool) {
    let server = TestServer::start(&db).await;
    for (n, repo) in ["a/app", "b/app", "b/tool", "c/app-2", "d/other"]
        .into_iter()
        .enumerate()
    {
        tagged(&server, repo, "latest", n as u32).await;
    }

    let list = ok(as_admin(&server, "?search=APP")).await;
    assert_eq!(names(&list["repositories"]), ["a/app", "b/app", "c/app-2"]);
    let list = ok(as_admin(&server, "?search=b/")).await;
    assert_eq!(names(&list["repositories"]), ["b/app", "b/tool"]);
    for search in ["nothing", "app%25", "a%00", "app*", "é"] {
        let list = ok(as_admin(&server, &format!("?search={search}"))).await;
        assert_eq!(list["repositories"], json!([]), "{search}");
    }

    let list = ok(as_admin(&server, "?limit=2")).await;
    assert_eq!(names(&list["repositories"]), ["a/app", "b/app"]);
    assert_eq!(list["next"], "b/app");
    let list = ok(as_admin(&server, "?limit=2&after=b/app")).await;
    assert_eq!(names(&list["repositories"]), ["b/tool", "c/app-2"]);
    assert_eq!(list["next"], "c/app-2");
    let list = ok(as_admin(&server, "?limit=2&after=c/app-2")).await;
    assert_eq!(names(&list["repositories"]), ["d/other"]);
    assert_eq!(list["next"], Value::Null);
    let list = ok(as_admin(&server, "?search=app&limit=2&after=a/app")).await;
    assert_eq!(names(&list["repositories"]), ["b/app", "c/app-2"]);
    assert_eq!(list["next"], Value::Null);

    for query in [
        "?after=B",
        "?after=a%00",
        "?limit=0",
        "?limit=101",
        "?limit=x",
    ] {
        let (status, _) = send(as_admin(&server, query)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
    }
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn lists_the_repositories_of_one_namespace(db: PgPool) {
    let server = TestServer::start(&db).await;
    let root = root_namespace(&mut db.acquire().await.unwrap()).await;
    let team = namespace(&db, "team/", "private").await;
    let sub = namespace(&db, "team/sub/", "private").await;
    let empty = namespace(&db, "empty/", "private").await;
    for (n, repo) in ["app", "team/app", "team/sub/app", "team/tool", "team/web"]
        .into_iter()
        .enumerate()
    {
        tagged(&server, repo, "latest", n as u32).await;
    }

    for (id, expected) in [
        (root, &["app"][..]),
        (team, &["team/app", "team/tool", "team/web"]),
        (sub, &["team/sub/app"]),
        (empty, &[]),
    ] {
        let list = ok(as_admin(&server, &format!("?namespace={id}"))).await;
        assert_eq!(names(&list["repositories"]), expected, "{id}");
        assert_eq!(list["next"], Value::Null);
    }

    let page = |query: &str| ok(as_admin(&server, &format!("?namespace={team}{query}")));
    let list = page("&limit=2").await;
    assert_eq!(names(&list["repositories"]), ["team/app", "team/tool"]);
    assert_eq!(list["next"], "team/tool");
    let list = page("&limit=2&after=team/tool").await;
    assert_eq!(names(&list["repositories"]), ["team/web"]);
    assert_eq!(list["next"], Value::Null);
    let list = page("&search=app").await;
    assert_eq!(names(&list["repositories"]), ["team/app"]);
    assert_eq!(page("&search=sub").await["repositories"], json!([]));
    assert_eq!(page("&search=app*").await["repositories"], json!([]));

    for query in ["team/", "x", "-1", "1.5", "self"] {
        let (status, _) = send(as_admin(&server, &format!("?namespace={query}"))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
    }
    for query in ["0", "99999999999999999999", "0&search=app*"] {
        let (status, body) = send(as_admin(&server, &format!("?namespace={query}"))).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{query}");
        assert_eq!(body["error"], "no such namespace", "{query}");
    }
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn keeps_from_a_viewer_which_namespace_an_id_names(db: PgPool) {
    let server = TestServer::start(&db).await;
    let team = namespace(&db, "team/", "private").await;
    let public = namespace(&db, "public/", "public").await;
    let other = namespace(&db, "other/", "private").await;
    let ci = robot(&db, "ci", false).await;
    grant(&db, team, &ci, &["pull"]).await;
    let ci = token(&db, &ci, None).await;
    let lead = robot(&db, "lead", false).await;
    grant(&db, other, &lead, &["admin"]).await;
    let lead = token(&db, &lead, None).await;
    let ops = robot(&db, "ops", false).await;
    grant(&db, public, &ops, &["delete"]).await;
    grant(&db, team, &ops, &["delete"]).await;
    let ops = token(&db, &ops, None).await;
    for (n, repo) in ["team/app", "public/app", "other/app"]
        .into_iter()
        .enumerate()
    {
        tagged(&server, repo, "latest", n as u32).await;
    }
    let of = |id: i64| format!("?namespace={id}");

    for (holder, id, expected) in [
        (&ci, team, &["team/app"][..]),
        (&lead, other, &["other/app"]),
        (&ops, public, &["public/app"]),
        (&ops, team, &[]),
    ] {
        let list = ok(as_holder(&server, holder, &of(id))).await;
        assert_eq!(names(&list["repositories"]), expected);
    }

    let (_, missing) = send(as_admin(&server, "?namespace=0")).await;
    for (case, request) in [
        ("anonymous, private", anonymous(&server, &of(team))),
        ("anonymous, public", anonymous(&server, &of(public))),
        ("anonymous, none", anonymous(&server, &of(0))),
        (
            "anonymous, search",
            anonymous(&server, &format!("{}&search=app*", of(public))),
        ),
        ("grant elsewhere", as_holder(&server, &ci, &of(other))),
        (
            "grant elsewhere, public",
            as_holder(&server, &ci, &of(public)),
        ),
        ("admin elsewhere", as_holder(&server, &lead, &of(team))),
        (
            "admin elsewhere, public",
            as_holder(&server, &lead, &of(public)),
        ),
        ("admin elsewhere, none", as_holder(&server, &lead, &of(0))),
    ] {
        let (status, body) = send(request).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{case}");
        assert_eq!(body, missing, "{case}");
    }
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn answers_for_a_repository_that_the_viewer_may_not_pull_from_as_for_none(db: PgPool) {
    let server = TestServer::start(&db).await;
    let team = namespace(&db, "team/", "private").await;
    let ci = robot(&db, "ci", false).await;
    let ops = robot(&db, "ops", false).await;
    grant(&db, team, &ci, &["pull"]).await;
    grant(&db, team, &ops, &["delete"]).await;
    let ci = token(&db, &ci, None).await;
    let ops = token(&db, &ops, None).await;
    let digest = tagged(&server, "team/app", "latest", 1).await;

    let paths = [
        "/team/app".to_owned(),
        "/team/app/-/tags".to_owned(),
        "/team/app/-/manifests/latest".to_owned(),
        format!("/team/app/-/manifests/{digest}"),
    ];
    for path in &paths {
        let (status, body) = send(anonymous(&server, path)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(body["error"], "no such repository", "{path}");
        let (status, _) = send(as_holder(&server, &ops, path)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        let response = as_holder(&server, &ci, path).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
    }
    for path in [
        "/team/other",
        "/team/other/-/tags",
        "/Team/app",
        "/team/app/",
        "/-/tags",
    ] {
        let (status, _) = send(as_admin(&server, path)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }
    for path in [
        "/team/app/-/manifests/v2",
        "/team/app/-/manifests/a:b",
        "/team/app/-/manifests/latest/layers",
    ] {
        let (status, body) = send(as_admin(&server, path)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(body["error"], "no such manifest", "{path}");
    }
    for path in ["/team/app/-/blobs", "/team/app/-/manifests"] {
        let (status, body) = send(as_admin(&server, path)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(body["error"], "no such endpoint", "{path}");
    }
    let request = client().delete(format!("{}/api/v1/repositories/team/app", server.url));
    let (status, _) = send(request.basic_auth(ADMIN, Some(PASSWORD))).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn shows_a_repository_with_what_the_viewer_may_do_there(db: PgPool) {
    let server = TestServer::start(&db).await;
    let team = namespace(&db, "team/", "public").await;
    let ci = robot(&db, "ci", false).await;
    grant(&db, team, &ci, &["push"]).await;
    let ci = token(&db, &ci, None).await;
    let ops = robot(&db, "ops", false).await;
    grant(&db, team, &ops, &["delete"]).await;
    let ops = token(&db, &ops, None).await;
    let guest = robot(&db, "guest", false).await;
    let guest = token(&db, &guest, None).await;
    tagged(&server, "team/app", "v1", 1).await;
    tagged(&server, "team/app", "v2", 2).await;

    let repository = ok(as_admin(&server, "/team/app")).await;
    assert_eq!(repository["name"], "team/app");
    assert_eq!(repository["registry"], "127.0.0.1:5000");
    assert_eq!(repository["namespace"], "team/");
    assert_eq!(repository["namespace_id"], team);
    assert_eq!(repository["visibility"], "public");
    assert_eq!(repository["tags"], 2);
    assert_eq!(
        repository["permissions"],
        json!(["pull", "push", "delete", "admin"])
    );
    assert!(
        repository["created_at"].as_str().unwrap() <= repository["last_push_at"].as_str().unwrap()
    );

    for (holder, permissions, namespace_id) in [
        (&ci, json!(["pull", "push"]), json!(team)),
        (&ops, json!(["pull", "delete"]), json!(team)),
        (&guest, json!(["pull"]), Value::Null),
    ] {
        let repository = ok(as_holder(&server, holder, "/team/app")).await;
        assert_eq!(repository["permissions"], permissions);
        assert_eq!(repository["namespace_id"], namespace_id);
        let page = client().get(format!("{}/api/v1/namespaces/{team}", server.url));
        let (status, _) = send(page.bearer_auth(holder.expose())).await;
        let expected = if namespace_id.is_null() { 404 } else { 200 };
        assert_eq!(status.as_u16(), expected, "{permissions}");
    }
    let repository = ok(anonymous(&server, "/team/app")).await;
    assert_eq!(repository["permissions"], json!(["pull"]));
    assert_eq!(repository["namespace_id"], Value::Null);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn lists_the_tags_most_recently_pushed_first_or_by_name(db: PgPool) {
    let server = TestServer::start(&db).await;
    let first = tagged(&server, "library/app", "b", 1).await;
    let second = tagged(&server, "library/app", "c", 2).await;
    let third = tagged(&server, "library/app", "a", 3).await;
    push(
        &server,
        "library/app",
        "d",
        &image_in(&server, "library/app", 1).await,
    )
    .await;

    let list = ok(as_admin(&server, "/library/app/-/tags")).await;
    assert_eq!(names(&list["tags"]), ["d", "a", "c", "b"]);
    assert_eq!(
        column(&list["tags"], "digest"),
        [&first, &third, &second, &first].map(|digest| json!(digest))
    );
    assert_eq!(list["next"], Value::Null);
    let tag = &list["tags"][1];
    assert_eq!(tag["media_type"], OCI_MANIFEST);
    assert_eq!(tag["artifact_type"], OCI_CONFIG);
    assert!(tag["pushed_at"].as_str().unwrap().ends_with('Z'));

    let mut pages = Vec::new();
    let mut path = "/library/app/-/tags?limit=3".to_owned();
    loop {
        let list = ok(as_admin(&server, &path)).await;
        pages.push(names(&list["tags"]));
        let Some(next) = list["next"].as_str() else {
            break;
        };
        path = format!("/library/app/-/tags?limit=3&after={next}");
    }
    assert_eq!(pages, [vec!["d", "a", "c"], vec!["b"]]);

    let list = ok(as_admin(&server, "/library/app/-/tags?sort=name&limit=3")).await;
    assert_eq!(names(&list["tags"]), ["a", "b", "c"]);
    assert_eq!(list["next"], "c");
    let list = ok(as_admin(&server, "/library/app/-/tags?sort=name&after=c")).await;
    assert_eq!(names(&list["tags"]), ["d"]);
    assert_eq!(list["next"], Value::Null);

    for query in [
        "?sort=size",
        "?after=a",
        "?sort=name&after=1,a",
        "?after=1,a%2Fb",
        "?limit=500",
    ] {
        let (status, _) = send(as_admin(&server, &format!("/library/app/-/tags{query}"))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
    }
    sweep(&db).await;
}

/// An index of `manifests`, each for the platform named with it.
fn index_of(manifests: &[(&[u8], Value)]) -> Vec<u8> {
    let manifests: Vec<Value> = manifests
        .iter()
        .map(|(manifest, platform)| {
            let mut descriptor = descriptor(manifest);
            descriptor["platform"] = platform.clone();
            descriptor
        })
        .collect();
    let index = json!({"schemaVersion": 2, "mediaType": OCI_INDEX, "manifests": manifests});
    index.to_string().into_bytes()
}

/// An artifact of `artifact_type` whose subject is `subject`, with
/// `annotations`.
async fn referrer(
    server: &TestServer,
    repo: &str,
    subject: &[u8],
    artifact_type: &str,
    annotations: Value,
    seed: u32,
) -> Vec<u8> {
    let config = blob(server, repo, "application/vnd.oci.empty.v1+json", seed).await;
    let manifest = json!({
        "schemaVersion": 2,
        "mediaType": OCI_MANIFEST,
        "artifactType": artifact_type,
        "config": config,
        "layers": [],
        "subject": descriptor(subject),
        "annotations": annotations,
    });
    let manifest = manifest.to_string().into_bytes();
    push(server, repo, &sha256(&manifest), &manifest).await;
    manifest
}

#[sqlx::test(migrations = false)]
async fn shows_the_size_the_platforms_and_the_referrers_of_a_tag(db: PgPool) {
    let server = TestServer::start(&db).await;
    let repo = "library/app";
    let amd64 = image_in(&server, repo, 1).await;
    let shared_config = serde_json::from_slice::<Value>(&amd64).unwrap()["config"].clone();
    let layer = blob(&server, repo, OCI_LAYER, 3).await;
    let arm64 = image(&shared_config, &[layer]);
    let attestation = image_in(&server, repo, 4).await;
    for manifest in [&amd64, &arm64, &attestation] {
        push(&server, repo, &sha256(manifest), manifest).await;
    }
    let index = index_of(&[
        (&amd64, json!({"os": "linux", "architecture": "amd64"})),
        (
            &arm64,
            json!({"os": "linux", "architecture": "arm64", "variant": "v8"}),
        ),
        (
            &attestation,
            json!({"os": "unknown", "architecture": "unknown"}),
        ),
    ]);
    push(&server, repo, "multi", &index).await;
    push(&server, repo, "single", &amd64).await;
    push(&server, repo, "also-single", &amd64).await;
    let signature = "application/vnd.dev.cosign.artifact.sig.v1+json";
    let sbom = "application/spdx+json";
    for (n, kind) in [signature, signature, sbom].into_iter().enumerate() {
        referrer(&server, repo, &amd64, kind, json!({}), 10 + n as u32).await;
    }

    let list = ok(as_admin(&server, "/library/app/-/tags?sort=name")).await;
    assert_eq!(names(&list["tags"]), ["also-single", "multi", "single"]);
    let [also_single, multi, single] = &list["tags"].as_array().unwrap()[..] else {
        panic!("{list}");
    };

    assert_eq!(single["blob_size"], 1000);
    assert_eq!(single["platforms"], Value::Null);
    let referrers = json!([
        {"artifact_type": sbom, "count": 1},
        {"artifact_type": signature, "count": 2},
    ]);
    assert_eq!(single["referrers"], referrers);
    assert_eq!(also_single["referrers"], referrers);

    assert_eq!(multi["media_type"], OCI_INDEX);
    assert_eq!(multi["blob_size"], 2500);
    assert_eq!(
        multi["platforms"],
        json!(["linux/amd64", "linux/arm64/v8", "unknown/unknown"])
    );
    assert_eq!(multi["referrers"], json!([]));
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn shows_a_manifest_with_what_the_repository_knows_of_it(db: PgPool) {
    let server = TestServer::start(&db).await;
    let repo = "library/app";
    let amd64 = image_in(&server, repo, 1).await;
    let arm64 = image_in(&server, repo, 2).await;
    for manifest in [&amd64, &arm64] {
        push(&server, repo, &sha256(manifest), manifest).await;
    }
    let index = index_of(&[
        (&amd64, json!({"os": "linux", "architecture": "amd64"})),
        (&arm64, json!({"os": "linux", "architecture": "arm64"})),
    ]);
    let index_digest = push(&server, repo, "v1", &index).await;
    push(&server, repo, "latest", &index).await;
    let annotations = json!({"org.opencontainers.image.created": "2026-01-01T00:00:00Z"});
    let signed = referrer(
        &server,
        repo,
        &index,
        "application/example",
        annotations.clone(),
        5,
    )
    .await;
    let odd = referrer(
        &server,
        repo,
        &index,
        "application/example",
        json!({"n": 1}),
        6,
    )
    .await;

    let shown = ok(as_admin(&server, "/library/app/-/manifests/latest")).await;
    assert_eq!(shown["digest"], index_digest);
    assert_eq!(shown["media_type"], OCI_INDEX);
    assert_eq!(shown["artifact_type"], Value::Null);
    assert_eq!(shown["subject"], Value::Null);
    assert_eq!(shown["size"], index.len());
    assert_eq!(shown["blob_size"], 2000);
    assert_eq!(shown["tags"], json!(["latest", "v1"]));
    assert_eq!(
        shown["manifest"],
        serde_json::from_slice::<Value>(&index).unwrap()
    );
    assert_eq!(
        shown["children"],
        json!([
            {"digest": sha256(&amd64), "media_type": OCI_MANIFEST, "blob_size": 1000},
            {"digest": sha256(&arm64), "media_type": OCI_MANIFEST, "blob_size": 1000},
        ])
    );
    assert_eq!(shown["indexes"], json!([]));
    let referrers = shown["referrers"].as_array().unwrap();
    assert_eq!(
        column(&shown["referrers"], "digest"),
        [sha256(&odd), sha256(&signed)]
    );
    assert_eq!(referrers[0]["annotations"], Value::Null);
    assert_eq!(referrers[1]["annotations"], annotations);
    assert_eq!(referrers[1]["artifact_type"], "application/example");
    assert_eq!(referrers[1]["size"], signed.len());

    let by_digest = ok(as_admin(
        &server,
        &format!("/library/app/-/manifests/{index_digest}"),
    ))
    .await;
    assert_eq!(by_digest, shown);

    let child = ok(as_admin(
        &server,
        &format!("/library/app/-/manifests/{}", sha256(&amd64)),
    ))
    .await;
    assert_eq!(child["tags"], json!([]));
    assert_eq!(child["indexes"], json!([index_digest]));
    assert_eq!(child["children"], json!([]));
    assert_eq!(child["blob_size"], 1000);

    let referrer = ok(as_admin(
        &server,
        &format!("/library/app/-/manifests/{}", sha256(&signed)),
    ))
    .await;
    assert_eq!(referrer["subject"], index_digest);
    assert_eq!(referrer["artifact_type"], "application/example");

    let url = format!("{}/v2/{repo}/manifests/{}", server.url, sha256(&arm64));
    let response = server.client().delete(url).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let shown = ok(as_admin(&server, "/library/app/-/manifests/v1")).await;
    assert_eq!(column(&shown["children"], "digest"), [sha256(&amd64)]);
    assert_eq!(shown["blob_size"], 1000);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn shows_the_config_of_an_image(db: PgPool) {
    let server = TestServer::start(&db).await;
    let repo = "library/app";
    let config = br#"{"architecture":"amd64","os":"linux","config":{"Cmd":["/app"]}}"#;
    push_blob(&server, repo, &sha256(config), config).await;
    let config_descriptor =
        json!({"mediaType": OCI_CONFIG, "digest": sha256(config), "size": config.len()});
    let layer = blob(&server, repo, OCI_LAYER, 1).await;
    let manifest = image(&config_descriptor, std::slice::from_ref(&layer));
    push(&server, repo, "latest", &manifest).await;
    let binary = blob(&server, repo, "application/octet-stream", 2).await;
    push(&server, repo, "binary", &image(&binary, &[])).await;
    let index = index_of(&[(&manifest, json!({"os": "linux", "architecture": "amd64"}))]);
    push(&server, repo, "index", &index).await;

    let response = as_admin(&server, "/library/app/-/manifests/latest/config")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[CONTENT_TYPE], "application/json");
    assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
    assert_eq!(&response.bytes().await.unwrap()[..], config);

    let by_digest = format!("/library/app/-/manifests/{}/config", sha256(&manifest));
    let response = as_admin(&server, &by_digest).send().await.unwrap();
    assert_eq!(&response.bytes().await.unwrap()[..], config);

    for (tag, error) in [
        ("binary", "the config isn't JSON"),
        ("index", "the manifest has no config"),
    ] {
        let path = format!("/library/app/-/manifests/{tag}/config");
        let (status, body) = send(as_admin(&server, &path)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{tag}");
        assert_eq!(body["error"], error, "{tag}");
    }
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn counts_the_requests_of_anonymous_viewers(db: PgPool) {
    let mut config = dev_config(&db);
    config.anonymous_requests_per_minute = 2;
    let server = TestServer::start_with(config).await;

    for _ in 0..2 {
        ok(anonymous(&server, "")).await;
    }
    let (status, body) = send(anonymous(&server, "")).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        body["error"],
        "too many anonymous requests from this address: log in or try again later"
    );
    ok(as_admin(&server, "")).await;
}

#[sqlx::test(migrations = false)]
async fn sends_a_browser_whose_session_is_over_to_sign_in_again(db: PgPool) {
    let server = TestServer::start(&db).await;
    let request = anonymous(&server, "").header("Cookie", "shelter-session=over");
    let response = request.send().await.unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let cookie = response.headers()[SET_COOKIE].to_str().unwrap();
    assert!(cookie.starts_with("shelter-session=;"), "{cookie}");
}

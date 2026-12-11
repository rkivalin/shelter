//! The lists of tags and of repositories, and the pages they come in.

use reqwest::header::{CONTENT_TYPE, LINK};
use reqwest::{Method, Response, StatusCode};
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::common::{TestServer, failure, image_in, next_page, push, sweep};

const REPO: &str = "library/app";

async fn get(server: &TestServer, path: &str) -> Response {
    let url = format!("{}{path}", server.url);
    server.client().get(url).send().await.unwrap()
}

/// The list that the registry serves at `path`, and the path of the page
/// that it says comes next.
async fn list(server: &TestServer, path: &str) -> (Value, Option<String>) {
    let response = get(server, path).await;
    assert_eq!(response.status(), StatusCode::OK, "{path}");
    assert_eq!(response.headers()[CONTENT_TYPE], "application/json");
    let next = next_page(&response);
    let list = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    (list, next)
}

/// The tags that the registry lists for [`REPO`] at `query`.
async fn tags(server: &TestServer, query: &str) -> (Value, Option<String>) {
    let (list, next) = list(server, &format!("/v2/{REPO}/tags/list{query}")).await;
    assert_eq!(list["name"], REPO);
    assert_eq!(list.as_object().unwrap().len(), 2);
    (list["tags"].clone(), next)
}

/// The repositories that the registry lists at `query`.
async fn catalog(server: &TestServer, query: &str) -> (Value, Option<String>) {
    let (list, next) = list(server, &format!("/v2/_catalog{query}")).await;
    assert_eq!(list.as_object().unwrap().len(), 1);
    (list["repositories"].clone(), next)
}

fn link(next: &str) -> Option<String> {
    Some(next.to_owned())
}

#[sqlx::test(migrations = false)]
async fn lists_the_tags_of_a_repository_in_the_order_of_their_bytes(db: PgPool) {
    let server = TestServer::start(&db).await;
    let manifest = image_in(&server, REPO, 1).await;
    for tag in [
        "b", "a", "B", "_x", "1", "a.b", "a-b", "a_b", "aa", "10", "9",
    ] {
        push(&server, REPO, tag, &manifest).await;
    }
    let other = image_in(&server, "library/other", 2).await;
    push(&server, "library/other", "elsewhere", &other).await;

    let url = format!("{}/v2/{REPO}/tags/list", server.url);
    let response = server.client().get(&url).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[CONTENT_TYPE], "application/json");
    assert!(!response.headers().contains_key(LINK));
    assert_eq!(
        response.text().await.unwrap(),
        r#"{"name":"library/app","tags":["1","10","9","B","_x","a","a-b","a.b","a_b","aa","b"]}"#
    );

    let response = server.client().head(&url).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[CONTENT_TYPE], "application/json");
    assert_eq!(response.text().await.unwrap(), "");

    let url = format!("{}/v2/{REPO}/manifests/a.b", server.url);
    let response = server.client().delete(url).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let (listed, _) = tags(&server, "").await;
    assert_eq!(
        listed,
        json!(["1", "10", "9", "B", "_x", "a", "a-b", "a_b", "aa", "b"])
    );

    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn serves_the_tags_in_pages_that_link_to_the_next(db: PgPool) {
    let server = TestServer::start(&db).await;
    let manifest = image_in(&server, REPO, 1).await;
    for tag in ["a", "b", "c", "d", "e"] {
        push(&server, REPO, tag, &manifest).await;
    }

    let (page, next) = tags(&server, "?n=2").await;
    assert_eq!(page, json!(["a", "b"]));
    assert_eq!(next, link("/v2/library/app/tags/list?n=2&last=b"));
    let (page, next) = list(&server, &next.unwrap()).await;
    assert_eq!(page["tags"], json!(["c", "d"]));
    assert_eq!(next, link("/v2/library/app/tags/list?n=2&last=d"));
    let (page, next) = list(&server, &next.unwrap()).await;
    assert_eq!(page["tags"], json!(["e"]));
    assert_eq!(next, None);

    for (query, expected) in [
        ("", json!(["a", "b", "c", "d", "e"])),
        ("?n=5", json!(["a", "b", "c", "d", "e"])),
        ("?n=6", json!(["a", "b", "c", "d", "e"])),
        ("?n=&last=", json!(["a", "b", "c", "d", "e"])),
        ("?last=c", json!(["d", "e"])),
        ("?last=cc", json!(["d", "e"])),
        ("?last=C", json!(["a", "b", "c", "d", "e"])),
        ("?last=d&n=1", json!(["e"])),
        ("?last=e", json!([])),
        ("?last=zzz&n=3", json!([])),
        ("?n=0", json!([])),
        ("?n=0&last=b", json!([])),
    ] {
        assert_eq!(tags(&server, query).await, (expected, None), "{query}");
    }

    let (page, next) = tags(&server, "?n=4&last=_").await;
    assert_eq!(page, json!(["a", "b", "c", "d"]));
    assert_eq!(next, link("/v2/library/app/tags/list?n=4&last=d"));

    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn lists_at_most_ten_thousand_tags_at_once(db: PgPool) {
    let server = TestServer::start(&db).await;
    let manifest = image_in(&server, REPO, 1).await;
    let digest = push(&server, REPO, "t00000", &manifest).await;
    sqlx::query!(
        "INSERT INTO tags (repo_id, name, manifest)
         SELECT repos.id, 't' || lpad(n::text, 5, '0'), $2
         FROM repos, generate_series(1, 10000) AS n
         WHERE repos.name = $1",
        REPO,
        digest
    )
    .execute(&db)
    .await
    .unwrap();

    let (page, next) = tags(&server, "").await;
    let page = page.as_array().unwrap();
    assert_eq!(page.len(), 10_000);
    assert_eq!(
        (&page[0], &page[9999]),
        (&json!("t00000"), &json!("t09999"))
    );
    assert_eq!(next, link("/v2/library/app/tags/list?last=t09999"));
    let (page, next) = list(&server, &next.unwrap()).await;
    assert_eq!(page["tags"], json!(["t10000"]));
    assert_eq!(next, None);

    for query in ["?n=10001", "?n=18446744073709551616"] {
        let (page, next) = tags(&server, query).await;
        assert_eq!(page.as_array().unwrap().len(), 10_000, "{query}");
        assert_eq!(
            next,
            link("/v2/library/app/tags/list?n=10000&last=t09999"),
            "{query}"
        );
    }
    let (page, next) = tags(&server, "?n=10000&last=t00000").await;
    assert_eq!(page.as_array().unwrap().len(), 10_000);
    assert_eq!(next, None);

    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn lists_no_tags_for_a_repository_that_does_not_exist(db: PgPool) {
    let server = TestServer::start(&db).await;
    let unknown = (StatusCode::NOT_FOUND, "NAME_UNKNOWN".to_owned());

    for query in ["", "?n=0", "?n=5&last=a"] {
        let response = get(&server, &format!("/v2/{REPO}/tags/list{query}")).await;
        assert_eq!(failure(response).await, unknown, "{query}");
    }
    let url = format!("{}/v2/{REPO}/tags/list", server.url);
    let response = server.client().head(url).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    let url = format!("{}/v2/{REPO}/blobs/uploads/", server.url);
    let response = server.client().post(url).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(tags(&server, "").await, (json!([]), None));
    let response = get(&server, "/v2/library/tags/list").await;
    assert_eq!(failure(response).await, unknown);

    let manifest = image_in(&server, REPO, 1).await;
    let digest = push(&server, REPO, "latest", &manifest).await;
    assert_eq!(tags(&server, "").await, (json!(["latest"]), None));
    let url = format!("{}/v2/{REPO}/manifests/{digest}", server.url);
    let response = server.client().delete(url).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(tags(&server, "").await, (json!([]), None));
    assert_eq!(tags(&server, "?n=0").await, (json!([]), None));

    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn refuses_a_page_that_no_list_has(db: PgPool) {
    let server = TestServer::start(&db).await;
    let manifest = image_in(&server, REPO, 1).await;
    push(&server, REPO, "latest", &manifest).await;

    for (path, code) in [
        (
            "/v2/library/app/tags/list?n=-1",
            "PAGINATION_NUMBER_INVALID",
        ),
        (
            "/v2/library/app/tags/list?n=two",
            "PAGINATION_NUMBER_INVALID",
        ),
        (
            "/v2/library/app/tags/list?n=1.5",
            "PAGINATION_NUMBER_INVALID",
        ),
        (
            "/v2/library/app/tags/list?n=%2B1",
            "PAGINATION_NUMBER_INVALID",
        ),
        (
            "/v2/library/other/tags/list?n=x",
            "PAGINATION_NUMBER_INVALID",
        ),
        ("/v2/library/app/tags/list?last=-a", "MANIFEST_INVALID"),
        ("/v2/library/app/tags/list?last=a%2Fb", "MANIFEST_INVALID"),
        ("/v2/library/app/tags/list?last=a%00", "MANIFEST_INVALID"),
        (
            "/v2/library/app/tags/list?last=%C3%A9&n=1",
            "MANIFEST_INVALID",
        ),
        ("/v2/library/app/tags/list?last=%FF", "MANIFEST_INVALID"),
        ("/v2/_catalog?n=-1", "PAGINATION_NUMBER_INVALID"),
        ("/v2/_catalog?n=all", "PAGINATION_NUMBER_INVALID"),
        ("/v2/_catalog?last=Library", "NAME_INVALID"),
        ("/v2/_catalog?last=library%2F", "NAME_INVALID"),
        ("/v2/_catalog?last=a%00", "NAME_INVALID"),
    ] {
        let response = get(&server, path).await;
        assert_eq!(
            failure(response).await,
            (StatusCode::BAD_REQUEST, code.to_owned()),
            "{path}"
        );
    }

    let response = server
        .client()
        .request(Method::POST, format!("{}/v2/_catalog", server.url))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);

    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn lists_the_repositories_in_the_order_of_their_bytes(db: PgPool) {
    let server = TestServer::start(&db).await;
    let catalog_url = format!("{}/v2/_catalog", server.url);
    let response = server.client().get(&catalog_url).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[CONTENT_TYPE], "application/json");
    assert_eq!(response.text().await.unwrap(), r#"{"repositories":[]}"#);

    let names = [
        "library/app",
        "library0",
        "b/c",
        "library",
        "library-x",
        "a",
    ];
    for (seed, name) in (1..).zip(names) {
        let manifest = image_in(&server, name, seed).await;
        push(&server, name, "latest", &manifest).await;
    }
    let url = format!("{}/v2/uploads/only/blobs/uploads/", server.url);
    let response = server.client().post(url).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);

    let all = json!([
        "a",
        "b/c",
        "library",
        "library-x",
        "library/app",
        "library0",
        "uploads/only"
    ]);
    let response = server.client().get(&catalog_url).send().await.unwrap();
    assert!(!response.headers().contains_key(LINK));
    let body: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    assert_eq!(body, json!({"repositories": all}));
    let response = server.client().head(&catalog_url).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.text().await.unwrap(), "");

    let (page, next) = catalog(&server, "?n=3").await;
    assert_eq!(page, json!(["a", "b/c", "library"]));
    assert_eq!(next, link("/v2/_catalog?n=3&last=library"));
    let (page, next) = list(&server, &next.unwrap()).await;
    assert_eq!(
        page["repositories"],
        json!(["library-x", "library/app", "library0"])
    );
    assert_eq!(next, link("/v2/_catalog?n=3&last=library0"));
    let (page, next) = list(&server, &next.unwrap()).await;
    assert_eq!(page["repositories"], json!(["uploads/only"]));
    assert_eq!(next, None);

    let (page, next) = catalog(&server, "?n=1&last=library-x").await;
    assert_eq!(page, json!(["library/app"]));
    assert_eq!(next, link("/v2/_catalog?n=1&last=library%2Fapp"));
    let (page, next) = list(&server, &next.unwrap()).await;
    assert_eq!(page["repositories"], json!(["library0"]));
    assert_eq!(next, link("/v2/_catalog?n=1&last=library0"));

    for (query, expected) in [
        ("?last=library/app", json!(["library0", "uploads/only"])),
        (
            "?last=library/a",
            json!(["library/app", "library0", "uploads/only"]),
        ),
        ("?last=zzz", json!([])),
        ("?n=0", json!([])),
        ("?n=7", all.clone()),
        ("?n=&last=", all.clone()),
    ] {
        assert_eq!(catalog(&server, query).await, (expected, None), "{query}");
    }

    sweep(&db).await;
}

//! What the JSON API deletes of a repository: a tag, or a manifest with
//! what it alone kept.

use std::time::Duration;

use reqwest::header::{ALLOW, CACHE_CONTROL, COOKIE, SET_COOKIE};
use reqwest::{RequestBuilder, StatusCode};
use serde_json::{Value, json};
use shelter::name::{Digest, RepoName};
use shelter::removal::{self, Removed};
use sqlx::PgPool;
use tokio::time::timeout;

use crate::common::{
    ADMIN, TestServer, client, deletions, grant, held_up, index, manifest, manifests, namespace,
    push, push_untagged, put, referrer, robot, sha256, sorted, tags, token,
};

const REPO: &str = "library/app";
const PASSWORD: &str = "dev-admin-password";

/// A request that deletes what `reference` names in repository `repo`,
/// without credentials.
fn anonymous(server: &TestServer, repo: &str, reference: &str) -> RequestBuilder {
    let url = format!(
        "{}/api/v1/repositories/{repo}/-/manifests/{reference}",
        server.url
    );
    client().delete(url)
}

/// The same request as the managed global admin of the dev configuration.
fn as_admin(server: &TestServer, repo: &str, reference: &str) -> RequestBuilder {
    anonymous(server, repo, reference).basic_auth(ADMIN, Some(PASSWORD))
}

/// The status and the JSON body of the response to `request`. A delete that
/// goes on waiting for something fails the test.
async fn send(request: RequestBuilder) -> (StatusCode, Value) {
    let response = timeout(Duration::from_secs(30), request.send()).await;
    let response = response.expect("the delete was held up").unwrap();
    let status = response.status();
    assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
    let body: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    (status, body)
}

/// The answer to a delete that took `tags` and `manifests` out.
fn deleted(tags: u64, manifests: u64) -> (StatusCode, Value) {
    (
        StatusCode::OK,
        json!({"tags": tags, "manifests": manifests}),
    )
}

fn refused(status: StatusCode, message: &str) -> (StatusCode, Value) {
    (status, json!({"error": message}))
}

#[sqlx::test(migrations = false)]
async fn deletes_a_tag_and_leaves_what_it_named(db: PgPool) {
    let server = TestServer::start(&db).await;
    let child = manifest(1);
    let listed = push_untagged(&server, REPO, &child).await;
    let listing = index(&[&child]);
    let digest = push(&server, REPO, "v1", &listing).await;
    push(&server, REPO, "latest", &listing).await;
    let signature = push_untagged(&server, REPO, &referrer(2, &listing)).await;
    let everything = sorted([listed, digest.clone(), signature]);

    assert_eq!(send(as_admin(&server, REPO, "v1")).await, deleted(1, 0));
    assert_eq!(tags(&db, REPO).await, ["latest"]);
    assert_eq!(manifests(&db, REPO).await, everything);
    assert_eq!(send(as_admin(&server, REPO, "latest")).await, deleted(1, 0));
    assert_eq!(tags(&db, REPO).await, [""; 0]);
    assert_eq!(manifests(&db, REPO).await, everything);

    let event = |tag: &str| {
        let (kind, tag) = ("tag.delete".to_owned(), Some(tag.to_owned()));
        (kind, tag, digest.clone(), Some(ADMIN.to_owned()), json!({}))
    };
    assert_eq!(
        deletions(&db, REPO).await,
        [event("v1"), event("latest")],
        "each delete appends one event"
    );
    assert_eq!(
        send(as_admin(&server, REPO, "v1")).await,
        refused(StatusCode::NOT_FOUND, "no such tag")
    );
    assert_eq!(deletions(&db, REPO).await.len(), 2);
}

#[sqlx::test(migrations = false)]
async fn deletes_a_manifest_with_what_it_alone_kept(db: PgPool) {
    let server = TestServer::start(&db).await;
    let untagged = async |manifest: &[u8]| push_untagged(&server, REPO, manifest).await;

    // What nothing but the image keeps.
    let (amd64, arm64, nested) = (manifest(1), manifest(2), manifest(3));
    let inner = index(&[&nested]);
    let mut gone = Vec::new();
    for manifest in [&amd64, &arm64, &nested, &inner] {
        gone.push(untagged(manifest).await);
    }
    let sbom = referrer(4, &amd64);
    gone.push(untagged(&sbom).await);
    gone.push(untagged(&referrer(5, &sbom)).await);

    // What the image lists too, and something else keeps.
    let (tagged, shared) = (manifest(6), manifest(7));
    let subject = manifest(8);
    let attached = referrer(9, &subject);
    let mut kept = vec![
        push(&server, REPO, "base", &tagged).await,
        untagged(&shared).await,
        push(&server, REPO, "subject", &subject).await,
        untagged(&attached).await,
        untagged(&referrer(10, &shared)).await,
    ];
    kept.push(push(&server, REPO, "other", &index(&[&shared])).await);

    let image = index(&[&amd64, &arm64, &inner, &tagged, &shared, &attached]);
    let digest = push(&server, REPO, "v1", &image).await;
    push(&server, REPO, "latest", &image).await;
    let signature = referrer(11, &image);
    gone.push(untagged(&signature).await);
    gone.push(untagged(&referrer(12, &signature)).await);
    let tagged_signature = referrer(13, &image);
    kept.push(push(&server, REPO, "signed", &tagged_signature).await);

    // What the image has nothing to do with, and an index that lists it.
    kept.push(untagged(&manifest(14)).await);
    kept.push(untagged(&referrer(15, &manifest(16))).await);
    kept.push(push(&server, REPO, "outer", &index(&[&image])).await);
    for manifest in [&amd64, &sbom] {
        push_untagged(&server, "library/copy", manifest).await;
    }

    let removed = send(as_admin(&server, REPO, &digest)).await;
    assert_eq!(removed, deleted(2, 1 + gone.len() as u64));
    kept.sort();
    assert_eq!(manifests(&db, REPO).await, kept);
    assert_eq!(
        tags(&db, REPO).await,
        ["base", "other", "outer", "signed", "subject"]
    );
    assert_eq!(manifests(&db, "library/copy").await.len(), 2);

    let recorded = deletions(&db, REPO).await;
    let (named, along) = recorded.split_at(3);
    let actor = || Some(ADMIN.to_owned());
    let event = |kind: &str, tag: Option<&str>, detail: Value| {
        let tag = tag.map(str::to_owned);
        (kind.to_owned(), tag, digest.clone(), actor(), detail)
    };
    let mut named = named.to_vec();
    named[..2].sort_by(|a, b| a.1.cmp(&b.1));
    assert_eq!(
        named,
        [
            event("tag.delete", Some("latest"), json!({})),
            event("tag.delete", Some("v1"), json!({})),
            event("manifest.delete", None, json!({})),
        ]
    );
    let mut along = along.to_vec();
    along.sort_by(|a, b| a.2.cmp(&b.2));
    gone.sort();
    let with_image = gone.into_iter().map(|gone| {
        let kind = "manifest.delete".to_owned();
        (kind, None, gone, actor(), json!({"with": digest}))
    });
    assert_eq!(along, with_image.collect::<Vec<_>>());

    assert_eq!(
        send(as_admin(&server, REPO, &digest)).await,
        refused(StatusCode::NOT_FOUND, "no such manifest")
    );
}

#[sqlx::test(migrations = false)]
async fn deletes_a_listed_manifest_and_leaves_the_index(db: PgPool) {
    let server = TestServer::start(&db).await;
    let (first, second) = (manifest(1), manifest(2));
    let digest = push_untagged(&server, REPO, &first).await;
    let sibling = push_untagged(&server, REPO, &second).await;
    push_untagged(&server, REPO, &referrer(3, &first)).await;
    let listing = push(&server, REPO, "v1", &index(&[&first, &second])).await;

    assert_eq!(send(as_admin(&server, REPO, &digest)).await, deleted(0, 2));
    assert_eq!(manifests(&db, REPO).await, sorted([sibling, listing]));
    assert_eq!(tags(&db, REPO).await, ["v1"]);
}

#[sqlx::test(migrations = false)]
async fn keeps_a_manifest_that_a_push_is_about_to_name(db: PgPool) {
    let server = TestServer::start(&db).await;
    let child = manifest(1);
    for (repo, pushed) in [
        ("library/listed", index(&[&child])),
        ("library/tagged", child.clone()),
    ] {
        let held = push_untagged(&server, repo, &child).await;
        push_untagged(&server, repo, &manifest(2)).await;
        let image = push(&server, repo, "v1", &index(&[&child, &manifest(2)])).await;
        push(&server, repo, "next", &manifest(3)).await;

        // The push stops once it holds the manifest: it waits for the tag.
        let mut tx = db.begin().await.unwrap();
        sqlx::query!("SELECT FROM tags WHERE name = 'next' FOR UPDATE")
            .execute(&mut *tx)
            .await
            .unwrap();
        let delete = async {
            held_up(&db).await;
            let answer = send(as_admin(&server, repo, &image)).await;
            tx.commit().await.unwrap();
            answer
        };
        let (response, answer) = tokio::join!(put(&server, repo, "next", &pushed), delete);
        assert_eq!(response.status(), StatusCode::CREATED, "{repo}");
        assert_eq!(answer, deleted(1, 2), "{repo}");
        assert_eq!(
            manifests(&db, repo).await,
            {
                let mut left = vec![held, sha256(&manifest(3)), sha256(&pushed)];
                left.sort();
                left.dedup();
                left
            },
            "{repo}"
        );
    }
}

#[sqlx::test(migrations = false)]
async fn deletes_what_two_manifests_kept_that_are_deleted_at_once(db: PgPool) {
    let server = TestServer::start(&db).await;
    let shared = manifest(1);
    push_untagged(&server, REPO, &shared).await;
    let first = index(&[&shared]);
    push(&server, REPO, "v1", &first).await;
    push_untagged(&server, REPO, &manifest(2)).await;
    let second = push(&server, REPO, "v2", &index(&[&shared, &manifest(2)])).await;

    let mut tx = db.begin().await.unwrap();
    let repo = RepoName::parse(REPO).unwrap();
    let digest = Digest::parse(&sha256(&first)).unwrap();
    let removed = removal::delete_with_kept(&mut tx, None, &repo, &digest).await;
    let alone = Removed {
        tags: 1,
        manifests: 1,
    };
    assert_eq!(removed.unwrap(), Some(alone));
    let commit = async {
        held_up(&db).await;
        tx.commit().await.unwrap();
    };
    let (answer, ()) = tokio::join!(send(as_admin(&server, REPO, &second)), commit);
    assert_eq!(answer, deleted(1, 3));
    assert_eq!(manifests(&db, REPO).await, [""; 0]);
}

#[sqlx::test(migrations = false)]
async fn deletes_for_who_may_delete_in_the_namespace(db: PgPool) {
    let server = TestServer::start(&db).await;
    let team = namespace(&db, "team/", "private").await;
    let public = namespace(&db, "public/", "public").await;
    let mut tokens = Vec::new();
    for (name, perms) in [
        ("guest", &[][..]),
        ("cleaner", &["delete"]),
        ("reader", &["pull"]),
        ("ci", &["push"]),
        ("ops", &["pull", "delete"]),
    ] {
        let robot = robot(&db, name, false).await;
        if !perms.is_empty() {
            grant(&db, team, &robot, perms).await;
        }
        if name == "cleaner" {
            grant(&db, public, &robot, perms).await;
        }
        tokens.push(token(&db, &robot, None).await);
    }
    let [guest, cleaner, reader, ci, ops] = tokens.try_into().unwrap();
    for repo in ["team/app", "team/tool", "public/app"] {
        push(&server, repo, "v1", &manifest(1)).await;
        push(&server, repo, "v2", &manifest(2)).await;
    }
    let digest = sha256(&manifest(1));

    let unknown = refused(StatusCode::NOT_FOUND, "no such repository");
    let forbidden = refused(
        StatusCode::FORBIDDEN,
        "only a principal with the permission to delete in the namespace may do this",
    );
    for reference in ["v1", &digest, "missing"] {
        for (repo, token, expected) in [
            ("team/app", &guest, &unknown),
            ("team/other", &guest, &unknown),
            ("team/app", &reader, &forbidden),
            ("team/app", &ci, &forbidden),
            ("public/app", &guest, &forbidden),
            ("public/app", &ops, &forbidden),
            ("team/other", &ops, &unknown),
            ("team/other", &cleaner, &unknown),
            ("team/other", &reader, &unknown),
        ] {
            let request = anonymous(&server, repo, reference).bearer_auth(token.expose());
            let answer = send(request).await;
            assert_eq!(&answer, expected, "{repo} {reference}");
        }
        for repo in ["team/app", "public/app", "team/other"] {
            let (status, _) = send(anonymous(&server, repo, reference)).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{repo} {reference}");
        }
    }
    for repo in ["team/app", "public/app"] {
        assert_eq!(tags(&db, repo).await, ["v1", "v2"], "{repo}");
        assert_eq!(deletions(&db, repo).await, [], "{repo}");
    }

    let missing = sha256(&manifest(3));
    for (repo, name, token) in [
        ("team/app", "ops", &ops),
        ("team/tool", "cleaner", &cleaner),
        ("public/app", "cleaner", &cleaner),
    ] {
        let delete = async |reference: &str| {
            send(anonymous(&server, repo, reference).bearer_auth(token.expose())).await
        };
        for (reference, message) in [
            ("missing", "no such tag"),
            (&missing, "no such manifest"),
            ("a:b", "no such manifest"),
        ] {
            let expected = refused(StatusCode::NOT_FOUND, message);
            assert_eq!(delete(reference).await, expected, "{repo} {reference}");
        }
        assert_eq!(delete("v2").await, deleted(1, 0), "{repo}");
        assert_eq!(delete(&digest).await, deleted(1, 1), "{repo}");
        let recorded = deletions(&db, repo).await.into_iter();
        let actors: Vec<_> = recorded.map(|(kind, .., actor, _)| (kind, actor)).collect();
        let event = |kind: &str| (kind.to_owned(), Some(name.to_owned()));
        assert_eq!(
            actors,
            [
                event("tag.delete"),
                event("tag.delete"),
                event("manifest.delete")
            ],
            "{repo}"
        );
    }
}

#[sqlx::test(migrations = false)]
async fn deletes_for_a_browser_that_sends_the_header(db: PgPool) {
    let server = TestServer::start(&db).await;
    push(&server, REPO, "v1", &manifest(1)).await;
    let sign_in = client()
        .post(format!("{}/auth/session", server.url))
        .header("X-Shelter-CSRF", "1")
        .header("Content-Type", "application/json")
        .body(json!({"name": ADMIN, "password": PASSWORD}).to_string());
    let response = sign_in.send().await.unwrap();
    let cookie = response.headers()[SET_COOKIE].to_str().unwrap();
    let cookie = cookie.split(';').next().unwrap().to_owned();
    let request = || anonymous(&server, REPO, "v1").header(COOKIE, &cookie);

    let (status, body) = send(request()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body["error"].as_str().unwrap().contains("X-Shelter-CSRF"));
    assert_eq!(tags(&db, REPO).await, ["v1"]);
    let answer = send(request().header("X-Shelter-CSRF", "1")).await;
    assert_eq!(answer, deleted(1, 0));
}

#[sqlx::test(migrations = false)]
async fn deletes_nothing_at_the_paths_that_are_only_read(db: PgPool) {
    let server = TestServer::start(&db).await;
    let digest = push(&server, REPO, "v1", &manifest(1)).await;
    for path in [
        REPO.to_owned(),
        format!("{REPO}/-/tags"),
        format!("{REPO}/-/manifests/{digest}/config"),
    ] {
        let url = format!("{}/api/v1/repositories/{path}", server.url);
        let request = client().delete(url).basic_auth(ADMIN, Some(PASSWORD));
        let response = request.send().await.unwrap();
        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED, "{path}");
        assert_eq!(response.headers()[ALLOW], "GET,HEAD", "{path}");
    }
    assert_eq!(tags(&db, REPO).await, ["v1"]);
}

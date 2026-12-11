//! Manifests: pushing them by tag and by digest, reading them back, and
//! deleting them and their tags.

use std::io;

use bytes::Bytes;
use futures_util::stream;
use reqwest::header::{ACCEPT, CONTENT_LENGTH, CONTENT_TYPE, LOCATION};
use reqwest::{Body, Method, Response, StatusCode};
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::common::{
    TestServer, client, content, events, failure, held_up, push_blob, sha256, sha512, sweep,
};

const REPO: &str = "library/app";
const OTHER: &str = "library/other";

const OCI_MANIFEST: &str = "application/vnd.oci.image.manifest.v1+json";
const OCI_INDEX: &str = "application/vnd.oci.image.index.v1+json";
const DOCKER_MANIFEST: &str = "application/vnd.docker.distribution.manifest.v2+json";
const DOCKER_LIST: &str = "application/vnd.docker.distribution.manifest.list.v2+json";
const OCI_CONFIG: &str = "application/vnd.oci.image.config.v1+json";
const OCI_LAYER: &str = "application/vnd.oci.image.layer.v1.tar+gzip";
const FOREIGN_LAYER: &str = "application/vnd.oci.image.layer.nondistributable.v1.tar+gzip";

const MAX_SIZE: usize = 4 * 1024 * 1024;

/// The descriptor of a blob that no test has pushed.
fn absent(media_type: &str, seed: u32) -> Value {
    let data = content(seed, 500);
    json!({"mediaType": media_type, "digest": sha256(&data), "size": data.len()})
}

/// Pushes a blob of its own to repository `repo` and returns its
/// descriptor.
async fn blob(server: &TestServer, repo: &str, media_type: &str, seed: u32) -> Value {
    let data = content(seed, 500);
    push_blob(server, repo, &sha256(&data), &data).await;
    absent(media_type, seed)
}

/// An image manifest of the blobs that the descriptors name.
fn image(config: &Value, layers: &[Value]) -> Vec<u8> {
    let manifest = json!({
        "schemaVersion": 2,
        "mediaType": OCI_MANIFEST,
        "config": config,
        "layers": layers,
    });
    manifest.to_string().into_bytes()
}

/// Pushes a config and a layer to repository `repo` and returns an image
/// manifest of them.
async fn image_in(server: &TestServer, repo: &str, seed: u32) -> Vec<u8> {
    let config = blob(server, repo, OCI_CONFIG, seed).await;
    let layer = blob(server, repo, OCI_LAYER, seed + 1000).await;
    image(&config, &[layer])
}

/// The descriptor of a manifest.
fn descriptor(manifest: &[u8]) -> Value {
    let media_type = serde_json::from_slice::<Value>(manifest).unwrap()["mediaType"].clone();
    json!({"mediaType": media_type, "digest": sha256(manifest), "size": manifest.len()})
}

/// An index of `manifests`.
fn index(manifests: &[&[u8]]) -> Vec<u8> {
    let manifests: Vec<Value> = manifests.iter().map(|raw| descriptor(raw)).collect();
    let index = json!({"schemaVersion": 2, "mediaType": OCI_INDEX, "manifests": manifests});
    index.to_string().into_bytes()
}

/// `manifest` with `value` at `key`.
fn with(manifest: &[u8], key: &str, value: Value) -> Vec<u8> {
    let mut manifest: Value = serde_json::from_slice(manifest).unwrap();
    manifest[key] = value;
    manifest.to_string().into_bytes()
}

fn digest_of(descriptor: &Value) -> &str {
    descriptor["digest"].as_str().unwrap()
}

async fn put_as(
    server: &TestServer,
    repo: &str,
    reference: &str,
    content_type: &str,
    manifest: impl Into<Body>,
) -> Response {
    let url = format!("{}/v2/{repo}/manifests/{reference}", server.url);
    let request = client().put(url).header(CONTENT_TYPE, content_type);
    request.body(manifest).send().await.unwrap()
}

/// Pushes a manifest with the `Content-Type` that its `mediaType` names.
async fn put(server: &TestServer, repo: &str, reference: &str, manifest: &[u8]) -> Response {
    let media_type = descriptor(manifest)["mediaType"].clone();
    let media_type = media_type.as_str().unwrap();
    put_as(server, repo, reference, media_type, manifest.to_vec()).await
}

/// Pushes a manifest that the registry has to take, and returns its
/// SHA-256 digest.
async fn push(server: &TestServer, repo: &str, reference: &str, manifest: &[u8]) -> String {
    let response = put(server, repo, reference, manifest).await;
    assert_eq!(response.status(), StatusCode::CREATED, "{reference}");
    sha256(manifest)
}

async fn request(server: &TestServer, method: Method, repo: &str, reference: &str) -> Response {
    let url = format!("{}/v2/{repo}/manifests/{reference}", server.url);
    client().request(method, url).send().await.unwrap()
}

async fn get_accepting(server: &TestServer, reference: &str, accept: &[&str]) -> Response {
    let url = format!("{}/v2/{REPO}/manifests/{reference}", server.url);
    let mut request = client().get(url);
    for accept in accept {
        request = request.header(ACCEPT, *accept);
    }
    request.send().await.unwrap()
}

/// The manifest that `reference` names in repository `repo`, if the
/// registry serves one.
async fn served(server: &TestServer, repo: &str, reference: &str) -> Option<Vec<u8>> {
    let response = request(server, Method::GET, repo, reference).await;
    if response.status() == StatusCode::NOT_FOUND {
        return None;
    }
    assert_eq!(response.status(), StatusCode::OK);
    Some(response.bytes().await.unwrap().to_vec())
}

/// The blobs that the database says manifest `digest` uses.
async fn blobs_of(db: &PgPool, repo: &str, digest: &str) -> Vec<String> {
    sqlx::query_scalar!(
        "SELECT manifest_blobs.blob
         FROM manifest_blobs JOIN repos ON repos.id = manifest_blobs.repo_id
         WHERE repos.name = $1 AND manifest_blobs.manifest = $2
         ORDER BY manifest_blobs.blob",
        repo,
        digest
    )
    .fetch_all(db)
    .await
    .unwrap()
}

/// The manifests that the database says index `digest` lists.
async fn children_of(db: &PgPool, repo: &str, digest: &str) -> Vec<String> {
    sqlx::query_scalar!(
        "SELECT manifest_children.child
         FROM manifest_children JOIN repos ON repos.id = manifest_children.repo_id
         WHERE repos.name = $1 AND manifest_children.parent = $2
         ORDER BY manifest_children.child",
        repo,
        digest
    )
    .fetch_all(db)
    .await
    .unwrap()
}

/// The tags of repository `repo` and the manifests they name.
async fn tags(db: &PgPool, repo: &str) -> Vec<(String, String)> {
    let tags = sqlx::query!(
        "SELECT tags.name, tags.manifest
         FROM tags JOIN repos ON repos.id = tags.repo_id
         WHERE repos.name = $1
         ORDER BY tags.name",
        repo
    )
    .fetch_all(db)
    .await
    .unwrap();
    tags.into_iter()
        .map(|tag| (tag.name, tag.manifest))
        .collect()
}

/// The numbers of repositories, of manifests and of events that the
/// database has. A push that is refused changes none of them.
async fn counts(db: &PgPool) -> (i64, i64, i64) {
    let row = sqlx::query!(
        r#"SELECT (SELECT count(*) FROM repos) AS "repos!",
                  (SELECT count(*) FROM manifests) AS "manifests!",
                  (SELECT count(*) FROM events) AS "events!""#
    )
    .fetch_one(db)
    .await
    .unwrap();
    (row.repos, row.manifests, row.events)
}

fn sorted<const N: usize>(digests: [&str; N]) -> Vec<String> {
    let mut digests = digests.map(str::to_owned).to_vec();
    digests.sort();
    digests
}

fn event(kind: &str, tag: Option<&str>, digest: &str) -> (String, Option<String>, Option<String>) {
    (
        kind.to_owned(),
        tag.map(str::to_owned),
        Some(digest.to_owned()),
    )
}

#[sqlx::test(migrations = false)]
async fn serves_a_manifest_as_the_bytes_that_were_pushed(db: PgPool) {
    let server = TestServer::start(&db).await;
    let manifest = image_in(&server, REPO, 1).await;
    let manifest = with(&manifest, "org.example.field", json!({"kept": [1, 2]}));
    let manifest = [b"  ", &manifest[..], b"\n\n"].concat();
    let digest = sha256(&manifest);

    let response = put(&server, REPO, "v1", &manifest).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let headers = response.headers();
    let location = format!("/v2/{REPO}/manifests/{digest}");
    assert_eq!(headers[LOCATION], location.as_str());
    assert_eq!(headers["docker-content-digest"], digest.as_str());
    assert_eq!(headers["docker-distribution-api-version"], "registry/2.0");
    assert!(!headers.contains_key("oci-subject"));
    assert!(response.bytes().await.unwrap().is_empty());

    for reference in ["v1", &digest] {
        for method in [Method::GET, Method::HEAD] {
            let response = request(&server, method.clone(), REPO, reference).await;
            assert_eq!(response.status(), StatusCode::OK, "{reference}");
            let headers = response.headers();
            assert_eq!(headers[CONTENT_TYPE], OCI_MANIFEST);
            assert_eq!(headers[CONTENT_LENGTH], manifest.len().to_string().as_str());
            assert_eq!(headers["docker-content-digest"], digest.as_str());
            assert_eq!(headers["docker-distribution-api-version"], "registry/2.0");

            let body = response.bytes().await.unwrap();
            if method == Method::GET {
                assert!(body == manifest, "{reference}");
            } else {
                assert!(body.is_empty());
            }
        }
    }
    let response = client().get(format!("{}{location}", server.url));
    let response = response.send().await.unwrap();
    assert!(response.bytes().await.unwrap() == manifest);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn takes_a_manifest_by_its_digest_of_either_algorithm(db: PgPool) {
    let server = TestServer::start(&db).await;
    let manifest = image_in(&server, REPO, 2).await;

    for digest in [sha256(&manifest), sha512(&manifest)] {
        let response = put(&server, REPO, &digest, &manifest).await;
        assert_eq!(response.status(), StatusCode::CREATED);
        let location = format!("/v2/{REPO}/manifests/{digest}");
        assert_eq!(response.headers()[LOCATION], location.as_str());
        assert_eq!(response.headers()["docker-content-digest"], digest.as_str());

        let response = request(&server, Method::GET, REPO, &digest).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["docker-content-digest"], digest.as_str());
        assert!(response.bytes().await.unwrap() == manifest);
    }
    let with_tags = format!("{}?tag=v1&tag=latest", sha256(&manifest));
    let response = put(&server, REPO, &with_tags, &manifest).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    assert!(!response.headers().contains_key("oci-tag"));
    assert!(tags(&db, REPO).await.is_empty());
    assert!(events(&db, REPO).await.is_empty());

    let before = counts(&db).await;
    let other = with(
        &manifest,
        "annotations",
        json!({"org.example.key": "value"}),
    );
    for digest in [sha256(&manifest), sha512(&manifest)] {
        let response = put(&server, REPO, &digest, &other).await;
        assert_eq!(
            failure(response).await,
            (StatusCode::BAD_REQUEST, "DIGEST_INVALID".to_owned())
        );
    }
    assert_eq!(counts(&db).await, before);
    assert_eq!(served(&server, REPO, &sha256(&other)).await, None);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn stores_the_types_of_manifest_that_clients_push(db: PgPool) {
    let server = TestServer::start(&db).await;
    let oci = image_in(&server, REPO, 3).await;
    let docker = with(&oci, "mediaType", json!(DOCKER_MANIFEST));
    let oci_index = index(&[&oci, &docker]);
    let docker_list = with(&oci_index, "mediaType", json!(DOCKER_LIST));

    for (manifest, media_type) in [
        (&oci, OCI_MANIFEST),
        (&docker, DOCKER_MANIFEST),
        (&oci_index, OCI_INDEX),
        (&docker_list, DOCKER_LIST),
    ] {
        let digest = push(&server, REPO, &sha256(manifest), manifest).await;
        let response = request(&server, Method::GET, REPO, &digest).await;
        assert_eq!(response.headers()[CONTENT_TYPE], media_type);
    }

    let mut untyped: Value = serde_json::from_slice(&oci).unwrap();
    untyped.as_object_mut().unwrap().remove("mediaType");
    let untyped = untyped.to_string().into_bytes();
    let content_type = format!("{DOCKER_MANIFEST}; charset=utf-8");
    let response = put_as(&server, REPO, "untyped", &content_type, untyped.clone()).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let response = request(&server, Method::GET, REPO, "untyped").await;
    assert_eq!(response.headers()[CONTENT_TYPE], DOCKER_MANIFEST);
    assert!(response.bytes().await.unwrap() == untyped);

    let before = counts(&db).await;
    let schema1 = "application/vnd.docker.distribution.manifest.v1+prettyjws";
    for (content_type, manifest) in [
        (DOCKER_MANIFEST, &oci),
        (OCI_INDEX, &oci),
        (OCI_MANIFEST, &oci_index),
        (schema1, &untyped),
        ("application/json", &untyped),
        (OCI_MANIFEST, &b"{\"schemaVersion\": 2".to_vec()),
        (OCI_MANIFEST, &with(&oci, "schemaVersion", json!(1))),
        (OCI_MANIFEST, &with(&oci, "manifests", json!([]))),
        (OCI_MANIFEST, &with(&oci, "config", json!({"size": 2}))),
    ] {
        let response = put_as(&server, REPO, "refused", content_type, manifest.clone()).await;
        assert_eq!(
            failure(response).await,
            (StatusCode::BAD_REQUEST, "MANIFEST_INVALID".to_owned()),
            "{content_type}"
        );
    }
    assert_eq!(counts(&db).await, before);
    assert_eq!(served(&server, REPO, "refused").await, None);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn refuses_a_manifest_of_blobs_that_the_repository_does_not_have(db: PgPool) {
    let server = TestServer::start(&db).await;
    let config = blob(&server, OTHER, OCI_CONFIG, 4).await;
    let layer = blob(&server, OTHER, OCI_LAYER, 5).await;
    let pushed_nowhere = absent(OCI_LAYER, 6);
    let manifest = image(&config, &[layer.clone(), pushed_nowhere.clone()]);
    let before = counts(&db).await;

    let response = put(&server, REPO, "v1", &manifest).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    assert_eq!(body["errors"][0]["code"], "MANIFEST_BLOB_UNKNOWN");
    let message = body["errors"][0]["message"].as_str().unwrap();
    let missing = sorted([
        digest_of(&config),
        digest_of(&layer),
        digest_of(&pushed_nowhere),
    ]);
    assert!(message.contains(&missing[0]), "{message}");
    assert!(message.contains("2 more"), "{message}");
    assert_eq!(counts(&db).await, before);

    blob(&server, REPO, OCI_CONFIG, 4).await;
    blob(&server, REPO, OCI_LAYER, 5).await;
    let before = counts(&db).await;
    let response = put(&server, REPO, "v1", &manifest).await;
    assert_eq!(
        failure(response).await,
        (StatusCode::BAD_REQUEST, "MANIFEST_BLOB_UNKNOWN".to_owned())
    );
    assert_eq!(counts(&db).await, before);
    assert_eq!(served(&server, REPO, "v1").await, None);

    blob(&server, REPO, OCI_LAYER, 6).await;
    let digest = push(&server, REPO, "v1", &manifest).await;
    assert_eq!(blobs_of(&db, REPO, &digest).await, missing);

    let twice = image(&config, &[layer.clone(), layer.clone(), config.clone()]);
    let digest = push(&server, REPO, "twice", &twice).await;
    assert_eq!(
        blobs_of(&db, REPO, &digest).await,
        sorted([digest_of(&config), digest_of(&layer)])
    );
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn refuses_an_index_of_manifests_that_the_repository_does_not_have(db: PgPool) {
    let server = TestServer::start(&db).await;
    let first = image_in(&server, REPO, 7).await;
    let second = image_in(&server, OTHER, 8).await;
    let first_digest = push(&server, REPO, &sha256(&first), &first).await;
    let second_digest = push(&server, OTHER, &sha256(&second), &second).await;
    let listing = index(&[&first, &second]);
    let before = counts(&db).await;

    let response = put(&server, REPO, "multi", &listing).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    assert_eq!(body["errors"][0]["code"], "MANIFEST_BLOB_UNKNOWN");
    let message = body["errors"][0]["message"].as_str().unwrap();
    assert!(message.contains(&second_digest), "{message}");
    assert!(!message.contains("more"), "{message}");
    assert_eq!(counts(&db).await, before);

    image_in(&server, REPO, 8).await;
    push(&server, REPO, &second_digest, &second).await;
    let digest = push(&server, REPO, "multi", &listing).await;
    assert_eq!(
        children_of(&db, REPO, &digest).await,
        sorted([&first_digest, &second_digest])
    );
    assert!(blobs_of(&db, REPO, &digest).await.is_empty());

    let nested = index(&[&listing, &first]);
    let nested_digest = push(&server, REPO, "nested", &nested).await;
    assert_eq!(
        children_of(&db, REPO, &nested_digest).await,
        sorted([&digest, &first_digest])
    );
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn creates_the_repository_of_a_manifest_that_needs_nothing(db: PgPool) {
    let server = TestServer::start(&db).await;
    let empty = index(&[]);
    assert_eq!(counts(&db).await, (0, 0, 0));

    let digest = push(&server, REPO, "empty", &empty).await;
    assert_eq!(counts(&db).await, (1, 1, 1));
    assert_eq!(served(&server, REPO, &digest).await, Some(empty));
}

#[sqlx::test(migrations = false)]
async fn needs_no_layer_that_names_where_else_to_fetch_it(db: PgPool) {
    let server = TestServer::start(&db).await;
    let config = blob(&server, REPO, OCI_CONFIG, 9).await;
    let layer = blob(&server, REPO, OCI_LAYER, 10).await;
    let urls = json!(["https://layers.example.com/layer"]);
    let mut elsewhere = absent(FOREIGN_LAYER, 11);
    elsewhere["urls"] = urls.clone();
    let mut pushed_too = blob(&server, REPO, FOREIGN_LAYER, 12).await;
    pushed_too["urls"] = urls.clone();
    let manifest = image(&config, &[layer.clone(), elsewhere, pushed_too.clone()]);

    let digest = push(&server, REPO, "v1", &manifest).await;
    assert_eq!(
        blobs_of(&db, REPO, &digest).await,
        sorted([
            digest_of(&config),
            digest_of(&layer),
            digest_of(&pushed_too)
        ])
    );

    blob(&server, REPO, FOREIGN_LAYER, 11).await;
    push(&server, REPO, "v1", &manifest).await;
    assert_eq!(blobs_of(&db, REPO, &digest).await.len(), 4);

    let mut plain = absent(OCI_LAYER, 13);
    plain["urls"] = urls;
    let without_urls = absent(FOREIGN_LAYER, 14);
    for layer in [plain, without_urls] {
        let response = put(&server, REPO, "v2", &image(&config, &[layer])).await;
        assert_eq!(
            failure(response).await,
            (StatusCode::BAD_REQUEST, "MANIFEST_BLOB_UNKNOWN".to_owned())
        );
    }
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn takes_note_of_a_subject_that_it_may_not_have(db: PgPool) {
    let server = TestServer::start(&db).await;
    let artifact_type = "application/vnd.example.signature";
    let subject = image_in(&server, REPO, 15).await;
    let subject_digest = sha256(&subject);
    let plain = image_in(&server, REPO, 16).await;
    let plain = with(&plain, "subject", descriptor(&subject));
    let typed = with(&plain, "artifactType", json!(artifact_type));
    let listing = with(&index(&[]), "subject", descriptor(&subject));
    let typed_listing = with(&listing, "artifactType", json!(artifact_type));

    for (manifest, expected_type) in [
        (&plain, Some(OCI_CONFIG)),
        (&typed, Some(artifact_type)),
        (&listing, None),
        (&typed_listing, Some(artifact_type)),
    ] {
        let digest = sha256(manifest);
        let response = put(&server, REPO, &digest, manifest).await;
        assert_eq!(response.status(), StatusCode::CREATED);
        assert_eq!(response.headers()["oci-subject"], subject_digest.as_str());

        let stored = sqlx::query!(
            "SELECT artifact_type, subject FROM manifests WHERE digest = $1",
            digest
        )
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!(stored.subject.as_deref(), Some(subject_digest.as_str()));
        assert_eq!(stored.artifact_type.as_deref(), expected_type);
    }
    assert_eq!(served(&server, REPO, &subject_digest).await, None);

    let digest = push(&server, REPO, &subject_digest, &subject).await;
    let stored = sqlx::query!(
        "SELECT artifact_type, subject FROM manifests WHERE digest = $1",
        digest
    )
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(stored.subject, None);
    assert_eq!(stored.artifact_type.as_deref(), Some(OCI_CONFIG));

    let mut sha384 = descriptor(&subject);
    sha384["digest"] = json!(format!("sha384:{}", "0".repeat(96)));
    let response = put(&server, REPO, "v1", &with(&plain, "subject", sha384)).await;
    assert_eq!(
        failure(response).await,
        (StatusCode::BAD_REQUEST, "MANIFEST_INVALID".to_owned())
    );
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn names_a_manifest_by_a_tag_and_moves_the_tag(db: PgPool) {
    let server = TestServer::start(&db).await;
    let first = image_in(&server, REPO, 17).await;
    let second = image_in(&server, REPO, 18).await;
    let pushes = async || {
        let row = sqlx::query!(
            r#"SELECT (extract(epoch FROM repos.last_push_at) * 1000000)::bigint AS "repo!",
                      (extract(epoch FROM tags.pushed_at) * 1000000)::bigint AS "tag?"
               FROM repos LEFT JOIN tags ON tags.repo_id = repos.id AND tags.name = 'latest'
               WHERE repos.name = $1"#,
            REPO
        );
        let row = row.fetch_one(&db).await.unwrap();
        (row.repo, row.tag)
    };
    let (created, _) = pushes().await;

    let first_digest = push(&server, REPO, "latest", &first).await;
    assert_eq!(served(&server, REPO, "latest").await, Some(first.clone()));
    let (first_push, first_tagged) = pushes().await;
    assert!(first_push > created);

    let second_digest = push(&server, REPO, "latest", &second).await;
    assert_eq!(served(&server, REPO, "latest").await, Some(second.clone()));
    assert_eq!(served(&server, REPO, &first_digest).await, Some(first));
    assert_eq!(
        tags(&db, REPO).await,
        [("latest".to_owned(), second_digest.clone())]
    );
    let (second_push, second_tagged) = pushes().await;
    assert!(second_push > first_push);
    assert!(second_tagged > first_tagged);

    push(&server, REPO, "latest", &second).await;
    push(&server, REPO, "v2", &second).await;
    push(&server, REPO, &second_digest, &second).await;
    assert_eq!(
        tags(&db, REPO).await,
        [
            ("latest".to_owned(), second_digest.clone()),
            ("v2".to_owned(), second_digest.clone())
        ]
    );
    assert_eq!(
        events(&db, REPO).await,
        [
            event("tag.push", Some("latest"), &first_digest),
            event("tag.push", Some("latest"), &second_digest),
            event("tag.push", Some("latest"), &second_digest),
            event("tag.push", Some("v2"), &second_digest),
        ]
    );
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn gives_a_manifest_its_references_back_when_it_is_pushed_again(db: PgPool) {
    let server = TestServer::start(&db).await;
    let config = blob(&server, REPO, OCI_CONFIG, 19).await;
    let layer = blob(&server, REPO, OCI_LAYER, 20).await;
    let manifest = image(&config, std::slice::from_ref(&layer));
    let digest = push(&server, REPO, "v1", &manifest).await;
    let listing = index(&[&manifest]);
    let listing_digest = push(&server, REPO, "multi", &listing).await;
    let pushed_at = async || {
        let pushed_at = sqlx::query_scalar!(
            r#"SELECT (extract(epoch FROM pushed_at) * 1000000)::bigint AS "pushed_at!"
               FROM manifests WHERE digest = $1"#,
            digest
        );
        pushed_at.fetch_one(&db).await.unwrap()
    };
    let first_push = pushed_at().await;

    let url = format!("{}/v2/{REPO}/blobs/{}", server.url, digest_of(&layer));
    let response = client().delete(url).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(blobs_of(&db, REPO, &digest).await, [digest_of(&config)]);

    let response = put(&server, REPO, "v1", &manifest).await;
    assert_eq!(
        failure(response).await,
        (StatusCode::BAD_REQUEST, "MANIFEST_BLOB_UNKNOWN".to_owned())
    );
    assert_eq!(served(&server, REPO, "v1").await, Some(manifest.clone()));
    assert_eq!(pushed_at().await, first_push);

    blob(&server, REPO, OCI_LAYER, 20).await;
    push(&server, REPO, &digest, &manifest).await;
    assert_eq!(
        blobs_of(&db, REPO, &digest).await,
        sorted([digest_of(&config), digest_of(&layer)])
    );
    assert!(pushed_at().await > first_push);

    let response = request(&server, Method::DELETE, REPO, &digest).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert!(children_of(&db, REPO, &listing_digest).await.is_empty());
    push(&server, REPO, &digest, &manifest).await;
    push(&server, REPO, "multi", &listing).await;
    assert_eq!(children_of(&db, REPO, &listing_digest).await, [digest]);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn serves_a_manifest_only_in_a_type_that_the_request_accepts(db: PgPool) {
    let server = TestServer::start(&db).await;
    let manifest = image_in(&server, REPO, 21).await;
    let digest = push(&server, REPO, "v1", &manifest).await;
    let every_type = format!("{DOCKER_MANIFEST}, {DOCKER_LIST}, {OCI_MANIFEST}, {OCI_INDEX}");

    for reference in ["v1", &digest] {
        for accept in [
            &[][..],
            &[OCI_MANIFEST],
            &[every_type.as_str()],
            &[OCI_INDEX, OCI_MANIFEST],
            &["*/*"],
            &["application/json, application/*;q=0.5"],
        ] {
            let response = get_accepting(&server, reference, accept).await;
            assert_eq!(response.status(), StatusCode::OK, "{accept:?}");
            assert_eq!(response.headers()[CONTENT_TYPE], OCI_MANIFEST);
            assert!(response.bytes().await.unwrap() == manifest, "{accept:?}");
        }
        for accept in [
            &[OCI_INDEX][..],
            &[DOCKER_MANIFEST, DOCKER_LIST],
            &["application/json"],
            &["*/*, application/vnd.oci.image.manifest.v1+json;q=0"],
        ] {
            let response = get_accepting(&server, reference, accept).await;
            assert_eq!(
                failure(response).await,
                (StatusCode::NOT_FOUND, "MANIFEST_UNKNOWN".to_owned()),
                "{accept:?}"
            );
        }
    }

    let url = format!("{}/v2/{REPO}/manifests/v1", server.url);
    let response = client().head(&url).header(ACCEPT, OCI_INDEX);
    assert_eq!(
        response.send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    let response = client().head(&url).header(ACCEPT, OCI_MANIFEST);
    assert_eq!(response.send().await.unwrap().status(), StatusCode::OK);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn knows_a_manifest_only_in_a_repository_that_has_it(db: PgPool) {
    let server = TestServer::start(&db).await;
    let manifest = image_in(&server, REPO, 22).await;
    let digest = push(&server, REPO, "v1", &manifest).await;
    blob(&server, OTHER, OCI_LAYER, 23).await;
    let pushed_nowhere = sha256(b"pushed nowhere");

    for (repo, reference) in [
        (OTHER, "v1"),
        (OTHER, digest.as_str()),
        ("library/none", "v1"),
        ("library/none", digest.as_str()),
        (REPO, "v2"),
        (REPO, pushed_nowhere.as_str()),
    ] {
        for method in [Method::GET, Method::DELETE] {
            let response = request(&server, method, repo, reference).await;
            assert_eq!(
                failure(response).await,
                (StatusCode::NOT_FOUND, "MANIFEST_UNKNOWN".to_owned()),
                "{repo} {reference}"
            );
        }
        let response = request(&server, Method::HEAD, repo, reference).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert!(response.bytes().await.unwrap().is_empty());
    }
    assert_eq!(served(&server, REPO, "v1").await, Some(manifest));
    assert_eq!(
        events(&db, REPO).await,
        [event("tag.push", Some("v1"), &digest)]
    );
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn deletes_a_tag_and_leaves_its_manifest(db: PgPool) {
    let server = TestServer::start(&db).await;
    let manifest = image_in(&server, REPO, 24).await;
    let digest = push(&server, REPO, "v1", &manifest).await;
    push(&server, REPO, "latest", &manifest).await;
    push(&server, OTHER, "v1", &image_in(&server, OTHER, 25).await).await;

    let response = request(&server, Method::DELETE, REPO, "v1").await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(response.headers()["docker-content-digest"], digest.as_str());
    assert!(response.bytes().await.unwrap().is_empty());

    assert_eq!(served(&server, REPO, "v1").await, None);
    assert_eq!(
        served(&server, REPO, "latest").await,
        Some(manifest.clone())
    );
    assert_eq!(served(&server, REPO, &digest).await, Some(manifest));
    assert!(served(&server, OTHER, "v1").await.is_some());
    assert_eq!(blobs_of(&db, REPO, &digest).await.len(), 2);

    let response = request(&server, Method::DELETE, REPO, "v1").await;
    assert_eq!(
        failure(response).await,
        (StatusCode::NOT_FOUND, "MANIFEST_UNKNOWN".to_owned())
    );
    assert_eq!(
        events(&db, REPO).await,
        [
            event("tag.push", Some("v1"), &digest),
            event("tag.push", Some("latest"), &digest),
            event("tag.delete", Some("v1"), &digest),
        ]
    );
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn deletes_a_manifest_with_its_tags_and_its_place_in_an_index(db: PgPool) {
    let server = TestServer::start(&db).await;
    let config = blob(&server, REPO, OCI_CONFIG, 26).await;
    let layer = blob(&server, REPO, OCI_LAYER, 27).await;
    let manifest = image(&config, std::slice::from_ref(&layer));
    let digest = push(&server, REPO, "v1", &manifest).await;
    push(&server, REPO, "latest", &manifest).await;
    let other = image(&config, &[]);
    let other_digest = push(&server, REPO, "other", &other).await;
    let listing = index(&[&manifest, &other]);
    let listing_digest = push(&server, REPO, "multi", &listing).await;
    blob(&server, OTHER, OCI_CONFIG, 26).await;
    blob(&server, OTHER, OCI_LAYER, 27).await;
    push(&server, OTHER, "v1", &manifest).await;

    let response = request(&server, Method::DELETE, REPO, &digest).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(response.headers()["docker-content-digest"], digest.as_str());
    assert!(response.bytes().await.unwrap().is_empty());

    for reference in ["v1", "latest", &digest] {
        assert_eq!(served(&server, REPO, reference).await, None, "{reference}");
    }
    assert_eq!(served(&server, REPO, "other").await, Some(other));
    assert_eq!(served(&server, REPO, "multi").await, Some(listing));
    assert_eq!(
        children_of(&db, REPO, &listing_digest).await,
        [other_digest.as_str()]
    );
    assert!(blobs_of(&db, REPO, &digest).await.is_empty());
    assert_eq!(served(&server, OTHER, "v1").await, Some(manifest.clone()));
    assert_eq!(served(&server, OTHER, &digest).await, Some(manifest));
    assert_eq!(blobs_of(&db, OTHER, &digest).await.len(), 2);

    for blob in [&config, &layer] {
        let url = format!("{}/v2/{REPO}/blobs/{}", server.url, digest_of(blob));
        let response = client().head(url).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    let mut deleted = events(&db, REPO).await.split_off(4);
    deleted[..2].sort();
    assert_eq!(
        deleted,
        [
            event("tag.delete", Some("latest"), &digest),
            event("tag.delete", Some("v1"), &digest),
            event("manifest.delete", None, &digest),
        ]
    );
    assert_eq!(
        events(&db, OTHER).await,
        [event("tag.push", Some("v1"), &digest)]
    );

    let response = request(&server, Method::DELETE, REPO, &digest).await;
    assert_eq!(
        failure(response).await,
        (StatusCode::NOT_FOUND, "MANIFEST_UNKNOWN".to_owned())
    );
    let response = request(&server, Method::DELETE, REPO, &listing_digest).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(served(&server, REPO, "multi").await, None);
    assert!(served(&server, REPO, "other").await.is_some());
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn refuses_a_manifest_whose_blob_is_deleted_meanwhile(db: PgPool) {
    let server = TestServer::start(&db).await;
    let config = blob(&server, REPO, OCI_CONFIG, 28).await;
    let layer = blob(&server, REPO, OCI_LAYER, 29).await;
    let manifest = image(&config, std::slice::from_ref(&layer));
    let before = counts(&db).await;

    let mut deleting = db.begin().await.unwrap();
    sqlx::query!(
        "DELETE FROM repo_blobs WHERE digest = $1",
        digest_of(&layer)
    )
    .execute(&mut *deleting)
    .await
    .unwrap();
    let delete = async {
        held_up(&db).await;
        deleting.commit().await.unwrap();
    };
    let (response, ()) = tokio::join!(put(&server, REPO, "v1", &manifest), delete);
    assert_eq!(
        failure(response).await,
        (StatusCode::BAD_REQUEST, "MANIFEST_BLOB_UNKNOWN".to_owned())
    );
    assert_eq!(counts(&db).await, before);
    assert_eq!(served(&server, REPO, "v1").await, None);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn refuses_an_index_whose_manifest_is_deleted_meanwhile(db: PgPool) {
    let server = TestServer::start(&db).await;
    let manifest = image_in(&server, REPO, 30).await;
    let digest = push(&server, REPO, &sha256(&manifest), &manifest).await;
    let listing = index(&[&manifest]);
    let before = counts(&db).await;

    let mut deleting = db.begin().await.unwrap();
    sqlx::query!("DELETE FROM manifests WHERE digest = $1", digest)
        .execute(&mut *deleting)
        .await
        .unwrap();
    let delete = async {
        held_up(&db).await;
        deleting.commit().await.unwrap();
    };
    let (response, ()) = tokio::join!(put(&server, REPO, "multi", &listing), delete);
    assert_eq!(
        failure(response).await,
        (StatusCode::BAD_REQUEST, "MANIFEST_BLOB_UNKNOWN".to_owned())
    );
    let (repos, manifests, events) = before;
    assert_eq!(counts(&db).await, (repos, manifests - 1, events));
    assert_eq!(served(&server, REPO, "multi").await, None);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn deletes_the_references_that_are_pushed_while_a_manifest_is_deleted(db: PgPool) {
    let server = TestServer::start(&db).await;
    let manifest = image_in(&server, REPO, 31).await;
    let digest = push(&server, REPO, &sha256(&manifest), &manifest).await;
    let listing = index(&[]);
    let listing_digest = push(&server, REPO, &sha256(&listing), &listing).await;

    let mut pushing = db.begin().await.unwrap();
    sqlx::query!(
        "INSERT INTO tags (repo_id, name, manifest)
         SELECT repo_id, 'v1', digest FROM manifests WHERE digest = $1",
        digest
    )
    .execute(&mut *pushing)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO manifest_children (repo_id, parent, child)
         SELECT repo_id, $2, digest FROM manifests WHERE digest = $1",
        digest,
        listing_digest
    )
    .execute(&mut *pushing)
    .await
    .unwrap();
    let push = async {
        held_up(&db).await;
        pushing.commit().await.unwrap();
    };
    let (response, ()) = tokio::join!(request(&server, Method::DELETE, REPO, &digest), push);
    assert_eq!(response.status(), StatusCode::ACCEPTED);

    assert_eq!(served(&server, REPO, &digest).await, None);
    assert!(tags(&db, REPO).await.is_empty());
    assert!(children_of(&db, REPO, &listing_digest).await.is_empty());
    assert_eq!(
        events(&db, REPO).await,
        [
            event("tag.delete", Some("v1"), &digest),
            event("manifest.delete", None, &digest),
        ]
    );
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn takes_a_manifest_of_up_to_four_mebibytes(db: PgPool) {
    let server = TestServer::start(&db).await;
    let manifest = image_in(&server, REPO, 32).await;
    let padded = |size: usize| {
        let mut padded = manifest.clone();
        padded.resize(size, b' ');
        padded
    };

    let largest = padded(MAX_SIZE);
    let digest = push(&server, REPO, "largest", &largest).await;
    let response = request(&server, Method::HEAD, REPO, "largest").await;
    assert_eq!(
        response.headers()[CONTENT_LENGTH],
        MAX_SIZE.to_string().as_str()
    );
    assert!(served(&server, REPO, &digest).await.unwrap() == largest);

    let too_large = padded(MAX_SIZE + 1);
    let pieces: Vec<io::Result<Bytes>> = too_large
        .chunks(64 * 1024)
        .map(|piece| Ok(Bytes::copy_from_slice(piece)))
        .collect();
    let streamed = Body::wrap_stream(stream::iter(pieces));
    for body in [Body::from(too_large.clone()), streamed] {
        let response = put_as(&server, REPO, "too-large", OCI_MANIFEST, body).await;
        assert_eq!(
            failure(response).await,
            (StatusCode::PAYLOAD_TOO_LARGE, "MANIFEST_INVALID".to_owned())
        );
    }
    assert_eq!(served(&server, REPO, "too-large").await, None);
    sweep(&db).await;
}

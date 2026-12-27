//! What the JSON API deletes of a repository: a tag, a manifest with what
//! it alone kept, or all of it.

use std::time::Duration;

use bytes::Bytes;
use reqwest::header::{ALLOW, CACHE_CONTROL, COOKIE, LOCATION, SET_COOKIE};
use reqwest::{RequestBuilder, StatusCode};
use serde_json::{Value, json};
use shelter::api::uploads::claim::Claim;
use shelter::config::{Config, Secret};
use shelter::gc::{self, Collected};
use shelter::name::{Digest, RepoName};
use shelter::removal::{self, BATCH, Removed};
use shelter::storage::{Key, MIN_PART_SIZE};
use sqlx::{Connection, PgConnection, PgPool};
use tokio::time::{sleep, timeout};
use uuid::Uuid;

use crate::common::{
    ADMIN, TestServer, all_held_up, client, content, deletions, dev_config, dev_store, eventually,
    failure, fed, grant, held_up, image_in, index, manifest, manifests, namespace, push, push_blob,
    push_untagged, put, referrer, robot, sha256, sorted, sweep, tags, token,
};

const REPO: &str = "library/app";
const PASSWORD: &str = "dev-admin-password";
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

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

/// A request that deletes repository `repo`, without credentials.
fn anonymous_whole(server: &TestServer, repo: &str) -> RequestBuilder {
    client().delete(format!("{}/api/v1/repositories/{repo}", server.url))
}

/// The same request as the managed global admin of the dev configuration.
fn whole(server: &TestServer, repo: &str) -> RequestBuilder {
    anonymous_whole(server, repo).basic_auth(ADMIN, Some(PASSWORD))
}

/// The id of repository `repo`, if the registry has it.
async fn id_of(db: &PgPool, repo: &str) -> Option<i64> {
    sqlx::query_scalar!("SELECT id FROM repos WHERE name = $1", repo)
        .fetch_optional(db)
        .await
        .unwrap()
}

/// The digests of the blobs that repository `repo` has, in order.
async fn blobs(db: &PgPool, repo: &str) -> Vec<String> {
    sqlx::query_scalar!(
        "SELECT repo_blobs.digest FROM repo_blobs JOIN repos ON repos.id = repo_blobs.repo_id
         WHERE repos.name = $1
         ORDER BY repo_blobs.digest",
        repo
    )
    .fetch_all(db)
    .await
    .unwrap()
}

/// The digests of the blobs that the image manifest `image` uses, in
/// order.
fn blobs_of(image: &[u8]) -> [String; 2] {
    let image: Value = serde_json::from_slice(image).unwrap();
    let blobs = [&image["config"], &image["layers"][0]];
    sorted(blobs.map(|blob| blob["digest"].as_str().unwrap().to_owned()))
}

/// The dev stack's configuration with the smallest parts there are, so
/// that an upload of a few megabytes is a multipart upload.
fn small_parts(db: &PgPool) -> Config {
    let mut config = dev_config(db);
    config.storage.part_size = MIN_PART_SIZE;
    config
}

/// Opens an upload session in repository `repo`, gives it `size` bytes and
/// returns its id.
async fn upload(server: &TestServer, repo: &str, size: usize) -> Uuid {
    let url = format!("{}/v2/{repo}/blobs/uploads/", server.url);
    let response = server.client().post(url).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let location = response.headers()[LOCATION].to_str().unwrap().to_owned();
    let request = server.client().patch(format!("{}{location}", server.url));
    let response = request.body(content(1, size)).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    Uuid::try_parse(location.rsplit('/').next().unwrap()).unwrap()
}

/// The upload sessions of the registry, in order.
async fn uploads(db: &PgPool) -> Vec<Uuid> {
    sqlx::query_scalar!("SELECT id FROM uploads ORDER BY id")
        .fetch_all(db)
        .await
        .unwrap()
}

/// The multipart upload of session `id`: its key and its id.
async fn multipart(db: &PgPool, id: Uuid) -> (Key, String) {
    let row = sqlx::query!(
        r#"SELECT multipart_key AS "key!", multipart_id AS "id!" FROM uploads WHERE id = $1"#,
        id
    )
    .fetch_one(db)
    .await
    .unwrap();
    (Key::parse(&row.key).unwrap(), row.id)
}

/// Takes the turn of the deletes in [`REPO`] until the transaction ends. A
/// delete that finds no manifest holds nothing else.
async fn take_turn(tx: &mut PgConnection) {
    let repo = RepoName::parse(REPO).unwrap();
    let missing = Digest::parse(&sha256(b"missing")).unwrap();
    let removed = removal::delete_with_kept(tx, None, &repo, &missing).await;
    assert_eq!(removed.unwrap(), None);
}

/// The details of the events of repository `repo` itself, which tell that a
/// delete of it reached its end, oldest first.
async fn ends(db: &PgPool, repo: &str) -> Vec<Value> {
    let events = deletions(db, repo).await.into_iter();
    let ends = events.filter(|(kind, ..)| kind == "repository.delete");
    ends.map(|(.., detail)| detail).collect()
}

/// Gives repository `repo` a description.
async fn describe(db: &PgPool, repo: &str) {
    sqlx::query!(
        "UPDATE repos SET description = 'The app.' WHERE name = $1",
        repo
    )
    .execute(db)
    .await
    .unwrap();
}

/// The description of repository `repo`, which the registry has to have.
async fn description(db: &PgPool, repo: &str) -> String {
    sqlx::query_scalar!("SELECT description FROM repos WHERE name = $1", repo)
        .fetch_one(db)
        .await
        .unwrap()
}

/// Whether the store still takes parts for a multipart upload.
async fn takes_parts((key, id): &(Key, String)) -> bool {
    let part = Bytes::from_static(b"more");
    dev_store().put_part(key, id, 2, part).await.is_ok()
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
        (
            kind,
            tag,
            Some(digest.clone()),
            Some(ADMIN.to_owned()),
            json!({}),
        )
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
        (kind.to_owned(), tag, Some(digest.clone()), actor(), detail)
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
        (kind, None, Some(gone), actor(), json!({"with": digest}))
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

#[sqlx::test(migrations = false)]
async fn deletes_a_repository_with_all_that_it_has(db: PgPool) {
    let server = TestServer::start(&db).await;
    let (amd64, arm64) = (manifest(1), manifest(2));
    let image = index(&[&amd64, &arm64]);
    let mut gone = Vec::new();
    for manifest in [
        &amd64,
        &arm64,
        &referrer(3, &image),
        &referrer(4, &manifest(5)),
        &manifest(6),
    ] {
        gone.push(push_untagged(&server, REPO, manifest).await);
    }
    let digest = push(&server, REPO, "v1", &image).await;
    push(&server, REPO, "latest", &image).await;
    gone.push(digest.clone());
    let platform = push(&server, REPO, "amd64", &amd64).await;

    assert_eq!(send(whole(&server, REPO)).await, deleted(3, 6));
    assert_eq!(id_of(&db, REPO).await, None);

    let event = |kind: &str, tag: Option<&str>, digest: &str| {
        let (kind, tag) = (kind.to_owned(), tag.map(str::to_owned));
        let detail = json!({"with": "repository"});
        let digest = Some(digest.to_owned());
        (kind, tag, digest, Some(ADMIN.to_owned()), detail)
    };
    gone.sort();
    let mut expected = vec![
        event("tag.delete", Some("amd64"), &platform),
        event("tag.delete", Some("latest"), &digest),
        event("tag.delete", Some("v1"), &digest),
    ];
    let manifests = gone.iter();
    expected.extend(manifests.map(|gone| event("manifest.delete", None, gone)));
    expected.push((
        "repository.delete".to_owned(),
        None,
        None,
        Some(ADMIN.to_owned()),
        json!({"tags": 3, "manifests": 6}),
    ));
    let mut recorded = deletions(&db, REPO).await;
    recorded[..3].sort_by(|a, b| a.1.cmp(&b.1));
    recorded[3..9].sort_by(|a, b| a.2.cmp(&b.2));
    assert_eq!(recorded, expected);

    let unknown = refused(StatusCode::NOT_FOUND, "no such repository");
    assert_eq!(send(whole(&server, REPO)).await, unknown);
    assert_eq!(deletions(&db, REPO).await.len(), expected.len());
    let url = format!("{}/v2/{REPO}/tags/list", server.url);
    let response = server.client().get(url).send().await.unwrap();
    assert_eq!(
        failure(response).await,
        (StatusCode::NOT_FOUND, "NAME_UNKNOWN".to_owned())
    );
}

#[sqlx::test(migrations = false)]
async fn leaves_the_blobs_of_a_repository_to_the_next_garbage_collection(db: PgPool) {
    let server = TestServer::start(&db).await;
    let other = "library/other";
    let shared = image_in(&server, REPO, 1).await;
    push(&server, REPO, "shared", &shared).await;
    let own = image_in(&server, REPO, 2).await;
    push(&server, REPO, "own", &own).await;
    let unused = content(3, 1000);
    push_blob(&server, REPO, &sha256(&unused), &unused).await;
    assert_eq!(image_in(&server, other, 1).await, shared);
    push(&server, other, "v1", &shared).await;
    push_untagged(&server, other, &referrer(4, &shared)).await;

    assert_eq!(send(whole(&server, REPO)).await, deleted(2, 2));
    assert_eq!(id_of(&db, REPO).await, None);
    assert_eq!(tags(&db, other).await, ["v1"]);
    assert_eq!(manifests(&db, other).await.len(), 2);
    assert_eq!(blobs(&db, other).await, blobs_of(&shared));
    assert_eq!(deletions(&db, other).await, []);

    let collected = gc::collect(&db, DAY).await.unwrap();
    assert_eq!(
        collected,
        Collected {
            blobs: 3,
            ..Collected::default()
        }
    );
    let left = sqlx::query_scalar!("SELECT digest FROM blobs ORDER BY digest");
    assert_eq!(left.fetch_all(&db).await.unwrap(), blobs_of(&shared));
    sweep(&db).await;
}

/// Gives repository `repo_id` twice as many manifests as a batch takes,
/// each with a tag of its own. The last of them lists the others.
async fn fill(db: &PgPool, repo_id: i64) {
    let count = 2 * BATCH as i32;
    sqlx::query!(
        "INSERT INTO manifests (repo_id, digest, media_type, raw)
         SELECT $1, 'sha256:' || lpad(to_hex(number), 64, '0'), 'application/json', '{}'
         FROM generate_series(1, $2) AS number",
        repo_id,
        count
    )
    .execute(db)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO tags (repo_id, name, manifest)
         SELECT $1, 'v' || number, 'sha256:' || lpad(to_hex(number), 64, '0')
         FROM generate_series(1, $2) AS number",
        repo_id,
        count
    )
    .execute(db)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO manifest_children (repo_id, parent, child)
         SELECT $1, 'sha256:' || lpad(to_hex($2), 64, '0'),
                'sha256:' || lpad(to_hex(number), 64, '0')
         FROM generate_series(1, $2 - 1) AS number",
        repo_id,
        count
    )
    .execute(db)
    .await
    .unwrap();
}

#[sqlx::test(migrations = false)]
async fn deletes_a_repository_of_more_manifests_than_a_batch_has(db: PgPool) {
    let server = TestServer::start(&db).await;
    push(&server, REPO, "latest", &manifest(1)).await;
    let repo_id = id_of(&db, REPO).await.unwrap();
    fill(&db, repo_id).await;

    let all = 2 * BATCH as u64 + 1;
    assert_eq!(send(whole(&server, REPO)).await, deleted(all, all));
    assert_eq!(id_of(&db, REPO).await, None);
    // The time of an event is the one its transaction began at.
    let batches = sqlx::query!(
        r#"SELECT count(*) FILTER (WHERE kind = 'tag.delete') AS "tags!",
                  count(*) FILTER (WHERE kind = 'manifest.delete') AS "manifests!",
                  count(*) FILTER (WHERE kind = 'repository.delete') AS "repositories!"
           FROM events WHERE kind <> 'tag.push' GROUP BY at ORDER BY at"#
    )
    .fetch_all(&db)
    .await
    .unwrap();
    let batches = batches.iter();
    let batches = batches.map(|batch| (batch.tags, batch.manifests, batch.repositories));
    let full = BATCH as i64;
    assert_eq!(
        batches.collect::<Vec<_>>(),
        [(full, full, 0), (full, full, 0), (1, 1, 0), (0, 0, 1)]
    );
}

#[sqlx::test(migrations = false)]
async fn records_the_delete_of_a_repository_only_once_it_reaches_its_end(db: PgPool) {
    let server = TestServer::start(&db).await;
    push(&server, REPO, "latest", &manifest(1)).await;
    fill(&db, id_of(&db, REPO).await.unwrap()).await;

    // The second batch fails.
    sqlx::query!("ALTER TABLE events ADD CONSTRAINT stop CHECK (tag <> 'v1500')")
        .execute(&db)
        .await
        .unwrap();
    let (status, _) = send(whole(&server, REPO)).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    let batch = BATCH as u64;
    assert_eq!(deletions(&db, REPO).await.len() as u64, 2 * batch);
    assert_eq!(ends(&db, REPO).await, [] as [Value; 0]);

    sqlx::query!("ALTER TABLE events DROP CONSTRAINT stop")
        .execute(&db)
        .await
        .unwrap();
    let left = batch + 1;
    assert_eq!(send(whole(&server, REPO)).await, deleted(left, left));
    assert_eq!(
        ends(&db, REPO).await,
        [json!({"tags": left, "manifests": left})]
    );
}

#[sqlx::test(migrations = false)]
async fn removes_a_repository_only_with_the_event_that_records_it(db: PgPool) {
    let server = TestServer::start(&db).await;
    push(&server, REPO, "v1", &manifest(1)).await;
    sqlx::query!("ALTER TABLE events ADD CONSTRAINT stop CHECK (kind <> 'repository.delete')")
        .execute(&db)
        .await
        .unwrap();
    let (status, _) = send(whole(&server, REPO)).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(manifests(&db, REPO).await, [""; 0]);
    assert!(id_of(&db, REPO).await.is_some());

    sqlx::query!("ALTER TABLE events DROP CONSTRAINT stop")
        .execute(&db)
        .await
        .unwrap();
    assert_eq!(send(whole(&server, REPO)).await, deleted(0, 0));
    assert_eq!(id_of(&db, REPO).await, None);
    assert_eq!(ends(&db, REPO).await, [json!({"tags": 0, "manifests": 0})]);
}

#[sqlx::test(migrations = false)]
async fn deletes_a_repository_for_who_may_delete_in_the_namespace(db: PgPool) {
    let server = TestServer::start(&db).await;
    let team = namespace(&db, "team/", "private").await;
    namespace(&db, "public/", "public").await;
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
        tokens.push(token(&db, &robot, None).await);
    }
    let [guest, cleaner, reader, ci, ops] = tokens.try_into().unwrap();
    let repos = ["team/app", "team/tool", "public/app"];
    for repo in repos {
        push(&server, repo, "v1", &manifest(1)).await;
    }

    let unknown = refused(StatusCode::NOT_FOUND, "no such repository");
    let forbidden = refused(
        StatusCode::FORBIDDEN,
        "only a principal with the permission to delete in the namespace may do this",
    );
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
        ("team", &ops, &unknown),
    ] {
        let request = anonymous_whole(&server, repo).bearer_auth(token.expose());
        assert_eq!(&send(request).await, expected, "{repo}");
    }
    for repo in ["team/app", "public/app", "team/other"] {
        let (status, _) = send(anonymous_whole(&server, repo)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{repo}");
    }
    for repo in repos {
        assert_eq!(tags(&db, repo).await, ["v1"], "{repo}");
        assert_eq!(deletions(&db, repo).await, [], "{repo}");
    }

    for (repo, name, token) in [
        ("team/app", "ops", &ops),
        ("team/tool", "cleaner", &cleaner),
    ] {
        let request = anonymous_whole(&server, repo).bearer_auth(token.expose());
        assert_eq!(send(request).await, deleted(1, 1), "{repo}");
        assert_eq!(id_of(&db, repo).await, None, "{repo}");
        let recorded = deletions(&db, repo).await.into_iter();
        let actors: Vec<_> = recorded.map(|(.., actor, _)| actor.unwrap()).collect();
        assert_eq!(actors, [name; 3], "{repo}");
    }
}

#[sqlx::test(migrations = false)]
async fn ends_the_uploads_to_a_repository_that_no_request_has(db: PgPool) {
    let server = TestServer::start_with(small_parts(&db)).await;
    let other = "library/other";
    push(&server, REPO, "v1", &manifest(1)).await;
    let size = MIN_PART_SIZE as usize + 1000;
    let small = upload(&server, REPO, 1000).await;
    let large = upload(&server, REPO, size).await;
    let running = upload(&server, REPO, size).await;
    let elsewhere = upload(&server, other, 1000).await;
    let (ended, kept) = (multipart(&db, large).await, multipart(&db, running).await);
    let rest = sqlx::query_scalar!(
        r#"SELECT rest_key AS "key!" FROM uploads WHERE id = $1"#,
        small
    );
    let rest = rest.fetch_one(&db).await.unwrap();
    let repo = RepoName::parse(REPO).unwrap();
    let claim = Claim::take(&db, &repo, running, DAY, DAY).await.unwrap();

    assert_eq!(send(whole(&server, REPO)).await, deleted(1, 1));
    let mut left = [running, elsewhere];
    left.sort();
    assert_eq!(uploads(&db).await, left);
    assert!(!takes_parts(&ended).await);
    assert!(takes_parts(&kept).await);
    let queued = sqlx::query_scalar!("SELECT storage_key FROM deletions");
    assert_eq!(queued.fetch_all(&db).await.unwrap(), [rest]);
    assert!(id_of(&db, REPO).await.is_some());
    assert_eq!(manifests(&db, REPO).await, [""; 0]);
    let mut expected = vec![json!({"tags": 1, "manifests": 1})];
    assert_eq!(ends(&db, REPO).await, expected);
    assert_eq!(send(whole(&server, REPO)).await, deleted(0, 0));
    assert_eq!(ends(&db, REPO).await, expected);

    claim.release(&db).await;
    assert_eq!(send(whole(&server, REPO)).await, deleted(0, 0));
    assert_eq!(id_of(&db, REPO).await, None);
    expected.push(json!({"tags": 0, "manifests": 0}));
    assert_eq!(ends(&db, REPO).await, expected);
    assert_eq!(uploads(&db).await, [elsewhere]);
    assert!(!takes_parts(&kept).await);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn takes_the_description_of_a_repository_that_an_upload_keeps(db: PgPool) {
    let server = TestServer::start(&db).await;
    let (tagged, empty) = (REPO, "library/empty");
    push(&server, tagged, "v1", &manifest(1)).await;
    let mut claims = Vec::new();
    for repo in [tagged, empty] {
        let id = upload(&server, repo, 1000).await;
        let name = RepoName::parse(repo).unwrap();
        claims.push(Claim::take(&db, &name, id, DAY, DAY).await.unwrap());
        describe(&db, repo).await;
    }

    for (repo, count) in [(tagged, 1), (empty, 0)] {
        let answer = send(whole(&server, repo)).await;
        assert_eq!(answer, deleted(count, count), "{repo}");
        assert_eq!(description(&db, repo).await, "", "{repo}");
        let recorded = [json!({"tags": count, "manifests": count})];
        assert_eq!(ends(&db, repo).await, recorded, "{repo}");

        assert_eq!(send(whole(&server, repo)).await, deleted(0, 0), "{repo}");
        assert!(id_of(&db, repo).await.is_some(), "{repo}");
        assert_eq!(ends(&db, repo).await, recorded, "{repo}");
        push(&server, repo, "v2", &manifest(2)).await;
        assert_eq!(description(&db, repo).await, "", "{repo}");
    }
    let updates = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM events WHERE kind = 'repository.update'"#
    );
    assert_eq!(updates.fetch_one(&db).await.unwrap(), 0);
    for claim in claims {
        claim.release(&db).await;
    }
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn takes_the_description_of_a_repository_that_a_push_keeps(db: PgPool) {
    let server = TestServer::start(&db).await;
    push(&server, REPO, "v1", &manifest(1)).await;
    describe(&db, REPO).await;
    let repo_id = id_of(&db, REPO).await;

    // The turn goes from the batch to `between` and then to the last step.
    let mut before = db.begin().await.unwrap();
    take_turn(&mut before).await;
    let mut between = db.begin().await.unwrap();
    let push_between = async {
        held_up(&db).await;
        let free = async {
            all_held_up(&db, 2).await;
            before.commit().await.unwrap();
        };
        tokio::join!(take_turn(&mut between), free);
        assert_eq!(tags(&db, REPO).await, [""; 0]);
        push(&server, REPO, "v2", &manifest(2)).await;
        assert_eq!(description(&db, REPO).await, "The app.");
        between.commit().await.unwrap();
    };
    let (answer, ()) = tokio::join!(send(whole(&server, REPO)), push_between);
    assert_eq!(answer, deleted(1, 1));
    assert_eq!(id_of(&db, REPO).await, repo_id);
    assert_eq!(tags(&db, REPO).await, ["v2"]);
    assert_eq!(description(&db, REPO).await, "");
    assert_eq!(ends(&db, REPO).await, [json!({"tags": 1, "manifests": 1})]);
}

#[sqlx::test(migrations = false)]
async fn keeps_a_repository_with_an_upload_that_the_store_does_not_end(db: PgPool) {
    let server = TestServer::start_with(small_parts(&db)).await;
    let image = image_in(&server, REPO, 1).await;
    push(&server, REPO, "v1", &image).await;
    let id = upload(&server, REPO, MIN_PART_SIZE as usize + 1000).await;
    let multipart = multipart(&db, id).await;
    let mut config = small_parts(&db);
    config.storage.credentials.secret_access_key = Secret::new("0".repeat(64));
    let refused = TestServer::start_with(config).await;

    assert_eq!(send(whole(&refused, REPO)).await, deleted(1, 1));
    assert_eq!(uploads(&db).await, [id]);
    assert!(takes_parts(&multipart).await);
    assert!(id_of(&db, REPO).await.is_some());
    assert_eq!(blobs(&db, REPO).await, [""; 0]);

    assert_eq!(send(whole(&server, REPO)).await, deleted(0, 0));
    assert_eq!(id_of(&db, REPO).await, None);
    assert!(!takes_parts(&multipart).await);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn deletes_a_repository_to_its_end_when_the_client_goes_away(db: PgPool) {
    let server = TestServer::start(&db).await;
    push(&server, REPO, "v1", &manifest(1)).await;
    let mut tx = db.begin().await.unwrap();
    sqlx::query!("SELECT FROM tags WHERE name = 'v1' FOR UPDATE")
        .execute(&mut *tx)
        .await
        .unwrap();
    let request = tokio::spawn(whole(&server, REPO).send());
    held_up(&db).await;
    request.abort();
    assert!(request.await.unwrap_err().is_cancelled());
    // Nothing shows when the server has seen the connection close.
    sleep(Duration::from_millis(500)).await;
    tx.commit().await.unwrap();
    eventually("the repository is still there", async || {
        id_of(&db, REPO).await.is_none()
    })
    .await;
    assert_eq!(deletions(&db, REPO).await.len(), 3);
}

#[sqlx::test(migrations = false)]
async fn deletes_a_manifest_that_is_being_pushed_with_its_repository(db: PgPool) {
    let server = TestServer::start(&db).await;
    let child = manifest(1);
    push_untagged(&server, REPO, &child).await;
    push(&server, REPO, "next", &manifest(2)).await;

    // The push stops once it holds the child: it waits for the tag.
    let mut tx = db.begin().await.unwrap();
    sqlx::query!("SELECT FROM tags WHERE name = 'next' FOR UPDATE")
        .execute(&mut *tx)
        .await
        .unwrap();
    let listing = index(&[&child]);
    let delete = async {
        held_up(&db).await;
        let commit = async {
            all_held_up(&db, 2).await;
            tx.commit().await.unwrap();
        };
        tokio::join!(send(whole(&server, REPO)), commit).0
    };
    let (response, answer) = tokio::join!(put(&server, REPO, "next", &listing), delete);
    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(answer, deleted(1, 3));
    assert_eq!(id_of(&db, REPO).await, None);
}

#[sqlx::test(migrations = false)]
async fn deletes_a_repository_in_turn_with_a_delete_by_digest(db: PgPool) {
    let server = TestServer::start(&db).await;
    push(&server, REPO, "v1", &manifest(1)).await;
    let mut tx = db.begin().await.unwrap();
    take_turn(&mut tx).await;
    let commit = async {
        held_up(&db).await;
        tx.commit().await.unwrap();
    };
    let (answer, ()) = tokio::join!(send(whole(&server, REPO)), commit);
    assert_eq!(answer, deleted(1, 1));
}

#[sqlx::test(migrations = false)]
async fn counts_everything_once_in_two_deletes_of_a_repository_at_once(db: PgPool) {
    let server = TestServer::start(&db).await;
    push(&server, REPO, "latest", &manifest(1)).await;
    fill(&db, id_of(&db, REPO).await.unwrap()).await;

    let mut tx = db.begin().await.unwrap();
    sqlx::query!("SELECT FROM tags WHERE name = 'v1' FOR UPDATE")
        .execute(&mut *tx)
        .await
        .unwrap();
    let commit = async {
        all_held_up(&db, 2).await;
        tx.commit().await.unwrap();
    };
    let (first, second, ()) = tokio::join!(
        send(whole(&server, REPO)),
        send(whole(&server, REPO)),
        commit
    );
    let ends = ends(&db, REPO).await;
    assert_eq!(ends.len(), 2);
    let mut counted = [0, 0];
    for (status, body) in [first, second] {
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(ends.contains(&body), "{body}: {ends:?}");
        counted[0] += body["tags"].as_u64().unwrap();
        counted[1] += body["manifests"].as_u64().unwrap();
    }
    let all = 2 * BATCH as u64 + 1;
    assert_eq!(counted, [all, all]);
    assert_eq!(deletions(&db, REPO).await.len() as u64, 2 * all + 2);
    assert_eq!(id_of(&db, REPO).await, None);
}

#[sqlx::test(migrations = false)]
async fn records_no_delete_that_finds_nothing_left_of_the_repository(db: PgPool) {
    let server = TestServer::start(&db).await;
    let data = content(1, 1000);
    push_blob(&server, REPO, &sha256(&data), &data).await;
    let repo_id = id_of(&db, REPO).await.unwrap();

    // The last step of another delete removes the repository first.
    let mut other = db.begin().await.unwrap();
    take_turn(&mut other).await;
    let remove = async {
        held_up(&db).await;
        assert!(gc::clear_repo(&mut other, repo_id).await.unwrap());
        other.commit().await.unwrap();
    };
    let (answer, ()) = tokio::join!(send(whole(&server, REPO)), remove);
    assert_eq!(answer, deleted(0, 0));
    assert_eq!(id_of(&db, REPO).await, None);
    assert_eq!(deletions(&db, REPO).await, []);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn leaves_a_repository_that_was_created_anew_after_the_delete_began(db: PgPool) {
    let server = TestServer::start(&db).await;
    let data = content(1, 1000);
    push_blob(&server, REPO, &sha256(&data), &data).await;
    let former = id_of(&db, REPO).await.unwrap();

    let mut turn = db.begin().await.unwrap();
    take_turn(&mut turn).await;
    let anew = async {
        held_up(&db).await;
        let mut tx = db.begin().await.unwrap();
        assert!(gc::clear_repo(&mut tx, former).await.unwrap());
        tx.commit().await.unwrap();
        push(&server, REPO, "v1", &manifest(1)).await;
        turn.commit().await.unwrap();
    };
    let (answer, ()) = tokio::join!(send(whole(&server, REPO)), anew);
    assert_eq!(answer, deleted(0, 0));
    assert_eq!(tags(&db, REPO).await, ["v1"]);
    assert_eq!(deletions(&db, REPO).await, []);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn clears_a_repository_in_turn_so_that_no_push_waits_in_a_circle(db: PgPool) {
    let server = TestServer::start(&db).await;
    let mut data = content(1, 1000);
    let id = upload(&server, REPO, data.len()).await;
    data.extend_from_slice(b"more");
    let digest = sha256(&data);
    push_blob(&server, "library/other", &digest, &data).await;
    let idle = upload(&server, REPO, 1000).await;
    let repo_id = id_of(&db, REPO).await.unwrap();

    // A request that has the upload, and waits for the end of the blob.
    let (pieces, body) = fed();
    let url = format!(
        "{}/v2/{REPO}/blobs/uploads/{id}?digest={digest}",
        server.url
    );
    let finish = tokio::spawn(server.client().put(url).body(body).send());
    eventually("the upload was never claimed", async || {
        let claimed = sqlx::query_scalar!(
            r#"SELECT claim IS NOT NULL AS "claimed!" FROM uploads WHERE id = $1"#,
            id
        );
        claimed.fetch_one(&db).await.unwrap()
    })
    .await;

    // The delete is through with its batches, and about to end an upload.
    let mut ending = db.begin().await.unwrap();
    sqlx::query!("SELECT FROM uploads WHERE id = $1 FOR UPDATE", idle)
        .execute(&mut *ending)
        .await
        .unwrap();
    let delete = tokio::spawn(whole(&server, REPO).send());
    held_up(&db).await;

    // The last step of another delete holds the repository. The savepoint
    // lets the same transaction go on as a mount that gets the lock next.
    let mut mount = db.begin().await.unwrap();
    take_turn(&mut mount).await;
    sqlx::query!("SELECT FROM repos WHERE id = $1 FOR KEY SHARE", repo_id)
        .execute(&mut *mount)
        .await
        .unwrap();
    let mut other = mount.begin().await.unwrap();
    sqlx::query!("SELECT FROM repos WHERE id = $1 FOR UPDATE", repo_id)
        .execute(&mut *other)
        .await
        .unwrap();
    ending.commit().await.unwrap();
    eventually("the idle upload was never ended", async || {
        uploads(&db).await == [id]
    })
    .await;
    held_up(&db).await;
    pieces.send(Ok(Bytes::from_static(b"more"))).await.unwrap();
    drop(pieces);
    all_held_up(&db, 2).await;
    other.rollback().await.unwrap();
    let mounted = sqlx::query!(
        "INSERT INTO repo_blobs (repo_id, digest) VALUES ($1, $2) ON CONFLICT DO NOTHING",
        repo_id,
        digest
    );
    mounted.execute(&mut *mount).await.unwrap();
    mount.commit().await.unwrap();

    let finished = finish.await.unwrap().unwrap();
    assert_eq!(finished.status(), StatusCode::CREATED);
    let answer = delete.await.unwrap().unwrap();
    assert_eq!(answer.status(), StatusCode::OK);
    assert_eq!(id_of(&db, REPO).await, None);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn lets_a_push_create_a_deleted_repository_anew(db: PgPool) {
    let server = TestServer::start(&db).await;
    let image = image_in(&server, REPO, 1).await;
    push(&server, REPO, "v1", &image).await;
    let former = id_of(&db, REPO).await.unwrap();
    assert_eq!(send(whole(&server, REPO)).await, deleted(1, 1));

    // The client counts on the blobs that it found before the delete.
    assert_eq!(
        failure(put(&server, REPO, "v1", &image).await).await,
        (StatusCode::BAD_REQUEST, "MANIFEST_BLOB_UNKNOWN".to_owned())
    );
    assert_eq!(id_of(&db, REPO).await, None);
    assert_eq!(image_in(&server, REPO, 1).await, image);
    push(&server, REPO, "v1", &image).await;
    assert_ne!(id_of(&db, REPO).await.unwrap(), former);
    assert_eq!(tags(&db, REPO).await, ["v1"]);
    assert_eq!(blobs(&db, REPO).await, blobs_of(&image));
    sweep(&db).await;
}

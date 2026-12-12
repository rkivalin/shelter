//! Retention: what a pass deletes and what it keeps, and how it gets
//! along with the pushes and the changes of the rules that happen at the
//! same time.

use std::time::Duration;

use reqwest::StatusCode;
use serde_json::{Value, json};
use shelter::access::namespaces::{self, Prefix, Visibility};
use shelter::gc::{self, Collected};
use shelter::retention::{self, BATCH, Expired, Repo, Retention, Rules};
use sqlx::PgPool;
use tokio::time::timeout;

use crate::common::{
    OCI_INDEX, TestServer, descriptor, events, failure, held_up, image_in, index, namespace, push,
    put, root_namespace, sha256, sweep, with,
};

const REPO: &str = "library/app";

/// A manifest that needs no blob, another one for each `number`.
fn manifest(number: u32) -> Vec<u8> {
    let annotations = json!({"org.example.number": number.to_string()});
    with(&index(&[]), "annotations", annotations)
}

/// A manifest that refers to `subject`, another one for each `number`.
fn referrer(number: u32, subject: &[u8]) -> Vec<u8> {
    with(&manifest(number), "subject", descriptor(subject))
}

/// Pushes a manifest by its digest alone, and returns the digest.
async fn push_untagged(server: &TestServer, repo: &str, manifest: &[u8]) -> String {
    push(server, repo, &sha256(manifest), manifest).await
}

async fn root(db: &PgPool) -> i64 {
    let mut connection = db.acquire().await.unwrap();
    root_namespace(&mut connection).await
}

/// Gives a namespace the retention rules `rules`.
async fn set_rules(db: &PgPool, namespace: i64, rules: Value) {
    let rules: Rules = serde_json::from_value(rules).unwrap();
    rules.policy().unwrap();
    retention::set(db, namespace, &rules).await.unwrap();
}

/// Stores `rules` as the retention rules of a namespace, whatever they
/// are.
async fn store_rules(db: &PgPool, namespace: i64, rules: Value) {
    sqlx::query!(
        "INSERT INTO retention (namespace_id, rules) VALUES ($1, $2)",
        namespace,
        rules
    )
    .execute(db)
    .await
    .unwrap();
}

/// The rules of a namespace, read as a pass reads them.
async fn rules_of(db: &PgPool, namespace: i64) -> Retention {
    Retention::of(db, namespace).await.unwrap().unwrap()
}

async fn repo(db: &PgPool, name: &str) -> Repo {
    let id = sqlx::query_scalar!("SELECT id FROM repos WHERE name = $1", name)
        .fetch_one(db)
        .await
        .unwrap();
    Repo {
        id,
        name: name.to_owned(),
    }
}

/// Runs a pass, which waits for no request: one that does fails the test.
async fn expire(db: &PgPool) -> Expired {
    let pass = timeout(Duration::from_secs(60), retention::expire(db));
    pass.await.expect("the pass was held up").unwrap()
}

/// Makes a tag look as if it had been pushed `time` earlier, an interval
/// as PostgreSQL reads it.
async fn age_tag(db: &PgPool, repo: &str, tag: &str, time: &str) {
    let aged = sqlx::query!(
        "UPDATE tags SET pushed_at = tags.pushed_at - $3::text::interval
         FROM repos
         WHERE repos.id = tags.repo_id AND repos.name = $1 AND tags.name = $2",
        repo,
        tag,
        time
    )
    .execute(db)
    .await
    .unwrap();
    assert_eq!(aged.rows_affected(), 1);
}

/// Makes every manifest look as if it had been pushed `time` earlier.
async fn age_manifests(db: &PgPool, time: &str) {
    sqlx::query!(
        "UPDATE manifests SET pushed_at = pushed_at - $1::text::interval",
        time
    )
    .execute(db)
    .await
    .unwrap();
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

/// The digests of the manifests of a repository, in order.
async fn manifests(db: &PgPool, repo: &str) -> Vec<String> {
    sqlx::query_scalar!(
        "SELECT manifests.digest FROM manifests JOIN repos ON repos.id = manifests.repo_id
         WHERE repos.name = $1
         ORDER BY manifests.digest",
        repo
    )
    .fetch_all(db)
    .await
    .unwrap()
}

fn sorted<const N: usize>(mut digests: [String; N]) -> [String; N] {
    digests.sort();
    digests
}

/// The deletions in the history of a repository, oldest first: the kind,
/// the tag, the digest, the actor and the detail of each.
async fn deletions(
    db: &PgPool,
    repo: &str,
) -> Vec<(String, Option<String>, String, Option<String>, Value)> {
    let events = sqlx::query!(
        r#"SELECT kind, tag, digest AS "digest!", actor, detail FROM events
           WHERE repo = $1 AND kind LIKE '%.delete'
           ORDER BY id"#,
        repo
    )
    .fetch_all(db)
    .await
    .unwrap();
    let events = events.into_iter();
    events
        .map(|event| {
            (
                event.kind,
                event.tag,
                event.digest,
                event.actor,
                event.detail,
            )
        })
        .collect()
}

async fn status_of(server: &TestServer, repo: &str, reference: &str) -> StatusCode {
    let url = format!("{}/v2/{repo}/manifests/{reference}", server.url);
    server.client().get(url).send().await.unwrap().status()
}

#[sqlx::test(migrations = false)]
async fn keeps_everything_in_a_namespace_without_rules(db: PgPool) {
    let server = TestServer::start(&db).await;
    let root = root(&db).await;
    let team = namespace(&db, "team/", "private").await;
    for repo in [REPO, "team/app"] {
        push(&server, repo, "v1", &manifest(1)).await;
        push(&server, repo, "nightly", &manifest(2)).await;
        push_untagged(&server, repo, &manifest(3)).await;
    }
    age_manifests(&db, "400 days").await;
    assert_eq!(expire(&db).await, Expired::default());

    set_rules(
        &db,
        root,
        json!({"keep": [{"pattern": "^v"}], "delete_untagged_after": "1d"}),
    )
    .await;
    assert_eq!(
        expire(&db).await,
        Expired {
            tags: 1,
            manifests: 2,
            failed: 0,
        }
    );
    assert_eq!(tags(&db, REPO).await, ["v1"]);
    assert_eq!(manifests(&db, REPO).await, [sha256(&manifest(1))]);
    assert_eq!(tags(&db, "team/app").await, ["nightly", "v1"]);
    assert_eq!(manifests(&db, "team/app").await.len(), 3);

    set_rules(&db, root, json!({})).await;
    set_rules(&db, team, json!({"keep": [{"pattern": "^nightly$"}]})).await;
    push(&server, REPO, "nightly", &manifest(2)).await;
    assert_eq!(
        expire(&db).await,
        Expired {
            tags: 1,
            ..Expired::default()
        }
    );
    assert_eq!(tags(&db, REPO).await, ["nightly", "v1"]);
    assert_eq!(tags(&db, "team/app").await, ["nightly"]);
    assert_eq!(manifests(&db, "team/app").await.len(), 3);
}

#[sqlx::test(migrations = false)]
async fn deletes_the_tags_that_no_rule_keeps(db: PgPool) {
    let server = TestServer::start(&db).await;
    let pushed = [
        "latest", "v1", "v2", "0000001", "0000002", "0000003", "nightly",
    ];
    for (tag, number) in pushed.into_iter().zip(1..) {
        push(&server, REPO, tag, &manifest(number)).await;
    }
    age_tag(&db, REPO, "latest", "400 days").await;
    age_tag(&db, REPO, "v1", "181 days").await;
    age_tag(&db, REPO, "v2", "179 days").await;
    age_tag(&db, REPO, "0000001", "3 hours").await;
    age_tag(&db, REPO, "0000003", "2 hours").await;
    age_tag(&db, REPO, "0000002", "1 hour").await;
    let history = events(&db, REPO).await;
    set_rules(
        &db,
        root(&db).await,
        json!({"keep": [
            {"pattern": "^latest$"},
            {"pattern": "^[0-9a-f]{7}$", "most_recent": 2},
            {"pattern": "^v\\d+", "younger_than": "180d"},
        ]}),
    )
    .await;

    assert_eq!(
        expire(&db).await,
        Expired {
            tags: 3,
            ..Expired::default()
        }
    );
    assert_eq!(
        tags(&db, REPO).await,
        ["0000002", "0000003", "latest", "v2"]
    );
    assert_eq!(manifests(&db, REPO).await.len(), pushed.len());
    assert_eq!(status_of(&server, REPO, "v1").await, StatusCode::NOT_FOUND);
    assert_eq!(status_of(&server, REPO, "v2").await, StatusCode::OK);
    assert_eq!(
        status_of(&server, REPO, &sha256(&manifest(2))).await,
        StatusCode::OK
    );

    let by_rules = json!({"by": "retention", "namespace": ""});
    let deleted = |tag: &str, number: u32| {
        let kind = "tag.delete".to_owned();
        let tag = Some(tag.to_owned());
        (kind, tag, sha256(&manifest(number)), None, by_rules.clone())
    };
    let mut recorded = deletions(&db, REPO).await;
    recorded.sort_by(|a, b| a.1.cmp(&b.1));
    assert_eq!(
        recorded,
        [
            deleted("0000001", 4),
            deleted("nightly", 7),
            deleted("v1", 2)
        ]
    );
    assert_eq!(events(&db, REPO).await[..history.len()], history);

    assert_eq!(expire(&db).await, Expired::default());
    assert_eq!(events(&db, REPO).await.len(), history.len() + 3);
}

#[sqlx::test(migrations = false)]
async fn deletes_the_manifests_that_stayed_without_a_tag_for_too_long(db: PgPool) {
    let server = TestServer::start(&db).await;
    let tagged = push(&server, REPO, "v1", &manifest(1)).await;
    let untagged = push_untagged(&server, REPO, &manifest(2)).await;
    let child = manifest(3);
    let listed = push_untagged(&server, REPO, &child).await;
    let listing = push(&server, REPO, "multi", &index(&[&child])).await;
    set_rules(
        &db,
        root(&db).await,
        json!({"delete_untagged_after": "24h"}),
    )
    .await;
    let everything = sorted([
        tagged.clone(),
        untagged.clone(),
        listed.clone(),
        listing.clone(),
    ]);

    assert_eq!(expire(&db).await, Expired::default());
    age_manifests(&db, "23 hours").await;
    assert_eq!(expire(&db).await, Expired::default());
    assert_eq!(manifests(&db, REPO).await, everything);

    age_manifests(&db, "1 hour").await;
    assert_eq!(
        expire(&db).await,
        Expired {
            manifests: 1,
            ..Expired::default()
        }
    );
    assert_eq!(
        manifests(&db, REPO).await,
        sorted([tagged, listed, listing])
    );
    assert_eq!(tags(&db, REPO).await, ["multi", "v1"]);
    assert_eq!(
        status_of(&server, REPO, &untagged).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        deletions(&db, REPO).await,
        [(
            "manifest.delete".to_owned(),
            None,
            untagged,
            None,
            json!({"by": "retention", "namespace": ""})
        )]
    );
    assert_eq!(expire(&db).await, Expired::default());
}

#[sqlx::test(migrations = false)]
async fn deletes_in_one_pass_what_a_deleted_manifest_kept(db: PgPool) {
    let server = TestServer::start(&db).await;
    let (first, second) = (manifest(1), manifest(2));
    push_untagged(&server, REPO, &first).await;
    push_untagged(&server, REPO, &second).await;
    let listing = index(&[&first, &second]);
    push(&server, REPO, "pr-7", &listing).await;
    let signature = referrer(3, &listing);
    push_untagged(&server, REPO, &signature).await;
    push_untagged(&server, REPO, &referrer(4, &first)).await;
    push_untagged(&server, REPO, &referrer(5, &signature)).await;

    let kept = push(&server, REPO, "latest", &manifest(6)).await;
    let kept_too = push_untagged(&server, REPO, &referrer(7, &manifest(6))).await;
    age_manifests(&db, "2 hours").await;
    set_rules(
        &db,
        root(&db).await,
        json!({"keep": [{"pattern": "^latest$"}], "delete_untagged_after": "1h"}),
    )
    .await;

    assert_eq!(
        expire(&db).await,
        Expired {
            tags: 1,
            manifests: 6,
            failed: 0,
        }
    );
    assert_eq!(manifests(&db, REPO).await, sorted([kept, kept_too]));
    assert_eq!(tags(&db, REPO).await, ["latest"]);

    let deleted = deletions(&db, REPO).await;
    let place = |manifest: &[u8]| {
        let digest = sha256(manifest);
        let found = deleted.iter().position(|event| {
            let (kind, _, deleted, ..) = event;
            kind == "manifest.delete" && *deleted == digest
        });
        found.unwrap()
    };
    assert_eq!(deleted.len(), 7);
    assert_eq!(deleted[0].0, "tag.delete");
    assert_eq!(place(&listing), 1);
    assert!(place(&first) > place(&listing));
    assert!(place(&signature) > place(&listing));
    assert!(place(&referrer(4, &first)) > place(&first));
    assert!(place(&referrer(5, &signature)) > place(&signature));
    assert_eq!(expire(&db).await, Expired::default());
}

#[sqlx::test(migrations = false)]
async fn keeps_a_referrer_for_as_long_as_its_subject(db: PgPool) {
    let server = TestServer::start(&db).await;
    let subject = manifest(1);
    let tagged = push(&server, REPO, "v1", &subject).await;
    let signature = push_untagged(&server, REPO, &referrer(2, &subject)).await;
    let early = push_untagged(&server, REPO, &referrer(3, &manifest(4))).await;
    set_rules(&db, root(&db).await, json!({"delete_untagged_after": "1d"})).await;

    assert_eq!(expire(&db).await, Expired::default());
    age_manifests(&db, "400 days").await;
    assert_eq!(
        expire(&db).await,
        Expired {
            manifests: 1,
            ..Expired::default()
        }
    );
    assert_eq!(
        manifests(&db, REPO).await,
        sorted([tagged.clone(), signature.clone()])
    );
    assert_eq!(
        status_of(&server, REPO, &early).await,
        StatusCode::NOT_FOUND
    );

    let url = format!("{}/v2/{REPO}/manifests/{tagged}", server.url);
    let response = server.client().delete(url).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(manifests(&db, REPO).await, [signature]);
    assert_eq!(
        expire(&db).await,
        Expired {
            manifests: 1,
            ..Expired::default()
        }
    );
    assert_eq!(manifests(&db, REPO).await, [""; 0]);
}

#[sqlx::test(migrations = false)]
async fn leaves_a_tag_that_was_pushed_since_the_rules_found_it(db: PgPool) {
    let server = TestServer::start(&db).await;
    let root = root(&db).await;
    push(&server, REPO, "pr-7", &manifest(1)).await;
    push(&server, REPO, "pr-8", &manifest(2)).await;
    push(&server, REPO, "v1", &manifest(3)).await;
    set_rules(&db, root, json!({"keep": [{"pattern": "^v"}]})).await;
    let rules = rules_of(&db, root).await;
    let repo = repo(&db, REPO).await;

    let expired = rules.policy().expired_tags(&db, repo.id).await.unwrap();
    let names: Vec<&str> = expired.iter().map(|tag| tag.name.as_str()).collect();
    assert_eq!(names, ["pr-7", "pr-8"]);
    push(&server, REPO, "pr-7", &manifest(1)).await;

    assert_eq!(rules.delete_tags(&db, &repo, &expired).await.unwrap(), 1);
    assert_eq!(tags(&db, REPO).await, ["pr-7", "v1"]);
    assert_eq!(rules.delete_tags(&db, &repo, &expired).await.unwrap(), 0);
    assert_eq!(deletions(&db, REPO).await.len(), 1);
}

#[sqlx::test(migrations = false)]
async fn deletes_nothing_by_rules_that_a_repository_is_no_longer_under(db: PgPool) {
    let server = TestServer::start(&db).await;
    let root = root(&db).await;
    push(&server, REPO, "pr-7", &manifest(1)).await;
    push_untagged(&server, REPO, &manifest(2)).await;
    age_manifests(&db, "2 days").await;
    let strict = json!({"keep": [{"pattern": "^v"}], "delete_untagged_after": "1d"});
    set_rules(&db, root, strict.clone()).await;
    let rules = rules_of(&db, root).await;
    let repo = repo(&db, REPO).await;
    let expired = rules.policy().expired_tags(&db, repo.id).await.unwrap();
    assert_eq!(expired.len(), 1);

    let delete_manifests = async || {
        let mut tx = db.begin().await.unwrap();
        let batch = rules.delete_manifests(&mut tx, &repo, None).await.unwrap();
        tx.commit().await.unwrap();
        batch.removed
    };
    for other in [
        json!({"keep": [{"pattern": "^v"}, {"pattern": "^pr-"}], "delete_untagged_after": "1d"}),
        json!({"keep": [{"pattern": "^v"}], "delete_untagged_after": "30d"}),
        json!({}),
    ] {
        set_rules(&db, root, other).await;
        assert_eq!(rules.delete_tags(&db, &repo, &expired).await.unwrap(), 0);
        assert_eq!(delete_manifests().await, 0);
    }

    set_rules(&db, root, strict).await;
    let mut tx = db.begin().await.unwrap();
    let library = Prefix::parse("library/").unwrap();
    let created = namespaces::create(&mut tx, &library, Visibility::Private).await;
    assert!(created.unwrap().is_some());
    tx.commit().await.unwrap();
    assert_eq!(rules.delete_tags(&db, &repo, &expired).await.unwrap(), 0);
    assert_eq!(delete_manifests().await, 0);
    assert_eq!(expire(&db).await, Expired::default());
    assert_eq!(tags(&db, REPO).await, ["pr-7"]);
    assert_eq!(manifests(&db, REPO).await.len(), 2);
    assert_eq!(deletions(&db, REPO).await, []);
}

#[sqlx::test(migrations = false)]
async fn passes_over_a_manifest_that_a_push_is_about_to_list(db: PgPool) {
    let server = TestServer::start(&db).await;
    let child = manifest(1);
    let listed = push_untagged(&server, REPO, &child).await;
    age_manifests(&db, "2 days").await;
    push(&server, REPO, "multi", &manifest(2)).await;
    set_rules(&db, root(&db).await, json!({"delete_untagged_after": "1d"})).await;

    // The push stops once its references are in: it waits for the tag.
    let mut tx = db.begin().await.unwrap();
    sqlx::query!("SELECT FROM tags WHERE name = 'multi' FOR UPDATE")
        .execute(&mut *tx)
        .await
        .unwrap();
    let listing = index(&[&child]);
    let pass = async {
        held_up(&db).await;
        let expired = expire(&db).await;
        tx.commit().await.unwrap();
        expired
    };
    let (response, expired) = tokio::join!(put(&server, REPO, "multi", &listing), pass);
    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(expired, Expired::default());

    assert_eq!(expire(&db).await, Expired::default());
    assert!(manifests(&db, REPO).await.contains(&listed));
    assert_eq!(status_of(&server, REPO, &listed).await, StatusCode::OK);
}

#[sqlx::test(migrations = false)]
async fn lets_a_push_bring_back_the_manifest_that_it_deletes(db: PgPool) {
    let server = TestServer::start(&db).await;
    let root = root(&db).await;
    let pushed = manifest(1);
    let digest = push_untagged(&server, REPO, &pushed).await;
    age_manifests(&db, "2 days").await;
    set_rules(&db, root, json!({"delete_untagged_after": "1d"})).await;
    let rules = rules_of(&db, root).await;
    let repo = repo(&db, REPO).await;

    let mut tx = db.begin().await.unwrap();
    let batch = rules.delete_manifests(&mut tx, &repo, None).await.unwrap();
    assert_eq!((batch.removed, batch.last), (1, None));
    let delete = async {
        held_up(&db).await;
        tx.commit().await.unwrap();
    };
    let (response, ()) = tokio::join!(put(&server, REPO, "v1", &pushed), delete);
    assert_eq!(response.status(), StatusCode::CREATED);

    assert_eq!(manifests(&db, REPO).await, [digest]);
    assert_eq!(tags(&db, REPO).await, ["v1"]);
    assert_eq!(status_of(&server, REPO, "v1").await, StatusCode::OK);
    let history: Vec<String> = events(&db, REPO).await.into_iter().map(|e| e.0).collect();
    assert_eq!(history, ["manifest.delete", "tag.push"]);
    assert_eq!(expire(&db).await, Expired::default());
}

#[sqlx::test(migrations = false)]
async fn refuses_an_index_that_lists_a_manifest_that_it_deletes(db: PgPool) {
    let server = TestServer::start(&db).await;
    let root = root(&db).await;
    let child = manifest(1);
    push_untagged(&server, REPO, &child).await;
    age_manifests(&db, "2 days").await;
    set_rules(&db, root, json!({"delete_untagged_after": "1d"})).await;
    let rules = rules_of(&db, root).await;
    let repo = repo(&db, REPO).await;

    let mut tx = db.begin().await.unwrap();
    let batch = rules.delete_manifests(&mut tx, &repo, None).await.unwrap();
    assert_eq!(batch.removed, 1);
    let delete = async {
        held_up(&db).await;
        tx.commit().await.unwrap();
    };
    let listing = index(&[&child]);
    let (response, ()) = tokio::join!(put(&server, REPO, "multi", &listing), delete);
    assert_eq!(
        failure(response).await,
        (StatusCode::BAD_REQUEST, "MANIFEST_BLOB_UNKNOWN".to_owned())
    );
    assert_eq!(manifests(&db, REPO).await, [""; 0]);
    assert_eq!(tags(&db, REPO).await, [""; 0]);

    push_untagged(&server, REPO, &child).await;
    push(&server, REPO, "multi", &listing).await;
    age_manifests(&db, "2 days").await;
    assert_eq!(expire(&db).await, Expired::default());
}

#[sqlx::test(migrations = false)]
async fn goes_on_after_rules_that_it_cannot_read(db: PgPool) {
    let server = TestServer::start(&db).await;
    let newer = namespace(&db, "newer/", "private").await;
    let broken = namespace(&db, "broken/", "private").await;
    let team = namespace(&db, "team/", "private").await;
    store_rules(
        &db,
        newer,
        json!({"keep": [{"pattern": "^v", "pulled_within": "90d"}]}),
    )
    .await;
    store_rules(&db, broken, json!({"keep": [{"pattern": "(v"}]})).await;
    set_rules(&db, team, json!({"keep": [{"pattern": "^v"}]})).await;
    for repo in ["newer/app", "broken/app", "team/app"] {
        push(&server, repo, "nightly", &manifest(1)).await;
    }

    assert!(Retention::of(&db, newer).await.is_err());
    assert!(Retention::of(&db, broken).await.is_err());
    assert!(Retention::of(&db, root(&db).await).await.unwrap().is_none());
    assert_eq!(
        expire(&db).await,
        Expired {
            tags: 1,
            manifests: 0,
            failed: 2,
        }
    );
    assert_eq!(tags(&db, "newer/app").await, ["nightly"]);
    assert_eq!(tags(&db, "broken/app").await, ["nightly"]);
    assert_eq!(tags(&db, "team/app").await, [""; 0]);
}

#[sqlx::test(migrations = false)]
async fn leaves_the_blobs_of_what_it_deletes_to_garbage_collection(db: PgPool) {
    let server = TestServer::start(&db).await;
    let image = image_in(&server, REPO, 1).await;
    let digest = push(&server, REPO, "pr-7", &image).await;
    age_manifests(&db, "2 hours").await;
    set_rules(
        &db,
        root(&db).await,
        json!({"keep": [{"pattern": "^v"}], "delete_untagged_after": "1h"}),
    )
    .await;

    assert_eq!(
        expire(&db).await,
        Expired {
            tags: 1,
            manifests: 1,
            failed: 0,
        }
    );
    assert_eq!(
        status_of(&server, REPO, &digest).await,
        StatusCode::NOT_FOUND
    );
    let links = sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM repo_blobs"#);
    assert_eq!(links.fetch_one(&db).await.unwrap(), 2);

    let collected = gc::collect(&db, Duration::ZERO).await.unwrap();
    assert_eq!(
        collected,
        Collected {
            marked: 2,
            unmarked: 0,
            unlinked: 2,
            blobs: 2,
            repos: 1,
        }
    );
    sweep(&db).await;
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn goes_through_more_than_a_batch_holds(db: PgPool) {
    let root = root(&db).await;
    let count = 2 * BATCH as i32 + 1;
    sqlx::query!(
        "INSERT INTO repos (name, namespace_id)
         SELECT 'library/app' || number, $2 FROM generate_series(1, $1) AS number",
        BATCH as i32 + 1,
        root
    )
    .execute(&db)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO manifests (repo_id, digest, media_type, raw, pushed_at)
         SELECT repos.id, 'sha256:' || lpad(to_hex(number), 64, '0'), $2, '{}',
                now() - interval '2 days' - number * interval '1 second'
         FROM repos
         JOIN generate_series(1, $1) AS number ON repos.name = 'library/app1' OR number <= 2",
        count,
        OCI_INDEX
    )
    .execute(&db)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO tags (repo_id, name, manifest, pushed_at)
         SELECT repo_id, 'pr-' || right(digest, 8), digest, pushed_at FROM manifests"
    )
    .execute(&db)
    .await
    .unwrap();
    set_rules(
        &db,
        root,
        json!({"keep": [{"pattern": "", "most_recent": 1}], "delete_untagged_after": "1d"}),
    )
    .await;

    let deleted = 2 * BATCH as u64 + BATCH as u64;
    assert_eq!(
        expire(&db).await,
        Expired {
            tags: deleted,
            manifests: deleted,
            failed: 0,
        }
    );
    let left = sqlx::query!(
        r#"SELECT count(*) AS "tags!", count(DISTINCT repo_id) AS "repos!",
                  count(*) FILTER (WHERE name = 'pr-00000001') AS "latest!"
           FROM tags"#
    )
    .fetch_one(&db)
    .await
    .unwrap();
    let repos = BATCH as i64 + 1;
    assert_eq!((left.tags, left.repos, left.latest), (repos, repos, repos));
    let manifests = sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM manifests"#);
    assert_eq!(manifests.fetch_one(&db).await.unwrap(), repos);
    let recorded = sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM events"#);
    assert_eq!(recorded.fetch_one(&db).await.unwrap(), 2 * deleted as i64);
    assert_eq!(expire(&db).await, Expired::default());
}

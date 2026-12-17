//! What the schema guarantees by itself, whatever the code above it does.

use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::error::ErrorKind::{self, CheckViolation, ForeignKeyViolation, UniqueViolation};
use sqlx::postgres::PgQueryResult;

use crate::common::root_namespace;

type Outcome = sqlx::Result<PgQueryResult>;

fn digest(n: u8) -> String {
    format!("sha256:{n:064x}")
}

/// The outcome of a statement whose result doesn't matter.
fn done() -> PgQueryResult {
    PgQueryResult::default()
}

#[track_caller]
fn assert_violates(outcome: Outcome, kind: ErrorKind, constraint: &str) {
    match outcome {
        Err(sqlx::Error::Database(err)) => {
            assert_eq!((err.kind(), err.constraint()), (kind, Some(constraint)));
        }
        other => panic!("expected a violation of {constraint}, got {other:?}"),
    }
}

async fn insert_repo(db: &PgPool, name: &str) -> sqlx::Result<i64> {
    let mut connection = db.acquire().await?;
    let root = root_namespace(&mut connection).await;
    insert_repo_in(db, root, name).await
}

async fn insert_repo_in(db: &PgPool, namespace: i64, name: &str) -> sqlx::Result<i64> {
    sqlx::query_scalar!(
        "INSERT INTO repos (name, namespace_id) VALUES ($1, $2) RETURNING id",
        name,
        namespace
    )
    .fetch_one(db)
    .await
}

async fn insert_blob(db: &PgPool, digest: &str) -> Outcome {
    sqlx::query!(
        "INSERT INTO blobs (digest, size, storage_key) VALUES ($1, 0, 'blobs/' || $1)",
        digest
    )
    .execute(db)
    .await
}

async fn insert_link(db: &PgPool, repo: i64, blob: &str) -> Outcome {
    sqlx::query!(
        "INSERT INTO repo_blobs (repo_id, digest) VALUES ($1, $2)",
        repo,
        blob
    )
    .execute(db)
    .await
}

async fn insert_manifest(db: &PgPool, repo: i64, digest: &str) -> Outcome {
    insert_referrer(db, repo, digest, None).await
}

async fn insert_referrer(db: &PgPool, repo: i64, digest: &str, subject: Option<&str>) -> Outcome {
    sqlx::query!(
        "INSERT INTO manifests (repo_id, digest, media_type, subject, raw)
         VALUES ($1, $2, 'application/vnd.oci.image.manifest.v1+json', $3, '{}')",
        repo,
        digest,
        subject
    )
    .execute(db)
    .await
}

async fn insert_manifest_blob(db: &PgPool, repo: i64, manifest: &str, blob: &str) -> Outcome {
    sqlx::query!(
        "INSERT INTO manifest_blobs (repo_id, manifest, blob) VALUES ($1, $2, $3)",
        repo,
        manifest,
        blob
    )
    .execute(db)
    .await
}

async fn insert_manifest_child(db: &PgPool, repo: i64, parent: &str, child: &str) -> Outcome {
    sqlx::query!(
        "INSERT INTO manifest_children (repo_id, parent, child) VALUES ($1, $2, $3)",
        repo,
        parent,
        child
    )
    .execute(db)
    .await
}

async fn insert_tag(db: &PgPool, repo: i64, name: &str, manifest: &str) -> Outcome {
    sqlx::query!(
        "INSERT INTO tags (repo_id, name, manifest) VALUES ($1, $2, $3)",
        repo,
        name,
        manifest
    )
    .execute(db)
    .await
}

async fn insert_upload(db: &PgPool, repo: i64) -> Outcome {
    sqlx::query!(
        "INSERT INTO uploads (repo_id, algorithm, hash_state) VALUES ($1, 'sha256', '')",
        repo
    )
    .execute(db)
    .await
}

async fn insert_upload_part(db: &PgPool, repo: i64) -> Outcome {
    sqlx::query!(
        "INSERT INTO upload_parts (upload_id, number, part_id, size)
         SELECT id, 1, 'part', 1 FROM uploads WHERE repo_id = $1",
        repo
    )
    .execute(db)
    .await
}

async fn delete_repo(db: &PgPool, repo: i64) -> Outcome {
    sqlx::query!("DELETE FROM repos WHERE id = $1", repo)
        .execute(db)
        .await
}

async fn delete_blob(db: &PgPool, digest: &str) -> Outcome {
    sqlx::query!("DELETE FROM blobs WHERE digest = $1", digest)
        .execute(db)
        .await
}

async fn delete_link(db: &PgPool, repo: i64, blob: &str) -> Outcome {
    sqlx::query!(
        "DELETE FROM repo_blobs WHERE repo_id = $1 AND digest = $2",
        repo,
        blob
    )
    .execute(db)
    .await
}

async fn delete_manifest(db: &PgPool, repo: i64, digest: &str) -> Outcome {
    sqlx::query!(
        "DELETE FROM manifests WHERE repo_id = $1 AND digest = $2",
        repo,
        digest
    )
    .execute(db)
    .await
}

async fn delete_tag(db: &PgPool, repo: i64, name: &str) -> Outcome {
    sqlx::query!(
        "DELETE FROM tags WHERE repo_id = $1 AND name = $2",
        repo,
        name
    )
    .execute(db)
    .await
}

async fn delete_uploads(db: &PgPool, repo: i64) -> Outcome {
    sqlx::query!("DELETE FROM uploads WHERE repo_id = $1", repo)
        .execute(db)
        .await
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn refuses_to_delete_a_manifest_that_a_tag_points_at(db: PgPool) -> sqlx::Result<()> {
    let repo = insert_repo(&db, "library/app").await?;
    let image = digest(1);
    insert_manifest(&db, repo, &image).await?;
    insert_tag(&db, repo, "latest", &image).await?;

    assert_violates(
        delete_manifest(&db, repo, &image).await,
        ForeignKeyViolation,
        "tags_repo_id_manifest_fkey",
    );

    delete_tag(&db, repo, "latest").await?;
    delete_manifest(&db, repo, &image).await?;
    Ok(())
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn refuses_to_delete_a_manifest_that_an_index_lists(db: PgPool) -> sqlx::Result<()> {
    let repo = insert_repo(&db, "library/app").await?;
    let (index, image) = (digest(1), digest(2));
    insert_manifest(&db, repo, &image).await?;
    insert_manifest(&db, repo, &index).await?;
    insert_manifest_child(&db, repo, &index, &image).await?;

    assert_violates(
        delete_manifest(&db, repo, &image).await,
        ForeignKeyViolation,
        "manifest_children_repo_id_child_fkey",
    );

    delete_manifest(&db, repo, &index).await?;
    delete_manifest(&db, repo, &image).await?;
    Ok(())
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn refuses_to_remove_a_blob_that_a_manifest_uses(db: PgPool) -> sqlx::Result<()> {
    let repo = insert_repo(&db, "library/app").await?;
    let (image, layer) = (digest(1), digest(2));
    insert_blob(&db, &layer).await?;
    insert_link(&db, repo, &layer).await?;
    insert_manifest(&db, repo, &image).await?;
    insert_manifest_blob(&db, repo, &image, &layer).await?;

    assert_violates(
        delete_link(&db, repo, &layer).await,
        ForeignKeyViolation,
        "manifest_blobs_repo_id_blob_fkey",
    );
    assert_violates(
        delete_blob(&db, &layer).await,
        ForeignKeyViolation,
        "repo_blobs_digest_fkey",
    );

    delete_manifest(&db, repo, &image).await?;
    delete_link(&db, repo, &layer).await?;
    delete_blob(&db, &layer).await?;
    Ok(())
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn refuses_a_reference_into_another_repository(db: PgPool) -> sqlx::Result<()> {
    let app = insert_repo(&db, "library/app").await?;
    let other = insert_repo(&db, "library/other").await?;
    let (index, image, layer) = (digest(1), digest(2), digest(3));
    insert_manifest(&db, app, &index).await?;
    insert_manifest(&db, other, &image).await?;
    insert_blob(&db, &layer).await?;
    insert_link(&db, other, &layer).await?;

    assert_violates(
        insert_manifest_blob(&db, app, &index, &layer).await,
        ForeignKeyViolation,
        "manifest_blobs_repo_id_blob_fkey",
    );
    assert_violates(
        insert_manifest_child(&db, app, &index, &image).await,
        ForeignKeyViolation,
        "manifest_children_repo_id_child_fkey",
    );
    assert_violates(
        insert_tag(&db, app, "latest", &image).await,
        ForeignKeyViolation,
        "tags_repo_id_manifest_fkey",
    );
    Ok(())
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn refuses_to_delete_a_repository_that_is_not_empty(db: PgPool) -> sqlx::Result<()> {
    let repo = insert_repo(&db, "library/app").await?;
    let (image, layer) = (digest(1), digest(2));

    insert_blob(&db, &layer).await?;
    insert_link(&db, repo, &layer).await?;
    assert_violates(
        delete_repo(&db, repo).await,
        ForeignKeyViolation,
        "repo_blobs_repo_id_fkey",
    );
    delete_link(&db, repo, &layer).await?;

    insert_manifest(&db, repo, &image).await?;
    assert_violates(
        delete_repo(&db, repo).await,
        ForeignKeyViolation,
        "manifests_repo_id_fkey",
    );
    delete_manifest(&db, repo, &image).await?;

    insert_upload(&db, repo).await?;
    assert_violates(
        delete_repo(&db, repo).await,
        ForeignKeyViolation,
        "uploads_repo_id_fkey",
    );
    delete_uploads(&db, repo).await?;

    delete_repo(&db, repo).await?;
    Ok(())
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn deletes_the_parts_of_an_upload_with_it(db: PgPool) -> sqlx::Result<()> {
    let repo = insert_repo(&db, "library/app").await?;
    insert_upload(&db, repo).await?;
    assert_eq!(insert_upload_part(&db, repo).await?.rows_affected(), 1);

    delete_uploads(&db, repo).await?;
    Ok(())
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn refuses_a_digest_that_is_not_canonical(db: PgPool) -> sqlx::Result<()> {
    let hex = "ab".repeat(32);
    for malformed in [
        hex.clone(),
        format!("sha256:{}", &hex[1..]),
        format!("sha256:{hex}0"),
        format!("sha256:{}", hex.to_uppercase()),
        format!("SHA256:{hex}"),
        format!("sha512:{hex}"),
        format!("sha384:{}", "ab".repeat(48)),
        format!("sha256:{hex}\n"),
        format!(" sha256:{hex}"),
    ] {
        assert_violates(
            insert_blob(&db, &malformed).await,
            CheckViolation,
            "blobs_digest_check",
        );
    }
    insert_blob(&db, &format!("sha256:{hex}")).await?;
    insert_blob(&db, &format!("sha512:{hex}{hex}")).await?;

    let repo = insert_repo(&db, "library/app").await?;
    assert_violates(
        insert_manifest(&db, repo, &hex).await,
        CheckViolation,
        "manifests_digest_check",
    );
    assert_violates(
        insert_referrer(&db, repo, &digest(1), Some(&hex)).await,
        CheckViolation,
        "manifests_subject_check",
    );
    insert_referrer(&db, repo, &digest(1), Some(&digest(2))).await?;
    Ok(())
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn sorts_names_by_bytes(db: PgPool) -> sqlx::Result<()> {
    for name in [
        "library_app",
        "libraryapp",
        "library/app",
        "library-app",
        "library0",
        "library.app",
    ] {
        insert_repo(&db, name).await?;
    }
    let repos = sqlx::query_scalar!("SELECT name FROM repos ORDER BY name")
        .fetch_all(&db)
        .await?;
    assert_eq!(
        repos,
        [
            "library-app",
            "library.app",
            "library/app",
            "library0",
            "library_app",
            "libraryapp",
        ]
    );

    let repo = insert_repo(&db, "library/tags").await?;
    insert_manifest(&db, repo, &digest(1)).await?;
    for name in ["latest", "Zulu", "_internal", "1.0", "v1", "V1"] {
        insert_tag(&db, repo, name, &digest(1)).await?;
    }
    let tags = sqlx::query_scalar!(
        "SELECT name FROM tags WHERE repo_id = $1 ORDER BY name",
        repo
    )
    .fetch_all(&db)
    .await?;
    assert_eq!(tags, ["1.0", "V1", "Zulu", "_internal", "latest", "v1"]);
    Ok(())
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn has_an_index_for_every_foreign_key(db: PgPool) -> sqlx::Result<()> {
    let unindexed = sqlx::query_scalar!(
        "SELECT conname
         FROM pg_constraint
         WHERE contype = 'f'
           AND NOT EXISTS (
               SELECT FROM pg_index
               WHERE indrelid = conrelid
                 AND indpred IS NULL
                 AND (indkey::SMALLINT[])[0:cardinality(conkey) - 1] @> conkey
           )"
    )
    .fetch_all(&db)
    .await?;
    assert!(
        unindexed.is_empty(),
        "deleting a row they reference scans the referencing table: {unindexed:?}"
    );
    Ok(())
}

async fn insert_namespace(db: &PgPool, prefix: &str) -> sqlx::Result<i64> {
    sqlx::query_scalar!(
        "INSERT INTO namespaces (prefix) VALUES ($1) RETURNING id",
        prefix
    )
    .fetch_one(db)
    .await
}

async fn insert_principal(
    db: &PgPool,
    kind: &str,
    name: &str,
    oidc_sub: Option<&str>,
    managed: bool,
) -> sqlx::Result<i64> {
    sqlx::query_scalar!(
        "INSERT INTO principals (kind, name, oidc_sub, managed) VALUES ($1, $2, $3, $4)
         RETURNING id",
        kind,
        name,
        oidc_sub,
        managed
    )
    .fetch_one(db)
    .await
}

async fn insert_robot(db: &PgPool, name: &str) -> sqlx::Result<i64> {
    insert_principal(db, "robot", name, None, false).await
}

async fn insert_token(db: &PgPool, principal: i64, name: &str, hash: &[u8]) -> Outcome {
    sqlx::query!(
        "INSERT INTO tokens (principal_id, name, hash) VALUES ($1, $2, $3)",
        principal,
        name,
        hash
    )
    .execute(db)
    .await
}

async fn insert_grant(db: &PgPool, namespace: i64, principal: i64, perms: &[&str]) -> Outcome {
    let perms: Vec<String> = perms.iter().map(|&name| name.to_owned()).collect();
    sqlx::query!(
        "INSERT INTO grants (namespace_id, principal_id, perms) VALUES ($1, $2, $3)",
        namespace,
        principal,
        &perms
    )
    .execute(db)
    .await
}

async fn delete_namespace(db: &PgPool, namespace: i64) -> Outcome {
    sqlx::query!("DELETE FROM namespaces WHERE id = $1", namespace)
        .execute(db)
        .await
}

/// The numbers of tokens and of grants that the database has.
async fn credentials(db: &PgPool) -> sqlx::Result<(i64, i64)> {
    let row = sqlx::query!(
        r#"SELECT (SELECT count(*) FROM tokens) AS "tokens!",
                  (SELECT count(*) FROM grants) AS "grants!""#
    )
    .fetch_one(db)
    .await?;
    Ok((row.tokens, row.grants))
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn refuses_a_repository_without_a_namespace(db: PgPool) -> sqlx::Result<()> {
    let outcome = sqlx::query!("INSERT INTO repos (name) VALUES ('library/app')")
        .execute(&db)
        .await;
    match outcome {
        Err(sqlx::Error::Database(err)) => assert_eq!(err.kind(), ErrorKind::NotNullViolation),
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert_violates(
        insert_repo_in(&db, 1, "library/app").await.map(|_| done()),
        ForeignKeyViolation,
        "repos_namespace_id_fkey",
    );
    Ok(())
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn refuses_to_delete_a_namespace_that_has_a_repository(db: PgPool) -> sqlx::Result<()> {
    let namespace = insert_namespace(&db, "library/").await?;
    let other = insert_namespace(&db, "").await?;
    let repo = insert_repo_in(&db, namespace, "library/app").await?;

    assert_violates(
        delete_namespace(&db, namespace).await,
        ForeignKeyViolation,
        "repos_namespace_id_fkey",
    );

    sqlx::query!(
        "UPDATE repos SET namespace_id = $2 WHERE id = $1",
        repo,
        other
    )
    .execute(&db)
    .await?;
    delete_namespace(&db, namespace).await?;
    Ok(())
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn refuses_a_second_namespace_of_a_prefix(db: PgPool) -> sqlx::Result<()> {
    insert_namespace(&db, "library/").await?;
    insert_namespace(&db, "library").await?;

    assert_violates(
        insert_namespace(&db, "library/").await.map(|_| done()),
        UniqueViolation,
        "namespaces_prefix_key",
    );
    let outcome =
        sqlx::query!("INSERT INTO namespaces (prefix, visibility) VALUES ('', 'internal')")
            .execute(&db)
            .await;
    assert_violates(outcome, CheckViolation, "namespaces_visibility_check");
    Ok(())
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn refuses_a_principal_whose_kind_and_identity_disagree(db: PgPool) -> sqlx::Result<()> {
    insert_principal(&db, "user", "user@example.com", Some("sub-1"), false).await?;
    insert_principal(&db, "robot", "ci", None, false).await?;
    insert_principal(&db, "robot", "deploy", None, true).await?;

    for (kind, oidc_sub, managed, constraint) in [
        ("user", None, false, "principals_oidc_sub_check"),
        ("robot", Some("sub-2"), false, "principals_oidc_sub_check"),
        ("user", Some("sub-2"), true, "principals_managed_check"),
        ("group", None, false, "principals_kind_check"),
    ] {
        let outcome = insert_principal(&db, kind, "other", oidc_sub, managed).await;
        assert_violates(outcome.map(|_| done()), CheckViolation, constraint);
    }
    let outcome = insert_principal(&db, "robot", "ci", None, false).await;
    assert_violates(
        outcome.map(|_| done()),
        UniqueViolation,
        "principals_name_key",
    );
    let outcome = insert_principal(&db, "user", "other@example.com", Some("sub-1"), false).await;
    assert_violates(
        outcome.map(|_| done()),
        UniqueViolation,
        "principals_oidc_sub_key",
    );
    Ok(())
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn refuses_a_token_hash_that_is_no_sha256_or_is_taken(db: PgPool) -> sqlx::Result<()> {
    let robot = insert_robot(&db, "ci").await?;
    let other = insert_robot(&db, "deploy").await?;
    insert_token(&db, robot, "laptop", &[1; 32]).await?;
    insert_token(&db, other, "laptop", &[2; 32]).await?;

    for hash in [&[3; 31][..], &[3; 33], &[]] {
        assert_violates(
            insert_token(&db, robot, "short", hash).await,
            CheckViolation,
            "tokens_hash_check",
        );
    }
    assert_violates(
        insert_token(&db, other, "copy", &[1; 32]).await,
        UniqueViolation,
        "tokens_hash_key",
    );
    assert_violates(
        insert_token(&db, robot, "laptop", &[3; 32]).await,
        UniqueViolation,
        "tokens_principal_id_name_key",
    );
    Ok(())
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn refuses_a_grant_of_other_than_the_fewest_known_permissions(
    db: PgPool,
) -> sqlx::Result<()> {
    let namespace = insert_namespace(&db, "").await?;
    let robot = insert_robot(&db, "ci").await?;
    let other = insert_robot(&db, "deploy").await?;
    insert_grant(&db, namespace, robot, &["admin"]).await?;

    for perms in [
        &[][..],
        &["read"],
        &["pull", "write"],
        &["Pull"],
        &[""],
        &["pull", "pull"],
        &["pull", "push"],
        &["delete", "pull"],
        &["push", "delete", "admin"],
        &["pull", "push", "delete", "admin"],
    ] {
        assert_violates(
            insert_grant(&db, namespace, other, perms).await,
            CheckViolation,
            "grants_perms_check",
        );
    }
    assert_violates(
        insert_grant(&db, namespace, robot, &["pull"]).await,
        UniqueViolation,
        "grants_pkey",
    );
    let fewest = [&["pull"][..], &["push"], &["delete"], &["pull", "delete"]];
    for (n, perms) in fewest.into_iter().enumerate() {
        let robot = insert_robot(&db, &format!("robot-{n}")).await?;
        insert_grant(&db, namespace, robot, perms).await?;
    }
    insert_grant(&db, namespace, other, &["push", "delete"]).await?;
    Ok(())
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn deletes_tokens_and_grants_with_their_principal(db: PgPool) -> sqlx::Result<()> {
    let namespace = insert_namespace(&db, "").await?;
    let robot = insert_robot(&db, "ci").await?;
    let other = insert_robot(&db, "deploy").await?;
    for (principal, hash) in [(robot, [1; 32]), (other, [2; 32])] {
        insert_token(&db, principal, "laptop", &hash).await?;
        insert_grant(&db, namespace, principal, &["pull"]).await?;
    }

    sqlx::query!("DELETE FROM principals WHERE id = $1", robot)
        .execute(&db)
        .await?;
    assert_eq!(credentials(&db).await?, (1, 1));
    Ok(())
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn deletes_grants_with_their_namespace(db: PgPool) -> sqlx::Result<()> {
    let namespace = insert_namespace(&db, "library/").await?;
    let other = insert_namespace(&db, "").await?;
    let robot = insert_robot(&db, "ci").await?;
    insert_token(&db, robot, "laptop", &[1; 32]).await?;
    insert_grant(&db, namespace, robot, &["pull"]).await?;
    insert_grant(&db, other, robot, &["pull"]).await?;

    delete_namespace(&db, namespace).await?;
    assert_eq!(credentials(&db).await?, (1, 1));
    Ok(())
}

async fn insert_rules(db: &PgPool, namespace: i64, rules: Value) -> Outcome {
    sqlx::query!(
        "INSERT INTO retention (namespace_id, rules) VALUES ($1, $2)",
        namespace,
        rules
    )
    .execute(db)
    .await
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn keeps_one_object_of_retention_rules_for_a_namespace(db: PgPool) -> sqlx::Result<()> {
    let namespace = insert_namespace(&db, "library/").await?;
    let other = insert_namespace(&db, "").await?;

    for rules in [json!([]), json!("keep"), json!(null)] {
        assert_violates(
            insert_rules(&db, namespace, rules).await,
            CheckViolation,
            "retention_rules_check",
        );
    }
    insert_rules(&db, namespace, json!({})).await?;
    insert_rules(&db, other, json!({"delete_untagged_after": "24h"})).await?;
    assert_violates(
        insert_rules(&db, namespace, json!({})).await,
        UniqueViolation,
        "retention_pkey",
    );
    assert_violates(
        insert_rules(&db, 0, json!({})).await,
        ForeignKeyViolation,
        "retention_namespace_id_fkey",
    );

    delete_namespace(&db, namespace).await?;
    let left = sqlx::query_scalar!("SELECT namespace_id FROM retention")
        .fetch_all(&db)
        .await?;
    assert_eq!(left, [other]);
    Ok(())
}

async fn insert_session(db: &PgPool, hash: &[u8], principal: i64, token: Option<i64>) -> Outcome {
    sqlx::query!(
        "INSERT INTO sessions (hash, principal_id, token_id, expires_at)
         VALUES ($1, $2, $3, now() + interval '1 hour')",
        hash,
        principal,
        token
    )
    .execute(db)
    .await
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn ends_a_session_with_its_principal_and_with_its_token(db: PgPool) -> sqlx::Result<()> {
    let robot = insert_robot(&db, "ci").await?;
    let other = insert_robot(&db, "deploy").await?;
    insert_token(&db, robot, "laptop", &[1; 32]).await?;
    insert_token(&db, robot, "desktop", &[2; 32]).await?;
    let token = |name: &'static str| {
        sqlx::query_scalar!("SELECT id FROM tokens WHERE name = $1", name).fetch_one(&db)
    };
    let (laptop, desktop) = (token("laptop").await?, token("desktop").await?);
    insert_session(&db, &[1; 32], robot, Some(laptop)).await?;
    insert_session(&db, &[2; 32], robot, Some(desktop)).await?;
    insert_session(&db, &[3; 32], robot, None).await?;
    insert_session(&db, &[4; 32], other, None).await?;

    for hash in [&[5; 31][..], &[5; 33], &[]] {
        assert_violates(
            insert_session(&db, hash, robot, None).await,
            CheckViolation,
            "sessions_hash_check",
        );
    }
    assert_violates(
        insert_session(&db, &[1; 32], other, None).await,
        UniqueViolation,
        "sessions_pkey",
    );
    assert_violates(
        insert_session(&db, &[5; 32], 0, None).await,
        ForeignKeyViolation,
        "sessions_principal_id_fkey",
    );
    assert_violates(
        insert_session(&db, &[5; 32], robot, Some(0)).await,
        ForeignKeyViolation,
        "sessions_token_id_fkey",
    );

    let left = async || {
        sqlx::query_scalar!("SELECT hash FROM sessions ORDER BY hash")
            .fetch_all(&db)
            .await
    };
    sqlx::query!("DELETE FROM tokens WHERE id = $1", laptop)
        .execute(&db)
        .await?;
    assert_eq!(left().await?, [[2; 32], [3; 32], [4; 32]]);
    sqlx::query!("DELETE FROM principals WHERE id = $1", robot)
        .execute(&db)
        .await?;
    assert_eq!(left().await?, [[4; 32]]);
    Ok(())
}

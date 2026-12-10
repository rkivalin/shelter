//! What the schema guarantees by itself, whatever the code above it does.

use sqlx::PgPool;
use sqlx::error::ErrorKind::{self, CheckViolation, ForeignKeyViolation};
use sqlx::postgres::PgQueryResult;

type Outcome = sqlx::Result<PgQueryResult>;

fn digest(n: u8) -> String {
    format!("sha256:{n:064x}")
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
    sqlx::query_scalar!("INSERT INTO repos (name) VALUES ($1) RETURNING id", name)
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

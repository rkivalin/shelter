//! Removal: what a request to delete a tag or a manifest of a repository
//! takes out of the database, and the events it appends to the history.
//! Both APIs delete through it, and check before that the principal may.

use sqlx::{PgConnection, PgExecutor};

use crate::events::{self, Kind};
use crate::name::{Digest, RepoName, Tag};

/// Deletes `tag` of repository `repo` for `actor`, leaves the manifest
/// that it named, and returns the digest of it. A tag that the repository
/// doesn't have gives nothing.
pub async fn delete_tag(
    db: impl PgExecutor<'_>,
    actor: Option<&str>,
    repo: &RepoName,
    tag: &Tag,
) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar!(
        r#"WITH removed AS (
               DELETE FROM tags USING repos
               WHERE repos.id = tags.repo_id AND repos.name = $1 AND tags.name = $2
               RETURNING tags.manifest
           ), recorded AS (
               INSERT INTO events (actor, kind, repo, tag, digest)
               SELECT $4, $3, $1, $2, manifest FROM removed
           )
           SELECT manifest AS "manifest!" FROM removed"#,
        repo.as_str(),
        tag.as_str(),
        Kind::TagDelete.as_str(),
        actor
    )
    .fetch_optional(db)
    .await
}

/// Deletes manifest `digest` of repository `repo` for `actor`, with the
/// tags that name it and its place in the indexes that list it. Returns
/// whether the repository had the manifest. Do it in a transaction.
pub async fn delete_manifest(
    tx: &mut PgConnection,
    actor: Option<&str>,
    repo: &RepoName,
    digest: &Digest,
) -> sqlx::Result<bool> {
    let Some(repo_id) = lock(tx, repo, digest).await? else {
        return Ok(false);
    };
    delete_locked(tx, actor, repo, repo_id, digest).await?;
    Ok(true)
}

/// Locks manifest `digest` of repository `repo` until the transaction
/// ends, and returns the id of the repository if it has the manifest.
///
/// The lock settles the order with a push that refers to the manifest, by
/// a tag or from an index: either its reference is in before the
/// references are removed, or the push finds the manifest gone.
async fn lock(
    tx: &mut PgConnection,
    repo: &RepoName,
    digest: &Digest,
) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar!(
        "SELECT manifests.repo_id
         FROM manifests JOIN repos ON repos.id = manifests.repo_id
         WHERE repos.name = $1 AND manifests.digest = $2
         FOR UPDATE OF manifests",
        repo.as_str(),
        digest.as_str()
    )
    .fetch_optional(tx)
    .await
}

/// Deletes manifest `digest`, which has to be [locked](lock), with what
/// refers to it, and returns how many tags named it.
async fn delete_locked(
    tx: &mut PgConnection,
    actor: Option<&str>,
    repo: &RepoName,
    repo_id: i64,
    digest: &Digest,
) -> sqlx::Result<u64> {
    let tags = sqlx::query!(
        "WITH removed AS (
             DELETE FROM tags WHERE repo_id = $1 AND manifest = $2 RETURNING name
         )
         INSERT INTO events (actor, kind, repo, tag, digest)
         SELECT $5, $3, $4, name, $2 FROM removed",
        repo_id,
        digest.as_str(),
        Kind::TagDelete.as_str(),
        repo.as_str(),
        actor
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "DELETE FROM manifest_children WHERE repo_id = $1 AND child = $2",
        repo_id,
        digest.as_str()
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "DELETE FROM manifests WHERE repo_id = $1 AND digest = $2",
        repo_id,
        digest.as_str()
    )
    .execute(&mut *tx)
    .await?;
    events::record(&mut *tx, actor, Kind::ManifestDelete, repo, None, digest).await?;
    Ok(tags.rows_affected())
}

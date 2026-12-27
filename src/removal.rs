//! Removal: what a request to delete a tag or a manifest of a repository
//! takes out of the database, and the events it appends to the history.
//! Both APIs delete through it, and check before that the principal may.

use serde_json::json;
use sqlx::{PgConnection, PgExecutor};

use crate::events::{self, Kind};
use crate::name::{Digest, RepoName, Tag};

/// The seed of the lock that the deletes in one repository take turns with.
const LOCK: i64 = i64::from_be_bytes(*b"shltr.rm");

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

/// What a delete took out of a repository.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Removed {
    /// The tags.
    pub tags: u64,
    /// The manifests, with the one that the request named.
    pub manifests: u64,
}

/// Deletes manifest `digest` of repository `repo` as [`delete_manifest`]
/// does, and with it what it alone kept: the manifests that it listed as
/// an index and those that refer to it as their subject, unless a tag
/// names them, another index lists them or they refer to a subject that
/// the repository has, and then what these alone kept. A manifest that the
/// repository doesn't have gives nothing.
///
/// The event of a manifest that went along names `digest` in its `detail`,
/// as `with`.
///
/// Do it in a transaction. The manifests are locked until it ends: a push
/// that names one of them waits and then finds it gone, and one that such a
/// push holds already is passed over and stays. Two of these deletes in one
/// repository take turns: otherwise each would leave what both manifests
/// kept to the other.
pub async fn delete_with_kept(
    tx: &mut PgConnection,
    actor: Option<&str>,
    repo: &RepoName,
    digest: &Digest,
) -> sqlx::Result<Option<Removed>> {
    sqlx::query!(
        "SELECT pg_advisory_xact_lock(hashtextextended($1, $2))",
        repo.as_str(),
        LOCK
    )
    .execute(&mut *tx)
    .await?;
    let Some(repo_id) = lock(tx, repo, digest).await? else {
        return Ok(None);
    };
    let mut kept = kept_by(tx, repo_id, &[digest.as_str().to_owned()]).await?;
    let mut removed = Removed {
        tags: delete_locked(tx, actor, repo, repo_id, digest).await?,
        manifests: 1,
    };
    while !kept.is_empty() {
        let locked = lock_unkept(tx, repo_id, &kept).await?;
        kept = kept_by(tx, repo_id, &locked).await?;
        removed.manifests += delete_unkept(tx, actor, repo, repo_id, &locked, digest).await?;
    }
    Ok(Some(removed))
}

/// The manifests that those of `digests` keep: the ones that they list,
/// and the ones that refer to them as their subject.
async fn kept_by(
    tx: &mut PgConnection,
    repo_id: i64,
    digests: &[String],
) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar!(
        r#"SELECT child AS "digest!" FROM manifest_children
           WHERE repo_id = $1 AND parent = ANY($2)
           UNION
           SELECT digest FROM manifests WHERE repo_id = $1 AND subject = ANY($2)"#,
        repo_id,
        digests
    )
    .fetch_all(tx)
    .await
}

/// Locks those of the manifests `digests` that nothing keeps and that no
/// other transaction holds, and returns their digests.
async fn lock_unkept(
    tx: &mut PgConnection,
    repo_id: i64,
    digests: &[String],
) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar!(
        "SELECT digest FROM manifests
         WHERE repo_id = $1
           AND digest = ANY($2)
           AND NOT EXISTS (
               SELECT FROM tags
               WHERE tags.repo_id = manifests.repo_id AND tags.manifest = manifests.digest
           )
           AND NOT EXISTS (
               SELECT FROM manifest_children AS listed
               WHERE listed.repo_id = manifests.repo_id AND listed.child = manifests.digest
           )
           AND NOT EXISTS (
               SELECT FROM manifests AS subject
               WHERE subject.repo_id = manifests.repo_id
                 AND subject.digest = manifests.subject
           )
         FOR UPDATE OF manifests SKIP LOCKED",
        repo_id,
        digests
    )
    .fetch_all(tx)
    .await
}

/// Deletes those of the manifests `locked` that still nothing keeps, as
/// ones that go with manifest `with`, and returns how many. A push may have
/// referred to one of them after [`lock_unkept`] looked and before it had
/// the lock.
async fn delete_unkept(
    tx: &mut PgConnection,
    actor: Option<&str>,
    repo: &RepoName,
    repo_id: i64,
    locked: &[String],
    with: &Digest,
) -> sqlx::Result<u64> {
    let deleted = sqlx::query!(
        "WITH removed AS (
             DELETE FROM manifests
             WHERE repo_id = $1
               AND digest = ANY($2)
               AND NOT EXISTS (
                   SELECT FROM tags
                   WHERE tags.repo_id = manifests.repo_id
                     AND tags.manifest = manifests.digest
               )
               AND NOT EXISTS (
                   SELECT FROM manifest_children AS listed
                   WHERE listed.repo_id = manifests.repo_id
                     AND listed.child = manifests.digest
               )
               AND NOT EXISTS (
                   SELECT FROM manifests AS subject
                   WHERE subject.repo_id = manifests.repo_id
                     AND subject.digest = manifests.subject
               )
             RETURNING digest
         )
         INSERT INTO events (actor, kind, repo, digest, detail)
         SELECT $3, $4, $5, digest, $6 FROM removed",
        repo_id,
        locked,
        actor,
        Kind::ManifestDelete.as_str(),
        repo.as_str(),
        json!({"with": with.as_str()})
    )
    .execute(tx)
    .await?;
    Ok(deleted.rows_affected())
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

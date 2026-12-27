//! Removal: what a request to delete a tag or a manifest of a repository,
//! or a whole repository, takes out of the database, and the events it
//! appends to the history. Both APIs delete through it, and check before
//! that the principal may.

use anyhow::{Context, Result};
use serde_json::json;
use sqlx::{PgConnection, PgExecutor, PgPool};
use tracing::warn;

use crate::api::uploads::janitor;
use crate::events::{self, Kind};
use crate::gc;
use crate::name::{Digest, RepoName, Tag};
use crate::storage::Store;

/// The most manifests that the delete of a repository takes out in one
/// transaction.
pub const BATCH: usize = 1000;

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
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Removed {
    /// The tags.
    pub tags: u64,
    /// The manifests, with the one that a request named.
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
    take_turn(tx, repo).await?;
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

/// Deletes repository `repo` for `actor`: its tags and its manifests, the
/// upload sessions that no request has, the links to its blobs, and the
/// repository itself. A repository that the registry doesn't have gives
/// nothing. The blobs that no other repository has go with the next pass
/// of the [garbage collection](crate::gc).
///
/// The event of each tag and each manifest has `{"with": "repository"}` as
/// its `detail`. The last transaction appends the event of the repository,
/// with what was deleted in its `detail`, as in `{"tags": 2, "manifests": 6}`,
/// so the history tells a delete that reached its end from one that didn't.
/// A delete that found nothing left to delete, not even the repository or
/// its description, appends none.
///
/// It goes in batches of [`BATCH`] manifests, each in a transaction of its
/// own. After a failure, what the batches before it deleted is gone, and
/// deleting the repository again goes on from there.
///
/// Nothing protects a push at the same moment. A manifest that comes
/// before the last batch goes with the rest, and a blob that no manifest
/// uses in the end is gone from the repository, however lately it was
/// uploaded. The repository stays with what comes later, and for as long as
/// it has an upload session: one that a request is working on, or one that
/// the store couldn't end. It has no description then.
pub async fn delete_repo(
    db: &PgPool,
    store: &Store,
    actor: Option<&str>,
    repo: &RepoName,
) -> Result<Option<Removed>> {
    let repo_id = sqlx::query_scalar!("SELECT id FROM repos WHERE name = $1", repo.as_str())
        .fetch_optional(db)
        .await?;
    let Some(repo_id) = repo_id else {
        return Ok(None);
    };

    let mut removed = Removed::default();
    loop {
        let mut tx = db.begin().await?;
        let batch = delete_batch(&mut tx, actor, repo, repo_id).await;
        let batch = batch.context("deleting the manifests of a repository")?;
        tx.commit().await?;
        removed.tags += batch.tags;
        removed.manifests += batch.manifests;
        if batch.manifests < BATCH as u64 {
            break;
        }
    }

    if let Err(err) = janitor::end_all(db, store, repo_id).await {
        warn!(
            repo = repo.as_str(),
            cause = format!("{err:#}"),
            "couldn't end the uploads to a deleted repository: it stays until the janitor ends them"
        );
    }

    let mut tx = db.begin().await?;
    // Two of these steps at once could deadlock with two pushes of one blob:
    // the second step waits for the push that has the row, that one for the
    // other push, and the other push for the row, behind the step.
    take_turn(&mut tx, repo).await?;
    let cleared = gc::clear_repo(&mut tx, repo_id).await;
    let cleared = cleared.context("removing a repository whose manifests were deleted")?;
    let undescribed = sqlx::query!(
        "UPDATE repos SET description = '' WHERE id = $1 AND description <> ''",
        repo_id
    )
    .execute(&mut *tx)
    .await
    .context("removing the description of a deleted repository")?
    .rows_affected();
    if cleared || undescribed > 0 || removed != Removed::default() {
        let detail = json!({"tags": removed.tags, "manifests": removed.manifests});
        let kind = Kind::RepositoryDelete;
        let recorded = events::record_repo(&mut *tx, actor, kind, repo, detail).await;
        recorded.context("recording the delete of a repository")?;
    }
    tx.commit().await?;
    Ok(Some(removed))
}

/// Deletes [`BATCH`] manifests of repository `repo`, which has the id
/// `repo_id`, or all that it has if they are fewer, with the tags that name
/// them and their places in the indexes that list them.
///
/// The repository is locked until the transaction ends, and a push of a
/// manifest to it waits. Otherwise each of the two could hold a manifest
/// that the other waits for.
async fn delete_batch(
    tx: &mut PgConnection,
    actor: Option<&str>,
    repo: &RepoName,
    repo_id: i64,
) -> sqlx::Result<Removed> {
    take_turn(tx, repo).await?;
    sqlx::query!("SELECT FROM repos WHERE id = $1 FOR NO KEY UPDATE", repo_id)
        .execute(&mut *tx)
        .await?;
    let digests = sqlx::query_scalar!(
        "SELECT digest FROM manifests WHERE repo_id = $1 ORDER BY digest LIMIT $2 FOR UPDATE",
        repo_id,
        BATCH as i64
    )
    .fetch_all(&mut *tx)
    .await?;

    let detail = json!({"with": "repository"});
    let tags = sqlx::query!(
        "WITH removed AS (
             DELETE FROM tags WHERE repo_id = $1 AND manifest = ANY($2) RETURNING name, manifest
         )
         INSERT INTO events (actor, kind, repo, tag, digest, detail)
         SELECT $3, $4, $5, name, manifest, $6 FROM removed",
        repo_id,
        &digests,
        actor,
        Kind::TagDelete.as_str(),
        repo.as_str(),
        detail
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "DELETE FROM manifest_children WHERE repo_id = $1 AND child = ANY($2)",
        repo_id,
        &digests
    )
    .execute(&mut *tx)
    .await?;
    let manifests = sqlx::query!(
        "WITH removed AS (
             DELETE FROM manifests WHERE repo_id = $1 AND digest = ANY($2) RETURNING digest
         )
         INSERT INTO events (actor, kind, repo, digest, detail)
         SELECT $3, $4, $5, digest, $6 FROM removed",
        repo_id,
        &digests,
        actor,
        Kind::ManifestDelete.as_str(),
        repo.as_str(),
        detail
    )
    .execute(&mut *tx)
    .await?;
    Ok(Removed {
        tags: tags.rows_affected(),
        manifests: manifests.rows_affected(),
    })
}

/// Waits for the other deletes in repository `repo` that take turns, and
/// makes the next one wait until the transaction ends.
async fn take_turn(tx: &mut PgConnection, repo: &RepoName) -> sqlx::Result<()> {
    sqlx::query!(
        "SELECT pg_advisory_xact_lock(hashtextextended($1, $2))",
        repo.as_str(),
        LOCK
    )
    .execute(tx)
    .await?;
    Ok(())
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

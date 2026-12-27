//! Garbage collection: what takes the blobs that nothing uses out of their
//! repositories and out of the registry, and removes the repositories
//! that are left empty.
//!
//! A pass goes in steps. [`mark`] finds the blobs that no manifest of
//! their repository uses, [`unlink`] takes out of a repository those that
//! stayed that way for the grace period, [`delete_blobs`] deletes the
//! blobs that no repository has, and [`remove_repos`] the repositories
//! that have nothing. The objects are deleted by the worker of the
//! [deletion queue](crate::deletions).
//!
//! A step never removes what a request in flight counts on. It locks its
//! candidates first, passing over those that a request holds, and then
//! looks again at what it has locked. A request that comes later waits for
//! the step and finds the row gone.
//!
//! A repository that someone deletes doesn't wait for a pass nor for the
//! grace period: [`clear_repo`] takes out what its manifests left.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use sqlx::{PgConnection, PgPool};
use tokio::time::sleep;
use tracing::{info, warn};

use crate::db::{self, Db};
use crate::metrics::Metrics;

/// How often a server collects garbage.
pub const INTERVAL: Duration = Duration::from_secs(60 * 60);

/// The most candidates that a step locks in one transaction.
pub const BATCH: usize = 1000;

const MARK_LOCK: i64 = i64::from_be_bytes(*b"shltr.gc");

/// What a pass did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Collected {
    /// The blobs that were found unused in a repository.
    pub marked: u64,
    /// The blobs that were marked and are used again.
    pub unmarked: u64,
    /// The blobs that were taken out of a repository.
    pub unlinked: u64,
    /// The blobs that were deleted. Their objects are queued for deletion.
    pub blobs: u64,
    /// The repositories that were removed.
    pub repos: u64,
}

/// What [`mark`] changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Marked {
    /// The blobs that got the mark.
    pub marked: u64,
    /// The blobs that lost it.
    pub unmarked: u64,
}

/// What a step removed in one transaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Batch<P> {
    /// How many of its candidates the step removed.
    pub removed: u64,
    /// The last candidate, when the step stopped at [`BATCH`] of them:
    /// the next batch starts after it. Nothing when the step is through.
    pub last: Option<P>,
}

/// The link of a repository to a blob: the id of the repository and the
/// digest of the blob.
pub type Link = (i64, String);

/// Goes through the registry once: marks, unlinks, deletes blobs and
/// removes repositories. A blob stays in a repository for `grace` after it
/// was marked, and an empty repository for `grace` after its last push.
///
/// Passes can run at the same time, in this instance or in others. One of
/// them marks, and what one has locked the others pass over.
pub async fn collect(db: &PgPool, grace: Duration) -> Result<Collected> {
    let mut tx = db.begin().await.context("marking unused blobs")?;
    let Marked { marked, unmarked } = mark(&mut tx).await.context("marking unused blobs")?;
    tx.commit().await.context("marking unused blobs")?;

    let mut unlinked = 0;
    let mut after = None;
    loop {
        let mut tx = db.begin().await.context("unlinking unused blobs")?;
        let batch = unlink(&mut tx, grace, after.as_ref()).await;
        let batch = batch.context("unlinking unused blobs")?;
        tx.commit().await.context("unlinking unused blobs")?;
        unlinked += batch.removed;
        after = batch.last;
        if after.is_none() {
            break;
        }
    }

    let mut blobs = 0;
    let mut after = None;
    loop {
        let mut tx = db.begin().await.context("deleting unlinked blobs")?;
        let batch = delete_blobs(&mut tx, after.as_deref()).await;
        let batch = batch.context("deleting unlinked blobs")?;
        tx.commit().await.context("deleting unlinked blobs")?;
        blobs += batch.removed;
        after = batch.last;
        if after.is_none() {
            break;
        }
    }

    let mut repos = 0;
    let mut after = None;
    loop {
        let mut tx = db.begin().await.context("removing empty repositories")?;
        let batch = remove_repos(&mut tx, grace, after).await;
        let batch = batch.context("removing empty repositories")?;
        tx.commit().await.context("removing empty repositories")?;
        repos += batch.removed;
        after = batch.last;
        if after.is_none() {
            break;
        }
    }

    let collected = Collected {
        marked,
        unmarked,
        unlinked,
        blobs,
        repos,
    };
    if collected != Collected::default() {
        info!(
            marked,
            unmarked, unlinked, blobs, repos, "collected garbage"
        );
    }
    Ok(collected)
}

/// Marks the blobs that no manifest of their repository uses, and clears
/// the mark of those that one uses again. The mark holds the time it was
/// set, and marking again doesn't move it.
///
/// One transaction marks at a time: when another does, or
/// [clears](clear_repo) a repository, this one changes nothing. The mark
/// is only a note. A manifest that is being pushed doesn't count yet, so
/// [`unlink`] looks again.
pub async fn mark(tx: &mut PgConnection) -> sqlx::Result<Marked> {
    let alone = sqlx::query_scalar!(
        r#"SELECT pg_try_advisory_xact_lock($1) AS "alone!""#,
        MARK_LOCK
    )
    .fetch_one(&mut *tx)
    .await?;
    if !alone {
        return Ok(Marked::default());
    }
    let unmarked = sqlx::query!(
        "UPDATE repo_blobs SET orphaned_at = NULL
         WHERE orphaned_at IS NOT NULL
           AND EXISTS (
               SELECT FROM manifest_blobs
               WHERE manifest_blobs.repo_id = repo_blobs.repo_id
                 AND manifest_blobs.blob = repo_blobs.digest
           )"
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let marked = sqlx::query!(
        "UPDATE repo_blobs SET orphaned_at = now()
         WHERE orphaned_at IS NULL
           AND NOT EXISTS (
               SELECT FROM manifest_blobs
               WHERE manifest_blobs.repo_id = repo_blobs.repo_id
                 AND manifest_blobs.blob = repo_blobs.digest
           )"
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    Ok(Marked { marked, unmarked })
}

/// Takes out of their repositories the blobs that have been marked for
/// `grace` or longer and are still unused, a batch of them that starts
/// after the link `after`. The blobs themselves stay.
///
/// The links are locked until the transaction ends. A push of a manifest
/// that uses one of them waits and then misses the blob, and a link that
/// such a push holds already is passed over.
pub async fn unlink(
    tx: &mut PgConnection,
    grace: Duration,
    after: Option<&Link>,
) -> sqlx::Result<Batch<Link>> {
    let (after_repo, after_digest) = match after {
        Some((repo_id, digest)) => (*repo_id, digest.as_str()),
        None => (i64::MIN, ""),
    };
    let locked = sqlx::query!(
        "SELECT repo_id, digest FROM repo_blobs
         WHERE orphaned_at <= now() - make_interval(secs => $1)
           AND (repo_id, digest) > ($2, $3)
         ORDER BY repo_id, digest
         LIMIT $4
         FOR UPDATE SKIP LOCKED",
        grace.as_secs_f64(),
        after_repo,
        after_digest,
        BATCH as i64
    )
    .fetch_all(&mut *tx)
    .await?;
    let (repo_ids, digests): (Vec<i64>, Vec<String>) = locked
        .into_iter()
        .map(|link| (link.repo_id, link.digest))
        .unzip();
    let removed = sqlx::query!(
        "DELETE FROM repo_blobs
         USING UNNEST($1::bigint[], $2::text[]) AS locked (repo_id, digest)
         WHERE repo_blobs.repo_id = locked.repo_id
           AND repo_blobs.digest = locked.digest
           AND repo_blobs.orphaned_at <= now() - make_interval(secs => $3)
           AND NOT EXISTS (
               SELECT FROM manifest_blobs
               WHERE manifest_blobs.repo_id = repo_blobs.repo_id
                 AND manifest_blobs.blob = repo_blobs.digest
           )",
        &repo_ids,
        &digests,
        grace.as_secs_f64()
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let full = repo_ids.len() == BATCH;
    let last = repo_ids.into_iter().zip(digests).next_back();
    Ok(Batch {
        removed,
        last: last.filter(|_| full),
    })
}

/// Deletes the blobs that no repository has and queues their objects for
/// deletion, a batch of them that starts after the digest `after`.
///
/// The blobs are locked until the transaction ends. A mount or an upload
/// of one of them waits and then goes on as if the blob had never been
/// there, and a blob that such a request holds already is passed over.
pub async fn delete_blobs(
    tx: &mut PgConnection,
    after: Option<&str>,
) -> sqlx::Result<Batch<String>> {
    let locked = sqlx::query_scalar!(
        "SELECT digest FROM blobs
         WHERE digest > $1
           AND NOT EXISTS (SELECT FROM repo_blobs WHERE repo_blobs.digest = blobs.digest)
         ORDER BY digest
         LIMIT $2
         FOR UPDATE SKIP LOCKED",
        after.unwrap_or_default(),
        BATCH as i64
    )
    .fetch_all(&mut *tx)
    .await?;
    let removed = sqlx::query_scalar!(
        r#"WITH deleted AS (
               DELETE FROM blobs
               WHERE digest = ANY($1)
                 AND NOT EXISTS (
                     SELECT FROM repo_blobs WHERE repo_blobs.digest = blobs.digest
                 )
               RETURNING storage_key
           ), queued AS (
               INSERT INTO deletions (storage_key)
               SELECT storage_key FROM deleted
               ON CONFLICT DO NOTHING
           )
           SELECT count(*) AS "count!" FROM deleted"#,
        &locked
    )
    .fetch_one(&mut *tx)
    .await?;
    let full = locked.len() == BATCH;
    Ok(Batch {
        removed: removed as u64,
        last: locked.into_iter().next_back().filter(|_| full),
    })
}

/// Removes the repositories that have no manifest, no blob and no upload
/// session and weren't pushed to for `grace` or longer, a batch of them
/// that starts after the repository with the id `after`.
///
/// The repositories are locked until the transaction ends. A push to one
/// of them waits and then creates the repository anew, and a repository
/// that a push holds already is passed over.
pub async fn remove_repos(
    tx: &mut PgConnection,
    grace: Duration,
    after: Option<i64>,
) -> sqlx::Result<Batch<i64>> {
    let locked = sqlx::query_scalar!(
        "SELECT id FROM repos
         WHERE id > $1
           AND last_push_at <= now() - make_interval(secs => $2)
           AND NOT EXISTS (SELECT FROM manifests WHERE manifests.repo_id = repos.id)
           AND NOT EXISTS (SELECT FROM repo_blobs WHERE repo_blobs.repo_id = repos.id)
           AND NOT EXISTS (SELECT FROM uploads WHERE uploads.repo_id = repos.id)
         ORDER BY id
         LIMIT $3
         FOR UPDATE SKIP LOCKED",
        after.unwrap_or(i64::MIN),
        grace.as_secs_f64(),
        BATCH as i64
    )
    .fetch_all(&mut *tx)
    .await?;
    let removed = sqlx::query!(
        "DELETE FROM repos
         WHERE id = ANY($1)
           AND last_push_at <= now() - make_interval(secs => $2)
           AND NOT EXISTS (SELECT FROM manifests WHERE manifests.repo_id = repos.id)
           AND NOT EXISTS (SELECT FROM repo_blobs WHERE repo_blobs.repo_id = repos.id)
           AND NOT EXISTS (SELECT FROM uploads WHERE uploads.repo_id = repos.id)",
        &locked,
        grace.as_secs_f64()
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let full = locked.len() == BATCH;
    Ok(Batch {
        removed,
        last: locked.last().copied().filter(|_| full),
    })
}

/// Takes out of repository `repo_id` the blobs that no manifest of it uses,
/// marked or not, and removes the repository if it has nothing then: no
/// manifest, no blob and no upload session. Returns whether it did. The
/// blobs themselves stay.
///
/// The repository is locked until the transaction ends. A push to it waits,
/// and then creates it anew if it was removed. What a push at work holds is
/// waited for. Until the transaction ends, no pass [marks](mark): the two
/// would lock the links of the repository each in an order of its own.
pub async fn clear_repo(tx: &mut PgConnection, repo_id: i64) -> sqlx::Result<bool> {
    sqlx::query!("SELECT pg_advisory_xact_lock_shared($1)", MARK_LOCK)
        .execute(&mut *tx)
        .await?;
    sqlx::query!("SELECT FROM repos WHERE id = $1 FOR UPDATE", repo_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query!(
        "DELETE FROM repo_blobs
         WHERE repo_id = $1
           AND NOT EXISTS (
               SELECT FROM manifest_blobs
               WHERE manifest_blobs.repo_id = repo_blobs.repo_id
                 AND manifest_blobs.blob = repo_blobs.digest
           )",
        repo_id
    )
    .execute(&mut *tx)
    .await?;
    let removed = sqlx::query!(
        "DELETE FROM repos
         WHERE id = $1
           AND NOT EXISTS (SELECT FROM manifests WHERE manifests.repo_id = repos.id)
           AND NOT EXISTS (SELECT FROM repo_blobs WHERE repo_blobs.repo_id = repos.id)
           AND NOT EXISTS (SELECT FROM uploads WHERE uploads.repo_id = repos.id)",
        repo_id
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    Ok(removed == 1)
}

/// Collects garbage every `interval`, for as long as it is polled, with
/// the grace period `grace`. A pass that fails is logged, and the next one
/// starts over. A pass waits for a read-only database to take writes.
/// `metrics` counts the passes and what they removed.
pub async fn run(db: Db, metrics: Arc<Metrics>, grace: Duration, interval: Duration) {
    loop {
        sleep(interval).await;
        db::writable(&db, "garbage collection", db::RECHECK).await;
        match metrics.gc.pass(collect(db.pool(), grace)).await {
            Ok(collected) => {
                metrics.gc_unlinked.add(collected.unlinked);
                metrics.gc_blobs.add(collected.blobs);
                metrics.gc_repos.add(collected.repos);
            }
            Err(err) => warn!(cause = format!("{err:#}"), "couldn't collect garbage"),
        }
    }
}

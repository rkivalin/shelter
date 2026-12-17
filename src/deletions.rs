//! The deletion queue: the objects that nothing needs any more, and the
//! worker that deletes them from the store.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use futures_util::future::join_all;
use sqlx::{PgExecutor, PgPool};
use tokio::time::sleep;
use tracing::{error, info, warn};

use crate::db::{self, Db};
use crate::metrics::Metrics;
use crate::storage::{Key, Store};

/// How often a server drains the queue.
pub const INTERVAL: Duration = Duration::from_secs(60);

/// The most objects that are deleted at a time.
pub const BATCH: usize = 32;

/// What a pass over the queue did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Drained {
    /// The objects that were deleted. Their entries are gone.
    pub deleted: u64,
    /// The entries whose object couldn't be deleted. They are still queued.
    pub failed: u64,
}

/// Queues the object at `key` for deletion. Do it in the transaction that
/// makes the object unneeded: the object is deleted some time after that
/// commits. A key can be queued more than once.
pub async fn enqueue(db: impl PgExecutor<'_>, key: &Key) -> sqlx::Result<()> {
    sqlx::query!(
        "INSERT INTO deletions (storage_key) VALUES ($1) ON CONFLICT DO NOTHING",
        key.as_str()
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Goes over the queue once, in batches, and deletes the objects it names.
/// An entry whose object couldn't be deleted stays queued, and so does one
/// that another instance is working on. An object that a blob uses is not
/// deleted, whatever the queue says: its entry is dropped.
///
/// A batch whose entries all stay queued ends the pass: the store is
/// probably down.
pub async fn drain(db: &PgPool, store: &Store) -> Result<Drained> {
    let mut drained = Drained::default();
    let mut failure = None;
    let mut after = String::new();
    loop {
        let mut tx = db.begin().await.context("reading the deletion queue")?;
        let batch = sqlx::query!(
            r#"SELECT storage_key,
                      EXISTS (
                          SELECT FROM blobs WHERE blobs.storage_key = deletions.storage_key
                      ) AS "in_use!"
               FROM deletions
               WHERE storage_key > $1
               ORDER BY storage_key
               LIMIT $2
               FOR UPDATE SKIP LOCKED"#,
            after,
            BATCH as i64
        )
        .fetch_all(&mut *tx)
        .await
        .context("reading the deletion queue")?;
        let Some(last) = batch.last() else {
            break;
        };
        after.clone_from(&last.storage_key);

        let deletes = batch
            .iter()
            .map(|entry| delete(store, &entry.storage_key, entry.in_use));
        let outcomes = join_all(deletes).await;
        let mut done = Vec::new();
        for (entry, outcome) in batch.into_iter().zip(outcomes) {
            match outcome {
                Ok(deleted) => {
                    drained.deleted += u64::from(deleted);
                    done.push(entry.storage_key);
                }
                Err(err) => {
                    drained.failed += 1;
                    failure.get_or_insert(err);
                }
            }
        }
        if done.is_empty() {
            break;
        }
        sqlx::query!("DELETE FROM deletions WHERE storage_key = ANY($1)", &done)
            .execute(&mut *tx)
            .await
            .context("updating the deletion queue")?;
        tx.commit().await.context("updating the deletion queue")?;
    }

    if drained.deleted > 0 {
        info!(objects = drained.deleted, "deleted objects from the store");
    }
    if let Some(err) = failure {
        warn!(
            objects = drained.failed,
            cause = format!("{err:#}"),
            "couldn't delete objects from the store: they stay queued"
        );
    }
    Ok(drained)
}

/// Deletes the object of a queue entry, unless a blob uses it. Returns
/// whether it did.
async fn delete(store: &Store, key: &str, in_use: bool) -> Result<bool> {
    if in_use {
        error!(
            key,
            "the deletion queue names the object of a blob: the object stays"
        );
        return Ok(false);
    }
    let key = Key::parse(key).with_context(|| format!("{key:?} is not the key of an object"))?;
    store.delete(&key).await?;
    Ok(true)
}

/// Drains the queue every `interval`, for as long as it is polled. A pass
/// that fails is logged, and the next one starts over. A pass waits for a
/// read-only database to take writes. `metrics` counts the passes and
/// what they deleted.
pub async fn run(db: Db, store: Store, metrics: Arc<Metrics>, interval: Duration) {
    loop {
        sleep(interval).await;
        db::writable(&db, "deletion worker", db::RECHECK).await;
        match metrics.deletions.pass(drain(db.pool(), &store)).await {
            Ok(drained) => {
                metrics.deletions_deleted.add(drained.deleted);
                metrics.deletions_failures.add(drained.failed);
            }
            Err(err) => warn!(
                cause = format!("{err:#}"),
                "couldn't drain the deletion queue"
            ),
        }
    }
}

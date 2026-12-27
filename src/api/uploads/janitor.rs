//! The janitor: what ends the upload sessions that their clients have
//! given up, and those of a repository that is deleted.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use sqlx::PgPool;
use tokio::time::sleep;
use tracing::{info, warn};
use uuid::Uuid;

use super::claim::{self, Claim};
use super::session::Session;
use crate::db::{self, Db};
use crate::metrics::Metrics;
use crate::storage::Store;

/// How often a server looks for stale sessions.
pub const INTERVAL: Duration = Duration::from_secs(60 * 60);

/// The most sessions that a pass looks up at a time.
pub const BATCH: usize = 1000;

/// What a pass did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Swept {
    /// The sessions that were ended.
    pub ended: u64,
    /// The sessions that couldn't be ended. They are still there.
    pub failed: u64,
}

/// Ends the sessions that have taken no bytes for `ttl` or longer: aborts
/// their multipart uploads, queues their rest objects for deletion and
/// deletes their rows.
///
/// A session that a request is working on stays, however long it took its
/// last bytes ago. The pass claims each session as a request does, so no
/// request goes on with one that is being ended.
pub async fn sweep(db: &PgPool, store: &Store, ttl: Duration) -> Result<Swept> {
    let mut swept = Swept::default();
    let mut failure = None;
    let mut after = None;
    loop {
        let stale = sqlx::query_scalar!(
            "SELECT id FROM uploads
             WHERE ($1::uuid IS NULL OR id > $1)
               AND updated_at <= now() - make_interval(secs => $2)
               AND (claimed_until IS NULL OR claimed_until < now())
             ORDER BY id
             LIMIT $3",
            after as Option<Uuid>,
            ttl.as_secs_f64(),
            BATCH as i64
        )
        .fetch_all(db)
        .await
        .context("looking for stale uploads")?;
        for &id in &stale {
            match end(db, store, id, ttl).await {
                Ok(ended) => swept.ended += u64::from(ended),
                Err(err) => {
                    swept.failed += 1;
                    failure.get_or_insert(err.context(format!("ending upload {id}")));
                }
            }
        }
        after = stale.last().copied();
        if stale.len() < BATCH {
            break;
        }
    }

    if swept.ended > 0 {
        info!(uploads = swept.ended, "ended stale uploads");
    }
    if let Some(err) = failure {
        warn!(
            uploads = swept.failed,
            cause = format!("{err:#}"),
            "couldn't end stale uploads: they stay"
        );
    }
    Ok(swept)
}

/// Ends the sessions of repository `repo_id` as [`sweep`] ends stale ones,
/// however lately they took bytes. A session that a request is working on
/// stays. The first one that can't be ended is the error, and the ones
/// after it stay too: the store is probably down.
pub async fn end_all(db: &PgPool, store: &Store, repo_id: i64) -> Result<()> {
    let idle = sqlx::query_scalar!(
        "SELECT id FROM uploads
         WHERE repo_id = $1 AND (claimed_until IS NULL OR claimed_until < now())
         ORDER BY id",
        repo_id
    )
    .fetch_all(db)
    .await
    .context("looking for the uploads to a repository")?;
    for id in idle {
        let ended = end(db, store, id, Duration::ZERO).await;
        ended.with_context(|| format!("ending upload {id}"))?;
    }
    Ok(())
}

/// Ends session `id` if nothing has changed it for `ttl` and no request has
/// it. Returns whether it did.
async fn end(db: &PgPool, store: &Store, id: Uuid, ttl: Duration) -> Result<bool> {
    let claim = Claim::take_idle(db, id, ttl, claim::LIFETIME, claim::RENEWAL).await?;
    let Some(claim) = claim else {
        return Ok(false);
    };
    let ended = async {
        let Some(session) = Session::get(db, id).await? else {
            return Ok(false);
        };
        session.discard(db, store).await?;
        Ok(true)
    };
    let ended = ended.await;
    if !matches!(ended, Ok(true)) {
        claim.release(db).await;
    }
    ended
}

/// Ends stale sessions every `interval`, for as long as it is polled: the
/// ones that have taken no bytes for `ttl`. A pass that fails is logged,
/// and the next one starts over. A pass waits for a read-only database to
/// take writes. `metrics` counts the passes and what they ended.
pub async fn run(db: Db, store: Store, metrics: Arc<Metrics>, ttl: Duration, interval: Duration) {
    loop {
        sleep(interval).await;
        db::writable(&db, "upload janitor", db::RECHECK).await;
        match metrics.janitor.pass(sweep(db.pool(), &store, ttl)).await {
            Ok(swept) => {
                metrics.janitor_ended.add(swept.ended);
                metrics.janitor_failures.add(swept.failed);
            }
            Err(err) => warn!(cause = format!("{err:#}"), "couldn't end stale uploads"),
        }
    }
}

//! The scrub: a comparison of the bucket with what the database says is in
//! it.
//!
//! A pass lists the bucket and goes through the listing a page at a time.
//! [`compare`] queues for deletion the objects that nothing in the
//! database names, and reports the blobs that have no object. After that,
//! [`rehash`] reads some blobs back and checks their digests. What a pass
//! finds wrong with a blob, it only reports.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};
use futures_util::{StreamExt, TryStreamExt};
use sqlx::PgPool;
use tokio::time::sleep;
use tracing::{error, info, warn};

use crate::db::{self, Db};
use crate::metrics::Metrics;
use crate::name::Digest;
use crate::storage::{Key, Listed, Store};

/// How often a server scrubs.
pub const INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

/// How long after its start a server scrubs for the first time.
pub const DELAY: Duration = Duration::from_secs(60 * 60);

/// How long an object that nothing names is left alone. A request writes
/// an object first and records it afterwards, so a young object without a
/// row may be one that a request is about to record.
pub const ORPHAN_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// The most objects that are compared with the database at a time.
pub const PAGE: usize = 1000;

/// What a pass found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Scrubbed {
    /// The objects that the bucket has.
    pub objects: u64,
    /// The objects that nothing names and that the pass queued for
    /// deletion.
    pub orphans: u64,
    /// The blobs that have no object.
    pub missing: u64,
    /// The blobs whose objects were hashed again.
    pub rehashed: u64,
    /// Those of them whose object doesn't have the digest of the blob.
    pub corrupt: u64,
    /// The blobs whose objects were to be hashed again and couldn't be
    /// read.
    pub unread: u64,
}

/// What [`compare`] found in a page of the listing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Compared {
    /// The objects that were queued for deletion.
    pub orphans: u64,
    /// The blobs that have no object.
    pub missing: u64,
}

/// What [`rehash`] found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rehashed {
    /// The blobs whose objects were hashed again.
    pub rehashed: u64,
    /// Those of them whose object doesn't have the digest of the blob.
    pub corrupt: u64,
    /// The blobs whose objects couldn't be read.
    pub unread: u64,
}

/// Goes through the bucket once. An object that no blob, no upload session
/// and no entry of the deletion queue names is queued for deletion once it
/// is `orphan_age` old. A blob that has no object is reported as an error,
/// and so is one of the `sample` blobs that are read back whose object
/// doesn't have its digest. Nothing is changed about either.
///
/// The pass counts on a listing in the order of the keys, which is how S3
/// lists, and fails on any other.
pub async fn scrub(
    db: &PgPool,
    store: &Store,
    orphan_age: Duration,
    sample: u32,
) -> Result<Scrubbed> {
    let started = sqlx::query_scalar!(r#"SELECT now() AS "now!""#)
        .fetch_one(db)
        .await
        .context("asking the database for the time")?;

    let mut scrubbed = Scrubbed::default();
    let mut listing = store.list().try_chunks(PAGE);
    let mut after = None;
    loop {
        let page = match listing.next().await {
            Some(page) => page.map_err(|err| err.1)?,
            None => Vec::new(),
        };
        ensure!(
            in_order(after.as_ref(), &page),
            "the object store doesn't list its objects in the order of their keys"
        );
        let compared = compare(db, after.as_ref(), &page, started, orphan_age)
            .await
            .context("comparing the bucket with the database")?;
        scrubbed.objects += page.len() as u64;
        scrubbed.orphans += compared.orphans;
        scrubbed.missing += compared.missing;
        match page.into_iter().next_back() {
            Some(last) => after = Some(last.key),
            None => break,
        }
    }

    let Rehashed {
        rehashed,
        corrupt,
        unread,
    } = rehash(db, store, sample)
        .await
        .context("hashing blobs again")?;
    scrubbed = Scrubbed {
        rehashed,
        corrupt,
        unread,
        ..scrubbed
    };

    let Scrubbed {
        objects,
        orphans,
        missing,
        ..
    } = scrubbed;
    if missing > 0 || corrupt > 0 {
        error!(
            objects,
            orphans,
            missing,
            rehashed,
            corrupt,
            unread,
            "scrubbed the bucket: it doesn't hold what the database says"
        );
    } else {
        info!(objects, orphans, rehashed, unread, "scrubbed the bucket");
    }
    Ok(scrubbed)
}

fn in_order(after: Option<&Key>, page: &[Listed]) -> bool {
    let keys = after
        .into_iter()
        .chain(page.iter().map(|object| &object.key));
    keys.map(Key::as_str).is_sorted_by(|a, b| a < b)
}

/// Compares a page of the bucket's listing with the database. `listed`
/// are the objects that the listing has after the key `after`, in the
/// order of their keys. A page with no objects is the end of the listing:
/// it stands for every key there could be after `after`.
///
/// An object of the page that nothing in the database names is queued for
/// deletion if it was written `orphan_age` or longer before `started`,
/// the time the pass began at by the clock of the database. A blob whose
/// key belongs in the page and isn't there is reported as an error, if
/// the blob was there before `started`: the listing was made after that,
/// and a blob has its object before it has its row.
pub async fn compare(
    db: &PgPool,
    after: Option<&Key>,
    listed: &[Listed],
    started: DateTime<Utc>,
    orphan_age: Duration,
) -> sqlx::Result<Compared> {
    let after = after.map(Key::as_str).unwrap_or_default();
    let keys: Vec<&str> = listed.iter().map(|object| object.key.as_str()).collect();
    let mut missing = match keys.last() {
        Some(&last) => sqlx::query!(
            "SELECT digest, storage_key FROM blobs
             WHERE storage_key > $1 AND storage_key <= $2
               AND created_at < $3
               AND storage_key <> ALL($4::text[])
             ORDER BY storage_key",
            after,
            last,
            started,
            &keys as &[&str]
        )
        .map(|blob| (blob.digest, blob.storage_key))
        .fetch(db),
        None => sqlx::query!(
            "SELECT digest, storage_key FROM blobs
             WHERE storage_key > $1 AND created_at < $2
             ORDER BY storage_key",
            after,
            started
        )
        .map(|blob| (blob.digest, blob.storage_key))
        .fetch(db),
    };
    let mut compared = Compared::default();
    while let Some((digest, key)) = missing.try_next().await? {
        error!(digest, key, "a blob has no object in the bucket");
        compared.missing += 1;
    }

    let old: Vec<&str> = listed
        .iter()
        .filter(|object| object.modified <= started - orphan_age)
        .map(|object| object.key.as_str())
        .collect();
    if !old.is_empty() {
        compared.orphans = sqlx::query!(
            "INSERT INTO deletions (storage_key)
             SELECT key FROM UNNEST($1::text[]) AS listed (key)
             WHERE NOT EXISTS (SELECT FROM blobs WHERE blobs.storage_key = listed.key)
               AND NOT EXISTS (SELECT FROM uploads WHERE uploads.rest_key = listed.key)
               AND NOT EXISTS (SELECT FROM uploads WHERE uploads.multipart_key = listed.key)
             ON CONFLICT DO NOTHING",
            &old as &[&str]
        )
        .execute(db)
        .await?
        .rows_affected();
    }
    Ok(compared)
}

/// Reads the objects of up to `sample` blobs, picked at random, and
/// hashes them again. A blob whose object doesn't have its digest is
/// reported as an error.
pub async fn rehash(db: &PgPool, store: &Store, sample: u32) -> sqlx::Result<Rehashed> {
    let mut found = Rehashed::default();
    if sample == 0 {
        return Ok(found);
    }
    let blobs = sqlx::query!(
        "SELECT digest, storage_key FROM blobs ORDER BY random() LIMIT $1",
        i64::from(sample)
    )
    .fetch_all(db)
    .await?;
    for blob in blobs {
        let (digest, key) = (blob.digest, blob.storage_key);
        match digest_of(store, &digest, &key).await {
            Ok(stored) if stored.as_str() == digest => found.rehashed += 1,
            Ok(stored) => {
                error!(
                    digest,
                    key,
                    stored = stored.as_str(),
                    "the object of a blob doesn't have the digest of the blob"
                );
                found.rehashed += 1;
                found.corrupt += 1;
            }
            Err(err) => {
                let exists = sqlx::query_scalar!(
                    r#"SELECT EXISTS (
                           SELECT FROM blobs WHERE digest = $1 AND storage_key = $2
                       ) AS "exists!""#,
                    digest,
                    key
                )
                .fetch_one(db)
                .await?;
                if exists {
                    warn!(
                        digest,
                        key,
                        cause = format!("{err:#}"),
                        "couldn't read the object of a blob to hash it again"
                    );
                    found.unread += 1;
                }
            }
        }
    }
    Ok(found)
}

/// The digest that the algorithm of `digest` gives the object at `key`.
async fn digest_of(store: &Store, digest: &str, key: &str) -> Result<Digest> {
    let digest = Digest::parse(digest).with_context(|| format!("{digest:?} is not a digest"))?;
    let key = Key::parse(key).with_context(|| format!("{key:?} is not the key of an object"))?;
    store.digest(&key, digest.algorithm()).await
}

/// Scrubs for the first time after `delay` and then every `interval`,
/// for as long as it is polled, and hashes `sample` blobs again each
/// time. A pass that fails is logged, and the next one starts over. A
/// pass waits for a read-only database to take writes. `metrics` counts
/// the passes and holds what the last one found.
pub async fn run(
    db: Db,
    store: Store,
    metrics: Arc<Metrics>,
    sample: u32,
    delay: Duration,
    interval: Duration,
) {
    sleep(delay).await;
    loop {
        db::writable(&db, "scrub", db::RECHECK).await;
        let pass = scrub(db.pool(), &store, ORPHAN_AGE, sample);
        match metrics.scrub.pass(pass).await {
            Ok(scrubbed) => {
                metrics.scrub_objects.set(scrubbed.objects);
                metrics.scrub_orphans.add(scrubbed.orphans);
                metrics.scrub_missing.set(scrubbed.missing);
                metrics.scrub_rehashed.add(scrubbed.rehashed);
                metrics.scrub_corrupt.set(scrubbed.corrupt);
                metrics.scrub_unread.set(scrubbed.unread);
            }
            Err(err) => warn!(cause = format!("{err:#}"), "couldn't scrub the bucket"),
        }
        sleep(interval).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(number: u32) -> Key {
        Key::parse(&format!("blobs/{number:08x}-0000-4000-8000-000000000000")).unwrap()
    }

    fn page(numbers: &[u32]) -> Vec<Listed> {
        let listed = |&number| Listed {
            key: key(number),
            modified: DateTime::UNIX_EPOCH,
        };
        numbers.iter().map(listed).collect()
    }

    #[test]
    fn tells_a_listing_in_the_order_of_its_keys_from_any_other() {
        assert!(in_order(None, &[]));
        assert!(in_order(Some(&key(1)), &[]));
        assert!(in_order(None, &page(&[1, 2, 10, 0xffff_ffff])));
        assert!(in_order(Some(&key(1)), &page(&[2, 3])));

        assert!(!in_order(None, &page(&[2, 1])));
        assert!(!in_order(None, &page(&[1, 1])));
        assert!(!in_order(Some(&key(2)), &page(&[2, 3])));
        assert!(!in_order(Some(&key(2)), &page(&[1, 3])));
    }
}

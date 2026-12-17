use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use bytes::Bytes;
use shelter::config::Secret;
use shelter::deletions::{self, BATCH, Drained, drain, enqueue};
use shelter::metrics::Metrics;
use shelter::storage::{Key, Store};
use sqlx::PgPool;
use tokio::time::{sleep, timeout};

use crate::common::{dev_storage, dev_store, eventually, read, sample};

async fn object(store: &Store) -> Result<Key> {
    let key = Key::random();
    store.put(&key, Bytes::from_static(b"content")).await?;
    Ok(key)
}

async fn exists(store: &Store, key: &Key) -> bool {
    read(store, key, None).await.is_ok()
}

async fn queue(db: &PgPool) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar!("SELECT storage_key FROM deletions ORDER BY storage_key")
        .fetch_all(db)
        .await
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn deletes_the_objects_that_are_queued(db: PgPool) -> Result<()> {
    let store = dev_store();
    let (queued, other) = (object(&store).await?, object(&store).await?);
    enqueue(&db, &queued).await?;
    enqueue(&db, &queued).await?;
    enqueue(&db, &Key::random()).await?;

    let drained = drain(&db, &store).await?;
    assert_eq!(
        drained,
        Drained {
            deleted: 2,
            failed: 0
        }
    );
    assert!(!exists(&store, &queued).await);
    assert!(exists(&store, &other).await);
    assert!(queue(&db).await?.is_empty());

    store.delete(&other).await?;
    Ok(())
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn goes_through_a_queue_that_is_longer_than_a_batch(db: PgPool) -> Result<()> {
    let entries = 2 * BATCH as u64 + 1;
    for _ in 0..entries {
        enqueue(&db, &Key::random()).await?;
    }

    let drained = drain(&db, &dev_store()).await?;
    assert_eq!(
        drained,
        Drained {
            deleted: entries,
            failed: 0
        }
    );
    assert!(queue(&db).await?.is_empty());
    Ok(())
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn leaves_an_object_it_could_not_delete_queued(db: PgPool) -> Result<()> {
    let store = dev_store();
    let key = object(&store).await?;
    enqueue(&db, &key).await?;
    let mut storage = dev_storage();
    storage.credentials.secret_access_key = Secret::new("0".repeat(64));

    let drained = drain(&db, &Store::new(&storage)?).await?;
    assert_eq!(
        drained,
        Drained {
            deleted: 0,
            failed: 1
        }
    );
    assert!(exists(&store, &key).await);
    assert_eq!(queue(&db).await?, [key.as_str()]);

    let drained = drain(&db, &store).await?;
    assert_eq!(
        drained,
        Drained {
            deleted: 1,
            failed: 0
        }
    );
    assert!(!exists(&store, &key).await);
    assert!(queue(&db).await?.is_empty());
    Ok(())
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn keeps_the_object_of_a_blob(db: PgPool) -> Result<()> {
    let store = dev_store();
    let key = object(&store).await?;
    sqlx::query!(
        "INSERT INTO blobs (digest, size, storage_key) VALUES ($1, 7, $2)",
        format!("sha256:{:064x}", 1),
        key.as_str()
    )
    .execute(&db)
    .await?;
    enqueue(&db, &key).await?;

    assert_eq!(drain(&db, &store).await?, Drained::default());
    assert!(exists(&store, &key).await);
    assert!(queue(&db).await?.is_empty());

    store.delete(&key).await?;
    Ok(())
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn passes_over_an_entry_that_is_not_a_key(db: PgPool) -> Result<()> {
    let store = dev_store();
    let key = object(&store).await?;
    enqueue(&db, &key).await?;
    sqlx::query!("INSERT INTO deletions (storage_key) VALUES ('backups/database.sql')")
        .execute(&db)
        .await?;

    let drained = drain(&db, &store).await?;
    assert_eq!(
        drained,
        Drained {
            deleted: 1,
            failed: 1
        }
    );
    assert!(!exists(&store, &key).await);
    assert_eq!(queue(&db).await?, ["backups/database.sql"]);
    Ok(())
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn leaves_an_entry_that_another_instance_works_on(db: PgPool) -> Result<()> {
    let (taken, free) = (Key::random(), Key::random());
    enqueue(&db, &taken).await?;
    enqueue(&db, &free).await?;
    let mut other = db.begin().await?;
    sqlx::query!(
        "SELECT FROM deletions WHERE storage_key = $1 FOR UPDATE",
        taken.as_str()
    )
    .execute(&mut *other)
    .await?;

    let drained = drain(&db, &dev_store()).await?;
    assert_eq!(
        drained,
        Drained {
            deleted: 1,
            failed: 0
        }
    );
    other.rollback().await?;
    assert_eq!(queue(&db).await?, [taken.as_str()]);
    Ok(())
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn drains_the_queue_time_after_time(db: PgPool) -> Result<()> {
    let store = dev_store();
    let interval = Duration::from_millis(10);
    let metrics = Arc::new(Metrics::new());
    let worker = deletions::run(
        db.clone().into(),
        store.clone(),
        Arc::clone(&metrics),
        interval,
    );
    let worker = tokio::spawn(worker);

    for _ in 0..2 {
        let key = object(&store).await?;
        enqueue(&db, &key).await?;
        timeout(Duration::from_secs(10), async {
            while !queue(&db).await.unwrap().is_empty() {
                sleep(interval).await;
            }
        })
        .await?;
        assert!(!exists(&store, &key).await);
    }
    eventually("the passes were never counted", async || {
        let metrics = metrics.render();
        let deleted = sample(&metrics, "shelter_deletions_objects_deleted_total");
        let passes = r#"shelter_job_passes_total{shelter_job="deletions",result="ok"}"#;
        deleted == Some(2.0) && sample(&metrics, passes) >= Some(2.0)
    })
    .await;

    worker.abort();
    assert!(worker.await.unwrap_err().is_cancelled());
    Ok(())
}

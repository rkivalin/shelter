//! How long the history keeps its events: the pass that deletes those that
//! are older.

use std::sync::Arc;
use std::time::Duration;

use futures_util::future::join;
use shelter::events::{self, BATCH, Keep, Pruned};
use shelter::metrics::Metrics;
use sqlx::PgPool;
use tokio::time::timeout;

use crate::common::{eventually, sample};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// A week, which the history keeps events for in a test.
const WEEK: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Appends a push of a tag that happened `age` ago, an interval as
/// PostgreSQL reads it, and returns its id.
async fn content(db: &PgPool, age: &str) -> i64 {
    sqlx::query_scalar!(
        "INSERT INTO events (at, actor, kind, repo, tag, digest)
         VALUES (now() - $1::text::interval, 'ci', 'tag.push', 'library/app', 'v1', $2)
         RETURNING id",
        age,
        format!("sha256:{}", "a".repeat(64))
    )
    .fetch_one(db)
    .await
    .unwrap()
}

/// Appends a delete of a whole repository that happened `age` ago and
/// returns the id of its event, which has no digest.
async fn delete_of_repo(db: &PgPool, age: &str) -> i64 {
    sqlx::query_scalar!(
        r#"INSERT INTO events (at, actor, kind, repo, detail)
           VALUES (now() - $1::text::interval, 'ci', 'repository.delete', 'library/app',
                   '{"tags": 1, "manifests": 1}')
           RETURNING id"#,
        age
    )
    .fetch_one(db)
    .await
    .unwrap()
}

/// Appends an administrative change that happened `age` ago and concerns no
/// repository, and returns its id.
async fn change(db: &PgPool, age: &str) -> i64 {
    sqlx::query_scalar!(
        r#"INSERT INTO events (at, actor, kind, detail)
           VALUES (now() - $1::text::interval, 'admin', 'grant.set',
                   '{"namespace": "library/", "principal": "ci", "permissions": ["pull"]}')
           RETURNING id"#,
        age
    )
    .fetch_one(db)
    .await
    .unwrap()
}

/// Appends a change of the description of a repository that happened `age`
/// ago and returns its id.
async fn description(db: &PgPool, age: &str) -> i64 {
    sqlx::query_scalar!(
        r#"INSERT INTO events (at, actor, kind, repo, detail)
           VALUES (now() - $1::text::interval, 'ci', 'repository.update', 'library/app',
                   '{"description": "The app."}')
           RETURNING id"#,
        age
    )
    .fetch_one(db)
    .await
    .unwrap()
}

/// Appends `count` pushes that happened `age` ago.
async fn contents(db: &PgPool, age: &str, count: i64) {
    sqlx::query!(
        "INSERT INTO events (at, actor, kind, repo, tag)
         SELECT now() - $1::text::interval, 'ci', 'tag.push', 'library/app', 'v' || n
         FROM generate_series(1, $2::bigint) AS n",
        age,
        count
    )
    .execute(db)
    .await
    .unwrap();
}

/// The ids of the events that the history has, the oldest first.
async fn ids(db: &PgPool) -> Vec<i64> {
    sqlx::query_scalar!("SELECT id FROM events ORDER BY id")
        .fetch_all(db)
        .await
        .unwrap()
}

/// Runs a pass, which waits for nothing: one that does fails the test.
async fn prune(db: &PgPool, keep: Keep) -> Pruned {
    let pass = timeout(Duration::from_secs(30), events::prune(db, keep));
    pass.await.expect("the pass was held up").unwrap()
}

fn keep(content: Option<Duration>, changes: Option<Duration>) -> Keep {
    Keep { content, changes }
}

fn pruned(content: u64, changes: u64) -> Pruned {
    Pruned { content, changes }
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn deletes_the_events_that_are_older_than_the_history_keeps_them(db: PgPool) {
    content(&db, "40 days").await;
    change(&db, "40 days").await;
    description(&db, "40 days").await;
    content(&db, "10 days").await;
    delete_of_repo(&db, "10 days").await;
    let kept = [
        change(&db, "10 days").await,
        description(&db, "10 days").await,
        content(&db, "1 hour").await,
        delete_of_repo(&db, "1 hour").await,
        change(&db, "1 hour").await,
    ];

    let month = Duration::from_secs(30 * 24 * 60 * 60);
    assert_eq!(
        prune(&db, keep(Some(WEEK), Some(month))).await,
        pruned(3, 2)
    );
    assert_eq!(ids(&db).await, kept);
    assert_eq!(
        prune(&db, keep(Some(WEEK), Some(month))).await,
        pruned(0, 0)
    );
    assert_eq!(ids(&db).await, kept);
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn keeps_the_events_that_it_has_no_time_for(db: PgPool) {
    let old_content = content(&db, "40 days").await;
    let old_change = change(&db, "40 days").await;
    let new_content = content(&db, "1 hour").await;
    let new_change = change(&db, "1 hour").await;

    assert_eq!(prune(&db, Keep::default()).await, pruned(0, 0));
    assert_eq!(
        ids(&db).await,
        [old_content, old_change, new_content, new_change]
    );
    assert_eq!(prune(&db, keep(None, Some(WEEK))).await, pruned(0, 1));
    assert_eq!(ids(&db).await, [old_content, new_content, new_change]);
    assert_eq!(prune(&db, keep(Some(WEEK), None)).await, pruned(1, 0));
    assert_eq!(ids(&db).await, [new_content, new_change]);
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn deletes_a_long_history_in_batches(db: PgPool) {
    let first = change(&db, "40 days").await;
    contents(&db, "40 days", 2 * BATCH + 10).await;
    let second = change(&db, "40 days").await;
    contents(&db, "40 days", 5).await;
    let new = content(&db, "1 hour").await;

    let all = u64::try_from(2 * BATCH + 15).unwrap();
    assert_eq!(prune(&db, keep(Some(WEEK), None)).await, pruned(all, 0));
    assert_eq!(ids(&db).await, [first, second, new]);
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn leaves_an_old_event_that_comes_after_one_it_keeps_until_that_one_goes(db: PgPool) {
    content(&db, "40 days").await;
    let new = content(&db, "1 hour").await;
    let late = content(&db, "40 days").await;

    assert_eq!(prune(&db, keep(Some(WEEK), None)).await, pruned(1, 0));
    assert_eq!(ids(&db).await, [new, late]);

    sqlx::query!(
        "UPDATE events SET at = at - interval '40 days' WHERE id = $1",
        new
    )
    .execute(&db)
    .await
    .unwrap();
    assert_eq!(prune(&db, keep(Some(WEEK), None)).await, pruned(2, 0));
    assert!(ids(&db).await.is_empty());
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn lets_passes_run_at_the_same_time(db: PgPool) {
    contents(&db, "40 days", 3 * BATCH).await;
    let new = content(&db, "1 hour").await;

    let week = keep(Some(WEEK), Some(WEEK));
    let (one, other) = join(prune(&db, week), prune(&db, week)).await;
    let all = u64::try_from(3 * BATCH).unwrap();
    assert_eq!(one.content + other.content, all);
    assert_eq!(ids(&db).await, [new]);
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn prunes_the_history_time_after_time(db: PgPool) {
    let metrics = Arc::new(Metrics::new());
    let interval = Duration::from_millis(10);
    let job = events::run(
        db.clone().into(),
        Arc::clone(&metrics),
        keep(Some(DAY), Some(DAY)),
        interval,
    );
    let job = tokio::spawn(job);

    content(&db, "2 days").await;
    change(&db, "2 days").await;
    let deleted = async |count: f64| {
        let metrics = metrics.render();
        let passes = r#"shelter_job_passes_total{shelter_job="events",result="ok"}"#;
        sample(&metrics, "shelter_events_deleted_total") == Some(count)
            && sample(&metrics, passes) >= Some(1.0)
    };
    eventually("the events were never deleted", async || deleted(2.0).await).await;
    assert!(ids(&db).await.is_empty());

    content(&db, "2 days").await;
    let new = content(&db, "1 hour").await;
    eventually("the event was never deleted", async || deleted(3.0).await).await;
    assert_eq!(ids(&db).await, [new]);

    job.abort();
    assert!(job.await.unwrap_err().is_cancelled());
}

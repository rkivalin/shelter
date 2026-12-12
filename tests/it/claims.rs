//! Claims on upload sessions, with lifetimes short enough to watch them
//! run out.

use std::time::Duration;

use reqwest::StatusCode;
use shelter::api::Code;
use shelter::api::uploads::claim::Claim;
use shelter::name::RepoName;
use sqlx::PgPool;
use tokio::time::sleep;
use uuid::Uuid;

use crate::common::root_namespace;

const NEVER: Duration = Duration::from_secs(3600);

fn repo() -> RepoName {
    RepoName::parse("library/app").unwrap()
}

/// Opens a session in the repository and returns its id.
async fn session(db: &PgPool) -> Uuid {
    let repo = repo();
    let root = root_namespace(&mut db.acquire().await.unwrap()).await;
    sqlx::query!(
        "INSERT INTO repos (name, namespace_id) VALUES ($1, $2) ON CONFLICT DO NOTHING",
        repo.as_str(),
        root
    )
    .execute(db)
    .await
    .unwrap();
    sqlx::query_scalar!(
        "INSERT INTO uploads (repo_id, algorithm, hash_state)
         SELECT id, 'sha256', '' FROM repos WHERE name = $1
         RETURNING id",
        repo.as_str()
    )
    .fetch_one(db)
    .await
    .unwrap()
}

/// How a claim on the session fails, if it does.
async fn refusal(db: &PgPool, name: &RepoName, id: Uuid) -> Option<(StatusCode, Code)> {
    match Claim::take(db, name, id, NEVER, NEVER).await {
        Ok(claim) => {
            claim.release(db).await;
            None
        }
        Err(error) => Some((error.status(), error.code())),
    }
}

const CLAIMED: Option<(StatusCode, Code)> = Some((StatusCode::CONFLICT, Code::BlobUploadInvalid));

const UNKNOWN: Option<(StatusCode, Code)> = Some((StatusCode::NOT_FOUND, Code::BlobUploadUnknown));

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn holds_a_claim_until_it_is_released(db: PgPool) {
    let id = session(&db).await;
    let other = session(&db).await;

    let claim = Claim::take(&db, &repo(), id, NEVER, NEVER).await.unwrap();
    assert_eq!(refusal(&db, &repo(), id).await, CLAIMED);
    assert_eq!(refusal(&db, &repo(), other).await, None);

    claim.release(&db).await;
    assert_eq!(refusal(&db, &repo(), id).await, None);
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn renews_a_claim_for_as_long_as_it_lives(db: PgPool) {
    let id = session(&db).await;
    let lifetime = Duration::from_millis(500);

    let claim = Claim::take(&db, &repo(), id, lifetime, lifetime / 10)
        .await
        .unwrap();
    sleep(2 * lifetime).await;
    assert_eq!(refusal(&db, &repo(), id).await, CLAIMED);

    drop(claim);
    sleep(2 * lifetime).await;
    assert_eq!(refusal(&db, &repo(), id).await, None);
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn lets_a_claim_that_is_not_renewed_run_out(db: PgPool) {
    let id = session(&db).await;
    let lifetime = Duration::from_millis(500);

    let stale = Claim::take(&db, &repo(), id, lifetime, NEVER)
        .await
        .unwrap();
    assert_eq!(refusal(&db, &repo(), id).await, CLAIMED);
    sleep(2 * lifetime).await;

    // The claim that ran out doesn't take the next one with it.
    let next = Claim::take(&db, &repo(), id, NEVER, NEVER).await.unwrap();
    stale.release(&db).await;
    assert_eq!(refusal(&db, &repo(), id).await, CLAIMED);
    next.release(&db).await;
    assert_eq!(refusal(&db, &repo(), id).await, None);
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn claims_no_session_that_the_repository_does_not_have(db: PgPool) {
    let id = session(&db).await;
    let other = RepoName::parse("library/other").unwrap();

    assert_eq!(refusal(&db, &repo(), Uuid::new_v4()).await, UNKNOWN);
    assert_eq!(refusal(&db, &other, id).await, UNKNOWN);
    assert_eq!(refusal(&db, &repo(), id).await, None);
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn claims_a_session_only_once_it_has_idled(db: PgPool) {
    let id = session(&db).await;
    let hour = Duration::from_secs(3600);
    let idle = |idle| Claim::take_idle(&db, id, idle, NEVER, NEVER);

    assert!(idle(hour).await.unwrap().is_none());
    sqlx::query!("UPDATE uploads SET updated_at = now() - interval '1 hour'")
        .execute(&db)
        .await
        .unwrap();
    let claim = idle(hour).await.unwrap().unwrap();
    assert_eq!(refusal(&db, &repo(), id).await, CLAIMED);
    assert!(idle(hour).await.unwrap().is_none());

    claim.release(&db).await;
    let held = Claim::take(&db, &repo(), id, NEVER, NEVER).await.unwrap();
    assert!(idle(hour).await.unwrap().is_none());
    held.release(&db).await;
    assert!(idle(hour).await.unwrap().is_some());

    let unknown = Claim::take_idle(&db, Uuid::new_v4(), Duration::ZERO, NEVER, NEVER);
    assert!(unknown.await.unwrap().is_none());
}

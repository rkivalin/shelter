//! Claims: how a request keeps an upload session to itself.

use std::time::Duration;

use axum::http::StatusCode;
use sqlx::PgPool;
use tokio::task::JoinHandle;
use tokio::time::sleep;
use tracing::warn;
use uuid::Uuid;

use crate::api::{Code, Error};
use crate::name::RepoName;

/// How long a claim holds after it was taken or last renewed.
pub const LIFETIME: Duration = Duration::from_secs(30);

/// How often a request renews its claim.
pub const RENEWAL: Duration = Duration::from_secs(10);

/// The claim of a request on an upload session: while it holds, no other
/// request gets one on that session. It is a mark in the session's row, so
/// it holds across instances. It is renewed for as long as this lives, and
/// when it stops being renewed, as it does when its instance dies, it runs
/// out and the session can be claimed again.
///
/// A claim keeps a second request from starting. It is not what keeps a
/// session whole: a request that lost its claim without noticing is
/// stopped by the size it checks whenever it changes the row.
#[derive(Debug)]
pub struct Claim {
    upload: Uuid,
    id: Uuid,
    renewal: JoinHandle<()>,
}

impl Claim {
    /// Claims session `upload` of repository `name` for `lifetime`, and
    /// goes on renewing the claim every `renewal`. Without such a session
    /// the error is `BLOB_UPLOAD_UNKNOWN`, and `409` when another request
    /// has it.
    pub async fn take(
        db: &PgPool,
        name: &RepoName,
        upload: Uuid,
        lifetime: Duration,
        renewal: Duration,
    ) -> Result<Self, Error> {
        let id = Uuid::new_v4();
        let taken = sqlx::query!(
            "UPDATE uploads SET claim = $3, claimed_until = now() + make_interval(secs => $4)
             FROM repos
             WHERE uploads.id = $1 AND repos.id = uploads.repo_id AND repos.name = $2
               AND (uploads.claimed_until IS NULL OR uploads.claimed_until < now())",
            upload,
            name.as_str(),
            id,
            lifetime.as_secs_f64()
        )
        .execute(db)
        .await?
        .rows_affected();
        if taken == 0 {
            let exists = sqlx::query_scalar!(
                r#"SELECT EXISTS (
                       SELECT FROM uploads JOIN repos ON repos.id = uploads.repo_id
                       WHERE uploads.id = $1 AND repos.name = $2
                   ) AS "exists!""#,
                upload,
                name.as_str()
            )
            .fetch_one(db)
            .await?;
            return Err(if exists { claimed() } else { unknown() });
        }
        Ok(Self::renewed(db, upload, id, lifetime, renewal))
    }

    /// Claims session `upload` like [`Claim::take`], but only if nothing
    /// has changed the session for `idle` or longer. There is no claim
    /// when something has, when a request has the session, and when the
    /// session is gone.
    pub async fn take_idle(
        db: &PgPool,
        upload: Uuid,
        idle: Duration,
        lifetime: Duration,
        renewal: Duration,
    ) -> sqlx::Result<Option<Self>> {
        let id = Uuid::new_v4();
        let taken = sqlx::query!(
            "UPDATE uploads SET claim = $2, claimed_until = now() + make_interval(secs => $3)
             WHERE id = $1
               AND updated_at <= now() - make_interval(secs => $4)
               AND (claimed_until IS NULL OR claimed_until < now())",
            upload,
            id,
            lifetime.as_secs_f64(),
            idle.as_secs_f64()
        )
        .execute(db)
        .await?
        .rows_affected();
        Ok((taken == 1).then(|| Self::renewed(db, upload, id, lifetime, renewal)))
    }

    fn renewed(db: &PgPool, upload: Uuid, id: Uuid, lifetime: Duration, renewal: Duration) -> Self {
        let renewal = tokio::spawn(renew(db.clone(), upload, id, lifetime, renewal));
        Self {
            upload,
            id,
            renewal,
        }
    }

    /// Gives the claim up, so that the next request doesn't have to wait
    /// for it to run out. Do it before the answer goes out: a client sends
    /// its next request as soon as it has the answer.
    pub async fn release(self, db: &PgPool) {
        self.renewal.abort();
        let released = sqlx::query!(
            "UPDATE uploads SET claim = NULL, claimed_until = NULL WHERE id = $1 AND claim = $2",
            self.upload,
            self.id
        )
        .execute(db)
        .await;
        if let Err(err) = released {
            warn!(
                upload = %self.upload,
                cause = format!("{err:#}"),
                "couldn't release the claim on an upload: it holds until it runs out"
            );
        }
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        self.renewal.abort();
    }
}

/// The error for a session that the repository doesn't have.
pub fn unknown() -> Error {
    Error::new(Code::BlobUploadUnknown, "no such upload")
}

fn claimed() -> Error {
    Error::new(
        Code::BlobUploadInvalid,
        "another request is working on the upload",
    )
    .with_status(StatusCode::CONFLICT)
}

/// Renews a claim every `renewal`, until the session is gone or has
/// another claim.
async fn renew(db: PgPool, upload: Uuid, id: Uuid, lifetime: Duration, renewal: Duration) {
    loop {
        sleep(renewal).await;
        let renewed = sqlx::query!(
            "UPDATE uploads SET claimed_until = now() + make_interval(secs => $3)
             WHERE id = $1 AND claim = $2",
            upload,
            id,
            lifetime.as_secs_f64()
        )
        .execute(&db)
        .await;
        match renewed {
            Ok(done) if done.rows_affected() == 0 => break,
            Ok(_) => {}
            Err(err) => warn!(
                %upload,
                cause = format!("{err:#}"),
                "couldn't renew the claim on an upload"
            ),
        }
    }
}

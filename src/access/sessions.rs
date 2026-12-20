//! Sessions: the sign-ins to the UI.

use std::fmt;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest as _, Sha256};
use sqlx::PgExecutor;
use tokio::time::sleep;
use tracing::{info, warn};

use super::Principal;
use super::tokens::AccessToken;
use crate::db::{self, Db};

/// How long a session lasts. Nothing extends it: reading a session writes
/// nothing.
pub const LIFETIME: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// How often a server deletes the sessions that have expired.
pub const SWEEP_INTERVAL: Duration = Duration::from_secs(60 * 60);

/// The id of a session: 32 random bytes in base64url, which the cookie of
/// a browser carries. The registry keeps only its hash. Its `Debug`
/// output is a placeholder.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionId(String);

impl SessionId {
    const RANDOM_BYTES: usize = 32;

    /// Makes an id that nobody can guess.
    pub fn generate() -> Result<Self, getrandom::Error> {
        let mut random = [0; Self::RANDOM_BYTES];
        getrandom::fill(&mut random)?;
        Ok(Self(URL_SAFE_NO_PAD.encode(random)))
    }

    /// Takes a text that has the form of an id. Nothing else can name a
    /// session.
    pub fn parse(text: &str) -> Option<Self> {
        let valid = text.len() == (4 * Self::RANDOM_BYTES).div_ceil(3)
            && text
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
        valid.then(|| Self(text.to_owned()))
    }

    /// The id itself.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// The SHA-256 hash of the id, which is what the `sessions` table has
    /// of it.
    pub fn hash(&self) -> [u8; 32] {
        Sha256::digest(&self.0).into()
    }
}

impl fmt::Debug for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

/// Opens a session of the principal with the id `principal` that lasts
/// [`LIFETIME`], and returns its id. Give the access token that signed
/// the principal in as `token`: the session then ends with that token,
/// when it expires, if that is sooner, and when it is deleted.
///
/// Nothing is opened for a principal that is disabled or gone, or with a
/// token that the principal doesn't have.
pub async fn open(
    db: impl PgExecutor<'_>,
    principal: i64,
    token: Option<&AccessToken>,
) -> anyhow::Result<Option<SessionId>> {
    let id = SessionId::generate()?;
    let lifetime = LIFETIME.as_secs_f64();
    let opened = match token {
        Some(token) => {
            sqlx::query!(
                "INSERT INTO sessions (hash, principal_id, token_id, expires_at)
                 SELECT $1, principals.id, tokens.id,
                        least(now() + make_interval(secs => $4), tokens.expires_at)
                 FROM principals JOIN tokens ON tokens.principal_id = principals.id
                 WHERE principals.id = $2 AND NOT principals.disabled AND tokens.hash = $3
                 -- The lock waits for a delete of the principal or of the
                 -- token to be done, and then there is no session to open.
                 -- It takes the principal first, as the delete of a
                 -- principal does before it deletes the tokens.
                 FOR KEY SHARE OF principals, tokens",
                &id.hash(),
                principal,
                &token.hash(),
                lifetime
            )
            .execute(db)
            .await?
        }
        None => {
            sqlx::query!(
                "INSERT INTO sessions (hash, principal_id, expires_at)
                 SELECT $1, id, now() + make_interval(secs => $3)
                 FROM principals
                 WHERE id = $2 AND NOT disabled
                 FOR KEY SHARE",
                &id.hash(),
                principal,
                lifetime
            )
            .execute(db)
            .await?
        }
    };
    Ok((opened.rows_affected() > 0).then_some(id))
}

/// The principal whose session `id` names, or nothing when the registry
/// has no such session, the session has expired or the principal is
/// disabled.
pub async fn principal(db: impl PgExecutor<'_>, id: &SessionId) -> sqlx::Result<Option<Principal>> {
    sqlx::query_as!(
        Principal,
        "SELECT principals.id, principals.name, principals.admin
         FROM sessions JOIN principals ON principals.id = sessions.principal_id
         WHERE sessions.hash = $1
           AND sessions.expires_at > now()
           AND NOT principals.disabled",
        &id.hash()
    )
    .fetch_optional(db)
    .await
}

/// Ends the session that `id` names, if there is one.
pub async fn end(db: impl PgExecutor<'_>, id: &SessionId) -> sqlx::Result<()> {
    sqlx::query!("DELETE FROM sessions WHERE hash = $1", &id.hash())
        .execute(db)
        .await?;
    Ok(())
}

/// Ends every session of the principal with the id `principal`. Do it in
/// the transaction that disables the principal: its sessions are refused
/// from then on anyway, and this keeps them from coming back with it.
pub async fn end_all(db: impl PgExecutor<'_>, principal: i64) -> sqlx::Result<()> {
    sqlx::query!("DELETE FROM sessions WHERE principal_id = $1", principal)
        .execute(db)
        .await?;
    Ok(())
}

/// Deletes the sessions that have expired, and returns how many they
/// were.
pub async fn expire(db: impl PgExecutor<'_>) -> sqlx::Result<u64> {
    let expired = sqlx::query!("DELETE FROM sessions WHERE expires_at <= now()")
        .execute(db)
        .await?;
    Ok(expired.rows_affected())
}

/// Deletes the sessions that have expired every `interval`, for as long
/// as it is polled. A pass that fails is logged, and one that is due
/// waits for a read-only database to take writes.
pub async fn sweep(db: Db, interval: Duration) {
    loop {
        sleep(interval).await;
        db::writable(&db, "sessions", db::RECHECK).await;
        match expire(db.pool()).await {
            Ok(0) => {}
            Ok(sessions) => info!(sessions, "deleted the sessions that had expired"),
            Err(err) => warn!(cause = %err, "couldn't delete the sessions that have expired"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn makes_an_id_of_the_documented_form() {
        let id = SessionId::generate().unwrap();
        assert_eq!(URL_SAFE_NO_PAD.decode(id.expose()).unwrap().len(), 32);
        assert_eq!(id.expose().len(), 43);
        assert_eq!(SessionId::parse(id.expose()), Some(id));
    }

    #[test]
    fn makes_a_different_id_each_time() {
        let (one, other) = (
            SessionId::generate().unwrap(),
            SessionId::generate().unwrap(),
        );
        assert_ne!(one, other);
        assert_ne!(one.hash(), other.hash());
    }

    #[test]
    fn takes_only_a_text_of_the_form_of_an_id() {
        let id = "aB3-_".repeat(9);
        let id = &id[..43];
        assert_eq!(SessionId::parse(id).unwrap().expose(), id);
        for text in [
            "",
            &id[..42],
            &format!("{id}a"),
            &id.replace('-', "+"),
            &id.replace('_', "/"),
            &format!("{}=", &id[..42]),
            &format!(" {}", &id[..42]),
            &format!("shelter_{id}"),
        ] {
            assert_eq!(SessionId::parse(text), None, "{text}");
        }
    }

    #[test]
    fn keeps_an_id_out_of_debug_output() {
        let id = SessionId::generate().unwrap();
        assert_eq!(format!("{id:?}"), "[redacted]");
    }
}

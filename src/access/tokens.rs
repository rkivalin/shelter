//! Access tokens: the secrets that principals log in with.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, TimeDelta, Utc};
use sha2::{Digest as _, Sha256};
use sqlx::{PgExecutor, PgPool};
use tokio::time::sleep;
use tracing::warn;

use super::Principal;
use crate::db::{self, Db};

/// How often a server writes the uses of tokens that it has noted to the
/// database.
pub const RECORD_INTERVAL: Duration = Duration::from_secs(60);

/// How long a use of a token stands for the uses that follow it. The
/// database learns of one use of a token in that time.
const USE_STANDS_FOR: TimeDelta = TimeDelta::hours(1);

/// An access token: `shelter_` and 32 random bytes in base64url. The
/// registry keeps only its hash, so the token itself exists where it was
/// made and with whoever was shown it. Its `Debug` output is a
/// placeholder.
#[derive(Clone, PartialEq, Eq)]
pub struct AccessToken(String);

impl AccessToken {
    /// What every token starts with, for a secret scanner to know one by.
    pub const PREFIX: &str = "shelter_";

    const RANDOM_BYTES: usize = 32;

    /// Makes a token that nobody can guess.
    pub fn generate() -> Result<Self, getrandom::Error> {
        let mut random = [0; Self::RANDOM_BYTES];
        getrandom::fill(&mut random)?;
        let random = URL_SAFE_NO_PAD.encode(random);
        Ok(Self(format!("{}{random}", Self::PREFIX)))
    }

    /// Takes a secret that has the form of a token. Nothing else can be
    /// the token of a principal.
    pub fn parse(secret: &str) -> Option<Self> {
        let random = secret.strip_prefix(Self::PREFIX)?;
        let valid = random.len() == (4 * Self::RANDOM_BYTES).div_ceil(3)
            && random
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
        valid.then(|| Self(secret.to_owned()))
    }

    /// The token itself.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// The SHA-256 hash of the token, which is what the `tokens` table
    /// has of it.
    pub fn hash(&self) -> [u8; 32] {
        Sha256::digest(&self.0).into()
    }
}

impl fmt::Debug for AccessToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

/// The id of `token` and the principal that it belongs to, or nothing
/// when the registry has no such token, the token has expired or the
/// principal is disabled.
pub async fn principal(
    db: impl PgExecutor<'_>,
    token: &AccessToken,
) -> sqlx::Result<Option<(i64, Principal)>> {
    let found = sqlx::query!(
        "SELECT tokens.id AS token, principals.id, principals.name, principals.admin
         FROM tokens JOIN principals ON principals.id = tokens.principal_id
         WHERE tokens.hash = $1
           AND (tokens.expires_at IS NULL OR tokens.expires_at > now())
           AND NOT principals.disabled",
        &token.hash()
    )
    .fetch_optional(db)
    .await?;
    Ok(found.map(|found| {
        let principal = Principal {
            id: found.id,
            name: found.name,
            admin: found.admin,
        };
        (found.token, principal)
    }))
}

/// The uses of access tokens that the database is yet to learn of.
///
/// A request that a token logs in with only [notes](Self::note) the use,
/// in memory, and [`record`](Self::record) writes what was noted to
/// `tokens.last_used_at` later. So a login never writes to the database
/// and never waits for a write.
#[derive(Debug, Default)]
pub struct Uses(Mutex<HashMap<i64, Use>>);

#[derive(Clone, Copy, Debug)]
struct Use {
    at: DateTime<Utc>,
    recorded: bool,
}

impl Uses {
    /// Notes that the token with the id `token` was used at `now`, unless
    /// a use of it less than an hour before is noted already: that one
    /// stands for this one.
    pub fn note(&self, token: i64, now: DateTime<Utc>) {
        let mut uses = self.0.lock().unwrap();
        let stands = |known: &Use| now - known.at < USE_STANDS_FOR;
        if !uses.get(&token).is_some_and(stands) {
            let recorded = false;
            uses.insert(token, Use { at: now, recorded });
        }
    }

    /// Whether a use is noted that the database hasn't learned of.
    pub fn has_unrecorded(&self) -> bool {
        let uses = self.0.lock().unwrap();
        uses.values().any(|known| !known.recorded)
    }

    /// Writes the uses that the database hasn't learned of to it, and
    /// returns how many they were. When that fails, they stay noted for
    /// the next time. A token's `last_used_at` never moves back.
    pub async fn record(&self, db: &PgPool, now: DateTime<Utc>) -> sqlx::Result<usize> {
        let unrecorded: Vec<(i64, DateTime<Utc>)> = {
            let mut uses = self.0.lock().unwrap();
            uses.retain(|_, known| !known.recorded || now - known.at < USE_STANDS_FOR);
            let unrecorded = uses.iter().filter(|(_, known)| !known.recorded);
            unrecorded
                .map(|(&token, known)| (token, known.at))
                .collect()
        };
        if unrecorded.is_empty() {
            return Ok(0);
        }
        let (tokens, times): (Vec<i64>, Vec<DateTime<Utc>>) = unrecorded.iter().copied().unzip();
        sqlx::query!(
            "UPDATE tokens SET last_used_at = used.at
             FROM unnest($1::bigint[], $2::timestamptz[]) AS used (token, at)
             WHERE tokens.id = used.token
               AND (tokens.last_used_at IS NULL OR tokens.last_used_at < used.at)",
            &tokens,
            &times
        )
        .execute(db)
        .await?;
        let mut uses = self.0.lock().unwrap();
        for (token, at) in &unrecorded {
            if let Some(known) = uses.get_mut(token)
                && known.at == *at
            {
                known.recorded = true;
            }
        }
        Ok(unrecorded.len())
    }
}

/// Writes the uses that `uses` has noted to the database every
/// `interval`, for as long as it is polled. A write that fails is logged
/// and tried again the next time, and one that is due waits for a
/// read-only database to take writes.
pub async fn record_uses(db: Db, uses: Arc<Uses>, interval: Duration) {
    loop {
        sleep(interval).await;
        if !uses.has_unrecorded() {
            continue;
        }
        db::writable(&db, "token uses", db::RECHECK).await;
        if let Err(err) = uses.record(db.pool(), Utc::now()).await {
            warn!(cause = %err, "couldn't record when tokens were last used");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn makes_a_token_of_the_documented_form() {
        let token = AccessToken::generate().unwrap();
        let random = token.expose().strip_prefix("shelter_").unwrap();
        assert_eq!(URL_SAFE_NO_PAD.decode(random).unwrap().len(), 32);
        assert_eq!(token.expose().len(), 51);
        assert_eq!(AccessToken::parse(token.expose()), Some(token));
    }

    #[test]
    fn makes_a_different_token_each_time() {
        let (one, other) = (
            AccessToken::generate().unwrap(),
            AccessToken::generate().unwrap(),
        );
        assert_ne!(one, other);
        assert_ne!(one.hash(), other.hash());
    }

    #[test]
    fn takes_only_a_secret_of_the_form_of_a_token() {
        let token = format!("shelter_{}", "aB3-_".repeat(9));
        let token = &token[..51];
        assert_eq!(AccessToken::parse(token).unwrap().expose(), token);
        for secret in [
            "",
            "shelter_",
            &token[8..],
            &token[..50],
            &format!("{token}a"),
            &token.replace("shelter_", "Shelter_"),
            &token.replace('-', "+"),
            &format!("shelter_{}", token[8..].replace('_', "/")),
            &format!("{}=", &token[..50]),
            &format!(" {}", &token[..50]),
        ] {
            assert_eq!(AccessToken::parse(secret), None, "{secret}");
        }
    }

    #[test]
    fn hashes_a_token_with_sha256() {
        let token = AccessToken::parse(&format!("shelter_{}", "a".repeat(43))).unwrap();
        let hex: String = token
            .hash()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(
            hex,
            "97b3e0db602319864ce181b859ef7f9639f27e1f82cf03121791145b74d35d29"
        );
    }

    #[test]
    fn keeps_a_token_out_of_debug_output() {
        let token = AccessToken::generate().unwrap();
        assert_eq!(format!("{token:?}"), "[redacted]");
    }
}

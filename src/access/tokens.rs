//! Access tokens: the secrets that principals log in with.

use std::fmt;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest as _, Sha256};
use sqlx::PgExecutor;

use super::Principal;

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

/// The principal that `token` belongs to, or nothing when the registry
/// has no such token, the token has expired or the principal is disabled.
pub async fn principal(
    db: impl PgExecutor<'_>,
    token: &AccessToken,
) -> sqlx::Result<Option<Principal>> {
    sqlx::query_as!(
        Principal,
        "SELECT principals.id, principals.name, principals.admin
         FROM tokens JOIN principals ON principals.id = tokens.principal_id
         WHERE tokens.hash = $1
           AND (tokens.expires_at IS NULL OR tokens.expires_at > now())
           AND NOT principals.disabled",
        &token.hash()
    )
    .fetch_optional(db)
    .await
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

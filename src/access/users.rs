//! Users: the principals that sign in through the OIDC provider.
//!
//! A user is known by its subject identifier at the provider, and its
//! name is its email address there. The first sign-in creates the
//! principal, and each later one makes its name follow the address.

use serde_json::json;
use sqlx::PgPool;

use super::{Principal, is_principal_name};
use crate::events::{self, Kind};

/// Why a user that the provider vouches for isn't signed in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// The principal of the user is disabled.
    Disabled,
    /// Another principal has the email address as its name.
    NameTaken,
    /// The email address can't be the name of a principal.
    NotAName,
}

impl Refused {
    /// What to tell the user.
    pub fn message(self) -> &'static str {
        match self {
            Self::Disabled => "the principal of this account is disabled",
            Self::NameTaken => {
                "another principal of the registry has the email address of this account \
                 as its name: an admin has to delete one of the two"
            }
            Self::NotAName => {
                "the email address of this account can't be the name of a principal: \
                 it is too long, or has a colon, a space at an end or a control character"
            }
        }
    }
}

/// The principal of the user that the provider knows as `subject`, with
/// the address `email`, which the provider says is the user's if
/// `verified`. A user that signs in for the first time gets a principal,
/// and one whose address has changed gets it as its name.
///
/// The user becomes a global admin if `bootstrap_admin` is its address,
/// whatever the case of its letters, and the address is verified. That
/// holds at every sign-in, so the setting can name a user that the
/// registry already has.
///
/// What changes is recorded in the history, with the user as the actor.
pub async fn sign_in(
    db: &PgPool,
    subject: &str,
    email: &str,
    verified: bool,
    bootstrap_admin: Option<&str>,
) -> anyhow::Result<Result<Principal, Refused>> {
    if !is_principal_name(email) {
        return Ok(Err(Refused::NotAName));
    }
    let promoted =
        verified && bootstrap_admin.is_some_and(|admin| admin.eq_ignore_ascii_case(email));

    let mut tx = db.begin().await?;
    let mut known = known(&mut tx, subject).await?;
    if known.is_none() {
        let created = sqlx::query_scalar!(
            "INSERT INTO principals (kind, name, oidc_sub, admin) VALUES ('user', $1, $2, $3)
             ON CONFLICT DO NOTHING
             RETURNING id",
            email,
            subject,
            promoted
        )
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(id) = created {
            let detail = json!({"principal": email, "kind": "user", "admin": promoted});
            events::record_change(&mut *tx, email, Kind::PrincipalCreate, detail).await?;
            tx.commit().await?;
            return Ok(Ok(Principal {
                id,
                name: email.to_owned(),
                admin: promoted,
            }));
        }
        known = self::known(&mut tx, subject).await?;
    }
    let Some(mut user) = known else {
        return Ok(Err(Refused::NameTaken));
    };
    if user.disabled {
        return Ok(Err(Refused::Disabled));
    }
    if user.name != email {
        let renamed = sqlx::query!(
            "UPDATE principals SET name = $2 WHERE id = $1",
            user.id,
            email
        )
        .execute(&mut *tx)
        .await;
        match renamed {
            Ok(_) => {}
            Err(sqlx::Error::Database(err)) if err.is_unique_violation() => {
                return Ok(Err(Refused::NameTaken));
            }
            Err(err) => return Err(err.into()),
        }
        let detail = json!({"principal": user.name, "name": email});
        events::record_change(&mut *tx, email, Kind::PrincipalUpdate, detail).await?;
        user.name = email.to_owned();
    }
    if promoted && !user.admin {
        sqlx::query!("UPDATE principals SET admin = true WHERE id = $1", user.id)
            .execute(&mut *tx)
            .await?;
        let detail = json!({"principal": email, "admin": true});
        events::record_change(&mut *tx, email, Kind::PrincipalUpdate, detail).await?;
        user.admin = true;
    }
    tx.commit().await?;
    Ok(Ok(Principal {
        id: user.id,
        name: user.name,
        admin: user.admin,
    }))
}

struct Known {
    id: i64,
    name: String,
    admin: bool,
    disabled: bool,
}

/// The principal of the user with `subject`, locked against a change by
/// another sign-in of the same user.
async fn known(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    subject: &str,
) -> sqlx::Result<Option<Known>> {
    sqlx::query_as!(
        Known,
        "SELECT id, name, admin, disabled FROM principals
         WHERE oidc_sub = $1
         FOR NO KEY UPDATE",
        subject
    )
    .fetch_optional(&mut **tx)
    .await
}

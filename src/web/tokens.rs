//! The access tokens of a principal: `/api/v1/principals/{id}/tokens`.
//!
//! Every principal lists, creates and deletes its own tokens. A global
//! admin does that for a robot too, and lists and deletes the tokens of a
//! user, which it can't create: a token of a user is the user's to make.
//!
//! The token itself is in the response that creates it and nowhere
//! afterwards.

use std::time::SystemTime;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::input::Input;
use super::{Caller, Error, id, principal_id};
use crate::access::tokens::AccessToken;
use crate::events::{self, Kind};
use crate::server::AppState;

/// The most characters the name of a token has.
pub const MAX_NAME_LEN: usize = 255;

/// A token as a response has it: what the registry knows about it, which
/// isn't the token itself.
#[derive(Serialize)]
pub struct Token {
    id: i64,
    name: String,
    created_at: DateTime<Utc>,
    expires_at: Option<DateTime<Utc>>,
    last_used_at: Option<DateTime<Utc>>,
}

/// A list of tokens as a response has it.
#[derive(Serialize)]
pub struct Tokens {
    tokens: Vec<Token>,
}

/// A token that was just created, with the secret that it is.
#[derive(Serialize)]
pub struct Created {
    #[serde(flatten)]
    token: Token,
    #[serde(rename = "token")]
    secret: String,
}

/// The id of the principal that `text`, a segment of a path, names, whose
/// tokens `caller` may list and delete: its own, or anyone's for a global
/// admin.
fn owner(text: &str, caller: &Caller) -> Result<i64, Error> {
    let id = principal_id(text, caller)?;
    match id == caller.id || caller.admin {
        true => Ok(id),
        false => Err(Error::forbidden(
            "only a global admin manages the tokens of another principal",
        )),
    }
}

/// Whether `name` can be the name of a token: it isn't empty or longer
/// than [`MAX_NAME_LEN`], doesn't begin or end with a space and has no
/// control character.
fn is_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= MAX_NAME_LEN
        && name.trim() == name
        && !name.chars().any(char::is_control)
}

/// `GET /api/v1/principals/{id}/tokens` lists the tokens of a principal
/// in the order of their names.
pub async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Path(principal): Path<String>,
) -> Result<Json<Tokens>, Error> {
    let owner = owner(&principal, &caller)?;
    sqlx::query_scalar!("SELECT id FROM principals WHERE id = $1", owner)
        .fetch_optional(state.db.pool())
        .await?
        .ok_or_else(|| Error::not_found("no such principal"))?;
    let tokens = sqlx::query_as!(
        Token,
        "SELECT id, name, created_at, expires_at, last_used_at
         FROM tokens
         WHERE principal_id = $1
         ORDER BY name",
        owner
    )
    .fetch_all(state.db.pool())
    .await?;
    Ok(Json(Tokens { tokens }))
}

/// The body of a request that creates a token. Without an expiry time
/// the token doesn't expire.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Create {
    name: String,
    expires_at: Option<DateTime<Utc>>,
}

/// `POST /api/v1/principals/{id}/tokens` creates a token and answers with
/// it. A name that a token of the principal has already gets `409`.
pub async fn create(
    State(state): State<AppState>,
    caller: Caller,
    Path(principal): Path<String>,
    Input(input): Input<Create>,
) -> Result<(StatusCode, Json<Created>), Error> {
    let owner = owner(&principal, &caller)?;
    if !is_name(&input.name) {
        return Err(Error::invalid(
            "the name is empty or too long, has a control character, \
             or begins or ends with a space",
        ));
    }
    if input
        .expires_at
        .is_some_and(|at| at <= DateTime::<Utc>::from(SystemTime::now()))
    {
        return Err(Error::invalid("the token would have expired already"));
    }

    let mut tx = state.db.pool().begin().await?;
    let principal = sqlx::query!(
        "SELECT name, kind FROM principals WHERE id = $1 FOR KEY SHARE",
        owner
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| Error::not_found("no such principal"))?;
    if owner != caller.id && principal.kind != "robot" {
        return Err(Error::forbidden("only a user creates the tokens of a user"));
    }
    let secret = AccessToken::generate()?;
    let token = sqlx::query_as!(
        Token,
        "INSERT INTO tokens (principal_id, name, hash, expires_at) VALUES ($1, $2, $3, $4)
         ON CONFLICT (principal_id, name) DO NOTHING
         RETURNING id, name, created_at, expires_at, last_used_at",
        owner,
        input.name,
        &secret.hash(),
        input.expires_at
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| Error::conflict("the principal has a token with this name already"))?;
    let mut detail = json!({"principal": principal.name, "token": token.name});
    if let Some(expires_at) = token.expires_at {
        detail["expires_at"] = json!(expires_at);
    }
    events::record_change(&mut *tx, &caller.name, Kind::TokenCreate, detail).await?;
    tx.commit().await?;
    let created = Created {
        token,
        secret: secret.expose().to_owned(),
    };
    Ok((StatusCode::CREATED, Json(created)))
}

/// `DELETE /api/v1/principals/{id}/tokens/{token}` deletes a token, which
/// logs nobody in from then on.
pub async fn delete(
    State(state): State<AppState>,
    caller: Caller,
    Path((principal, token)): Path<(String, String)>,
) -> Result<StatusCode, Error> {
    let owner = owner(&principal, &caller)?;
    let token = id(&token, "token")?;

    let mut tx = state.db.pool().begin().await?;
    let deleted = sqlx::query!(
        "WITH deleted AS (
             DELETE FROM tokens WHERE id = $2 AND principal_id = $1
             RETURNING principal_id, name
         )
         SELECT principals.name AS principal, deleted.name AS token
         FROM principals JOIN deleted ON deleted.principal_id = principals.id",
        owner,
        token
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| Error::not_found("no such token"))?;
    let detail = json!({"principal": deleted.principal, "token": deleted.token});
    events::record_change(&mut *tx, &caller.name, Kind::TokenDelete, detail).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_what_can_be_the_name_of_a_token() {
        let longest = "a".repeat(MAX_NAME_LEN);
        for name in ["laptop", "CI of library/app: deploy", "ноутбук", &longest] {
            assert!(is_name(name), "{name}");
        }
        let too_long = format!("{longest}a");
        for name in ["", " laptop", "laptop ", "lap\ntop", &too_long] {
            assert!(!is_name(name), "{name}");
        }
    }
}

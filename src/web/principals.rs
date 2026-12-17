//! Principals: `/api/v1/principals`.
//!
//! A global admin creates robots, disables and enables principals, makes
//! them global admins and deletes them. Every principal reads itself, as
//! `/api/v1/principals/self` too, and whoever is an admin of a namespace
//! reads them all, to know whom to grant what.
//!
//! No principal changes or deletes itself, so the API can't take the last
//! admin from a registry. A managed principal is what the principals file
//! says, and is deleted only once it has left the file.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::http::header::LOCATION;
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, json};
use sqlx::PgPool;

use super::input::Input;
use super::{Caller, Error, principal_id};
use crate::access::{is_principal_name, sessions};
use crate::events::{self, Kind};
use crate::server::AppState;

/// A principal as a response has it.
#[derive(Serialize)]
pub struct Principal {
    id: i64,
    name: String,
    kind: String,
    admin: bool,
    disabled: bool,
    managed: bool,
    created_at: DateTime<Utc>,
}

/// A list of principals as a response has it.
#[derive(Serialize)]
pub struct Principals {
    principals: Vec<Principal>,
}

fn unknown() -> Error {
    Error::not_found("no such principal")
}

/// Refuses the request unless `caller` may read every principal: it is a
/// global admin or an admin of a namespace.
pub async fn require_reader(state: &AppState, caller: &Caller) -> Result<(), Error> {
    let reader = caller.admin
        || sqlx::query_scalar!(
            r#"SELECT EXISTS (
                   SELECT FROM grants WHERE principal_id = $1 AND 'admin' = ANY(perms)
               ) AS "admin!""#,
            caller.id
        )
        .fetch_one(state.db.pool())
        .await?;
    match reader {
        true => Ok(()),
        false => Err(Error::forbidden(
            "only an admin of a namespace or a global admin may do this",
        )),
    }
}

/// `GET /api/v1/principals` lists the principals in the order of their
/// names.
pub async fn list(
    State(state): State<AppState>,
    caller: Caller,
) -> Result<Json<Principals>, Error> {
    require_reader(&state, &caller).await?;
    let principals = sqlx::query_as!(
        Principal,
        "SELECT id, name, kind, admin, disabled, managed, created_at
         FROM principals
         ORDER BY name"
    )
    .fetch_all(state.db.pool())
    .await?;
    Ok(Json(Principals { principals }))
}

/// The body of a request that creates a robot.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Create {
    name: String,
    #[serde(default)]
    admin: bool,
}

/// `POST /api/v1/principals` creates a robot. A name that a principal has
/// already gets `409`.
pub async fn create(
    State(state): State<AppState>,
    caller: Caller,
    Input(input): Input<Create>,
) -> Result<Response, Error> {
    caller.require_admin()?;
    if !is_principal_name(&input.name) {
        return Err(Error::invalid(
            "the name is empty or too long, has a colon or a control character, \
             or begins or ends with a space",
        ));
    }

    let mut tx = state.db.pool().begin().await?;
    let created = sqlx::query_as!(
        Principal,
        "INSERT INTO principals (kind, name, admin) VALUES ('robot', $1, $2)
         ON CONFLICT (name) DO NOTHING
         RETURNING id, name, kind, admin, disabled, managed, created_at",
        input.name,
        input.admin
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| Error::conflict("the registry has a principal with this name already"))?;
    let detail = json!({"principal": created.name, "kind": created.kind, "admin": created.admin});
    events::record_change(&mut *tx, &caller.name, Kind::PrincipalCreate, detail).await?;
    tx.commit().await?;
    let location = format!("/api/v1/principals/{}", created.id);
    Ok((StatusCode::CREATED, [(LOCATION, location)], Json(created)).into_response())
}

/// `GET /api/v1/principals/{id}` shows a principal.
pub async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(principal): Path<String>,
) -> Result<Json<Principal>, Error> {
    let id = principal_id(&principal, &caller)?;
    if id != caller.id {
        require_reader(&state, &caller).await?;
    }
    find(state.db.pool(), id)
        .await?
        .map(Json)
        .ok_or_else(unknown)
}

/// Reads principal `id`, if there is one.
pub async fn find(db: &PgPool, id: i64) -> Result<Option<Principal>, Error> {
    let principal = sqlx::query_as!(
        Principal,
        "SELECT id, name, kind, admin, disabled, managed, created_at
         FROM principals
         WHERE id = $1",
        id
    )
    .fetch_optional(db)
    .await?;
    Ok(principal)
}

/// The body of a request that changes a principal: what it sets, of
/// which there is at least one.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Update {
    admin: Option<bool>,
    disabled: Option<bool>,
}

/// `PATCH /api/v1/principals/{id}` disables or enables a principal, or
/// makes it a global admin or no longer one. Disabling it ends its
/// sessions. A managed principal gets `409`.
pub async fn update(
    State(state): State<AppState>,
    caller: Caller,
    Path(principal): Path<String>,
    Input(input): Input<Update>,
) -> Result<Json<Principal>, Error> {
    caller.require_admin()?;
    let id = principal_id(&principal, &caller)?;
    if input.admin.is_none() && input.disabled.is_none() {
        return Err(Error::invalid(
            "the request changes neither admin nor disabled",
        ));
    }
    if id == caller.id {
        return Err(Error::forbidden("a principal doesn't change itself"));
    }

    let mut tx = state.db.pool().begin().await?;
    let mut principal = sqlx::query_as!(
        Principal,
        "SELECT id, name, kind, admin, disabled, managed, created_at
         FROM principals
         WHERE id = $1
         FOR NO KEY UPDATE",
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(unknown)?;
    if principal.managed {
        return Err(Error::conflict(
            "the principals file says what a managed principal is",
        ));
    }
    let mut detail = Map::new();
    if let Some(admin) = input.admin.filter(|&admin| admin != principal.admin) {
        principal.admin = admin;
        detail.insert("admin".to_owned(), admin.into());
    }
    if let Some(disabled) = input
        .disabled
        .filter(|&disabled| disabled != principal.disabled)
    {
        principal.disabled = disabled;
        detail.insert("disabled".to_owned(), disabled.into());
        if disabled {
            sessions::end_all(&mut *tx, id).await?;
        }
    }
    if !detail.is_empty() {
        sqlx::query!(
            "UPDATE principals SET admin = $2, disabled = $3 WHERE id = $1",
            id,
            principal.admin,
            principal.disabled
        )
        .execute(&mut *tx)
        .await?;
        detail.insert("principal".to_owned(), principal.name.clone().into());
        events::record_change(&mut *tx, &caller.name, Kind::PrincipalUpdate, detail.into()).await?;
    }
    tx.commit().await?;
    Ok(Json(principal))
}

/// `DELETE /api/v1/principals/{id}` deletes a principal with its tokens
/// and its grants. A managed principal that the principals file has gets
/// `409`.
pub async fn delete(
    State(state): State<AppState>,
    caller: Caller,
    Path(principal): Path<String>,
) -> Result<StatusCode, Error> {
    caller.require_admin()?;
    let id = principal_id(&principal, &caller)?;
    if id == caller.id {
        return Err(Error::forbidden("a principal doesn't delete itself"));
    }

    let mut tx = state.db.pool().begin().await?;
    let principal = sqlx::query!(
        "SELECT name, kind, disabled, managed FROM principals WHERE id = $1 FOR UPDATE",
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(unknown)?;
    if principal.managed && !principal.disabled {
        return Err(Error::conflict(
            "the principals file has this managed principal",
        ));
    }
    sqlx::query!("DELETE FROM principals WHERE id = $1", id)
        .execute(&mut *tx)
        .await?;
    let detail = json!({"principal": principal.name, "kind": principal.kind});
    events::record_change(&mut *tx, &caller.name, Kind::PrincipalDelete, detail).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

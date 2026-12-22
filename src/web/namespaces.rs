//! Namespaces: `/api/v1/namespaces`.
//!
//! A global admin sees every namespace, and creates and deletes them. Any
//! other principal sees the namespaces it has a grant in, and changes the
//! visibility of those it is an admin of.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::http::header::LOCATION;
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{PgExecutor, Postgres, Transaction};

use super::input::Input;
use super::{Caller, Error, Viewer, id};
use crate::access::namespaces::{self, DeleteError, Prefix, Visibility};
use crate::access::{Permission, Permissions, Principal};
use crate::events::{self, Kind};
use crate::server::AppState;

/// A namespace as a response has it, with what the caller may do in it.
#[derive(Serialize)]
pub struct Namespace {
    id: i64,
    prefix: String,
    visibility: String,
    created_at: DateTime<Utc>,
    permissions: Vec<&'static str>,
}

/// A list of namespaces as a response has it.
#[derive(Serialize)]
pub struct Namespaces {
    namespaces: Vec<Namespace>,
}

/// A namespace and what the caller was granted in it.
pub struct Found {
    /// The id of the namespace.
    pub id: i64,
    /// The prefix of the namespace.
    pub prefix: String,
    visibility: String,
    created_at: DateTime<Utc>,
    perms: Option<Vec<String>>,
}

impl Found {
    /// What `caller` may do in the namespace.
    fn permissions(&self, caller: &Caller) -> Permissions {
        if caller.admin {
            return Permissions::ALL;
        }
        let granted = self.perms.iter().flatten().map(String::as_str);
        let granted = Permissions::from_names(granted);
        match Visibility::parse(&self.visibility) {
            Some(Visibility::Public) => granted.with(Permission::Pull),
            _ => granted,
        }
    }

    /// Whether `caller` may know of the namespace: it is a global admin or
    /// has a grant there.
    fn visible(&self, caller: &Principal) -> bool {
        caller.admin || self.perms.is_some()
    }

    fn into_namespace(self, caller: &Caller) -> Namespace {
        Namespace {
            permissions: self.permissions(caller).names(),
            id: self.id,
            prefix: self.prefix,
            visibility: self.visibility,
            created_at: self.created_at,
        }
    }
}

fn unknown() -> Error {
    Error::not_found("no such namespace")
}

/// Namespace `id`, if `caller` may know of it.
async fn find(db: impl PgExecutor<'_>, caller: &Principal, id: i64) -> Result<Found, Error> {
    let found = sqlx::query_as!(
        Found,
        r#"SELECT namespaces.id, prefix, visibility, created_at, grants.perms AS "perms?"
           FROM namespaces
           LEFT JOIN grants ON grants.namespace_id = namespaces.id AND grants.principal_id = $2
           WHERE namespaces.id = $1"#,
        id,
        caller.id
    )
    .fetch_optional(db)
    .await?;
    found
        .filter(|found| found.visible(caller))
        .ok_or_else(unknown)
}

/// Refuses a request about namespace `id` unless `viewer` may know of the
/// namespace. The answer is that of a namespace that doesn't exist, for a
/// client without credentials too.
pub async fn require_known(db: impl PgExecutor<'_>, viewer: &Viewer, id: i64) -> Result<(), Error> {
    let caller = viewer.principal().ok_or_else(unknown)?;
    find(db, caller, id).await?;
    Ok(())
}

/// Namespace `id`, for `caller` to read what only an admin of the
/// namespace may: `403` for anyone else who may know of it.
pub async fn administered(
    db: impl PgExecutor<'_>,
    caller: &Caller,
    id: i64,
) -> Result<Found, Error> {
    let found = find(db, caller, id).await?;
    require_admin(&found, caller)?;
    Ok(found)
}

/// Namespace `id`, for `caller` to change it or its grants as only an
/// admin of the namespace may. The namespace stays, and nobody else
/// changes it or its grants, until `tx` ends.
pub async fn administer(
    tx: &mut Transaction<'_, Postgres>,
    caller: &Caller,
    id: i64,
) -> Result<Found, Error> {
    let found = sqlx::query_as!(
        Found,
        r#"SELECT namespaces.id, prefix, visibility, created_at, grants.perms AS "perms?"
           FROM namespaces
           LEFT JOIN grants ON grants.namespace_id = namespaces.id AND grants.principal_id = $2
           WHERE namespaces.id = $1
           FOR NO KEY UPDATE OF namespaces"#,
        id,
        caller.id
    )
    .fetch_optional(&mut **tx)
    .await?;
    let found = found
        .filter(|found| found.visible(caller))
        .ok_or_else(unknown)?;
    require_admin(&found, caller)?;
    Ok(found)
}

fn require_admin(found: &Found, caller: &Caller) -> Result<(), Error> {
    match found.permissions(caller).has(Permission::Admin) {
        true => Ok(()),
        false => Err(Error::forbidden(
            "only an admin of the namespace may do this",
        )),
    }
}

fn visibility(name: &str) -> Result<Visibility, Error> {
    Visibility::parse(name).ok_or_else(|| Error::invalid("the visibility is private or public"))
}

/// `GET /api/v1/namespaces` lists the namespaces that the caller may know
/// of, in the order of their prefixes.
pub async fn list(
    State(state): State<AppState>,
    caller: Caller,
) -> Result<Json<Namespaces>, Error> {
    let found = sqlx::query_as!(
        Found,
        r#"SELECT namespaces.id, prefix, visibility, created_at, grants.perms AS "perms?"
           FROM namespaces
           LEFT JOIN grants ON grants.namespace_id = namespaces.id AND grants.principal_id = $1
           WHERE $2 OR grants.principal_id IS NOT NULL
           ORDER BY prefix"#,
        caller.id,
        caller.admin
    )
    .fetch_all(state.db.pool())
    .await?;
    let namespaces = found.into_iter();
    let namespaces = namespaces.map(|found| found.into_namespace(&caller));
    Ok(Json(Namespaces {
        namespaces: namespaces.collect(),
    }))
}

/// The body of a request that creates a namespace. Without a visibility
/// the namespace is private.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Create {
    prefix: String,
    visibility: Option<String>,
}

/// `POST /api/v1/namespaces` creates a namespace, which takes the
/// repositories that its prefix matches from the namespace they were in.
/// Only a global admin may, and a prefix that the registry has already
/// gets `409`.
pub async fn create(
    State(state): State<AppState>,
    caller: Caller,
    Input(input): Input<Create>,
) -> Result<Response, Error> {
    caller.require_admin()?;
    let prefix = Prefix::parse(&input.prefix)
        .filter(|prefix| prefix.as_str().len() <= state.max_name_len)
        .ok_or_else(|| {
            Error::invalid(
                "the prefix is empty, a repository name, or one with a slash after it, \
                 and no longer than a repository name may be",
            )
        })?;
    let visibility = match &input.visibility {
        Some(name) => visibility(name)?,
        None => Visibility::Private,
    };

    let mut tx = state.db.pool().begin().await?;
    let Some(id) = namespaces::create(&mut tx, &prefix, visibility).await? else {
        return Err(Error::conflict(
            "the registry has a namespace with this prefix already",
        ));
    };
    let detail = json!({"namespace": prefix.as_str(), "visibility": visibility.as_str()});
    events::record_change(&mut *tx, &caller.name, Kind::NamespaceCreate, detail).await?;
    let created = find(&mut *tx, &caller, id).await?;
    tx.commit().await?;
    let location = format!("/api/v1/namespaces/{id}");
    let namespace = Json(created.into_namespace(&caller));
    Ok((StatusCode::CREATED, [(LOCATION, location)], namespace).into_response())
}

/// `GET /api/v1/namespaces/{id}` shows a namespace.
pub async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(namespace): Path<String>,
) -> Result<Json<Namespace>, Error> {
    let found = find(state.db.pool(), &caller, id(&namespace, "namespace")?).await?;
    Ok(Json(found.into_namespace(&caller)))
}

/// The body of a request that changes a namespace.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Update {
    visibility: String,
}

/// `PATCH /api/v1/namespaces/{id}` sets the visibility of a namespace, as
/// an admin of it may.
pub async fn update(
    State(state): State<AppState>,
    caller: Caller,
    Path(namespace): Path<String>,
    Input(input): Input<Update>,
) -> Result<Json<Namespace>, Error> {
    let id = id(&namespace, "namespace")?;
    let visibility = visibility(&input.visibility)?;

    let mut tx = state.db.pool().begin().await?;
    let mut found = administer(&mut tx, &caller, id).await?;
    if found.visibility != visibility.as_str() {
        sqlx::query!(
            "UPDATE namespaces SET visibility = $2 WHERE id = $1",
            id,
            visibility.as_str()
        )
        .execute(&mut *tx)
        .await?;
        let detail = json!({"namespace": found.prefix, "visibility": visibility.as_str()});
        events::record_change(&mut *tx, &caller.name, Kind::NamespaceUpdate, detail).await?;
        visibility.as_str().clone_into(&mut found.visibility);
    }
    tx.commit().await?;
    Ok(Json(found.into_namespace(&caller)))
}

/// `DELETE /api/v1/namespaces/{id}` deletes a namespace with its grants.
/// Its repositories move to the namespace that takes them next, and
/// without one the namespace stays and the answer is `409`. Only a global
/// admin may.
pub async fn delete(
    State(state): State<AppState>,
    caller: Caller,
    Path(namespace): Path<String>,
) -> Result<StatusCode, Error> {
    caller.require_admin()?;
    let id = id(&namespace, "namespace")?;

    let mut tx = state.db.pool().begin().await?;
    let prefix = match namespaces::delete(&mut tx, id).await {
        Ok(prefix) => prefix,
        Err(DeleteError::Unknown) => return Err(unknown()),
        Err(DeleteError::HasRepositories) => {
            return Err(Error::conflict(
                "the namespace has repositories that no other namespace takes",
            ));
        }
        Err(DeleteError::Database(err)) => return Err(err.into()),
    };
    let detail = json!({"namespace": prefix.as_str()});
    events::record_change(&mut *tx, &caller.name, Kind::NamespaceDelete, detail).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

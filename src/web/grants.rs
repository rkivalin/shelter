//! Grants: those of a namespace, `/api/v1/namespaces/{id}/grants`, and
//! those of a principal, `/api/v1/principals/{id}/grants`.
//!
//! An admin of the namespace, or a global admin, reads and changes the
//! grants of a namespace. A principal reads its own grants, and an admin
//! of a namespace those of any principal in the namespaces it administers.
//! A grant holds the fewest permissions that give what it was set to:
//! `pull` and `admin` become `admin` alone, which lets its principal pull
//! too.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::input::Input;
use super::namespaces::{administer, administered};
use super::principals::{self, require_reader};
use super::{Caller, Error, id, principal_id};
use crate::access::{Permission, Permissions};
use crate::events::{self, Kind};
use crate::server::AppState;

/// A grant as a response has it.
#[derive(Serialize)]
pub struct Grant {
    principal: Subject,
    permissions: Vec<&'static str>,
}

/// A list of grants as a response has it.
#[derive(Serialize)]
pub struct Grants {
    grants: Vec<Grant>,
}

/// The principal of a grant.
#[derive(Serialize)]
struct Subject {
    id: i64,
    name: String,
    kind: String,
}

/// A grant of a principal as a response has it.
#[derive(Serialize)]
pub struct Held {
    namespace: Scope,
    permissions: Vec<&'static str>,
}

/// The grants of a principal as a response has them.
#[derive(Serialize)]
pub struct Holdings {
    grants: Vec<Held>,
}

/// The namespace of a grant.
#[derive(Serialize)]
struct Scope {
    id: i64,
    prefix: String,
    visibility: String,
}

/// The fewest permissions that give what `names` gives, in the order they
/// are documented in.
fn granted(names: &[String]) -> Vec<&'static str> {
    Permissions::from_names(names.iter().map(String::as_str)).fewest()
}

/// `GET /api/v1/namespaces/{id}/grants` lists the grants of a namespace,
/// in the order of the names of their principals.
pub async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Path(namespace): Path<String>,
) -> Result<Json<Grants>, Error> {
    let namespace = administered(state.db.pool(), &caller, id(&namespace, "namespace")?).await?;
    let rows = sqlx::query!(
        "SELECT principals.id, principals.name, principals.kind, grants.perms
         FROM grants JOIN principals ON principals.id = grants.principal_id
         WHERE grants.namespace_id = $1
         ORDER BY principals.name",
        namespace.id
    )
    .fetch_all(state.db.pool())
    .await?;
    let grants = rows.into_iter().map(|row| Grant {
        permissions: granted(&row.perms),
        principal: Subject {
            id: row.id,
            name: row.name,
            kind: row.kind,
        },
    });
    Ok(Json(Grants {
        grants: grants.collect(),
    }))
}

/// `GET /api/v1/principals/{id}/grants` lists the grants of a principal,
/// in the order of the prefixes of their namespaces. The principal itself
/// and a global admin get all of them, and an admin of a namespace those
/// in the namespaces it administers: what the grants of those namespaces
/// show it.
pub async fn of_principal(
    State(state): State<AppState>,
    caller: Caller,
    Path(principal): Path<String>,
) -> Result<Json<Holdings>, Error> {
    let principal = principal_id(&principal, &caller)?;
    if principal != caller.id {
        require_reader(&state, &caller).await?;
    }
    if principals::find(state.db.pool(), principal)
        .await?
        .is_none()
    {
        return Err(Error::not_found("no such principal"));
    }
    let rows = sqlx::query!(
        "SELECT namespaces.id, namespaces.prefix, namespaces.visibility, grants.perms
         FROM grants JOIN namespaces ON namespaces.id = grants.namespace_id
         WHERE grants.principal_id = $1
           AND ($2 OR EXISTS (
               SELECT FROM grants AS own
               WHERE own.namespace_id = grants.namespace_id
                 AND own.principal_id = $3
                 AND 'admin' = ANY(own.perms)
           ))
         ORDER BY namespaces.prefix",
        principal,
        caller.admin || principal == caller.id,
        caller.id
    )
    .fetch_all(state.db.pool())
    .await?;
    let grants = rows.into_iter().map(|row| Held {
        permissions: granted(&row.perms),
        namespace: Scope {
            id: row.id,
            prefix: row.prefix,
            visibility: row.visibility,
        },
    });
    Ok(Json(Holdings {
        grants: grants.collect(),
    }))
}

/// The body of a request that sets a grant: the permissions it has from
/// then on.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Set {
    permissions: Vec<String>,
}

/// `PUT /api/v1/namespaces/{id}/grants/{principal}` grants a principal
/// the permissions of the request in the namespace, in place of what it
/// was granted there before, and answers with the fewest that give them.
pub async fn set(
    State(state): State<AppState>,
    caller: Caller,
    Path((namespace, principal)): Path<(String, String)>,
    Input(input): Input<Set>,
) -> Result<Json<Grant>, Error> {
    let namespace = id(&namespace, "namespace")?;
    let principal = principal_id(&principal, &caller)?;
    let known = |name: &String| Permission::parse(name).is_some();
    if input.permissions.is_empty() || !input.permissions.iter().all(known) {
        return Err(Error::invalid(
            "a grant has at least one permission of pull, push, delete and admin",
        ));
    }
    let permissions = granted(&input.permissions);

    let mut tx = state.db.pool().begin().await?;
    let namespace = administer(&mut tx, &caller, namespace).await?;
    let subject = sqlx::query_as!(
        Subject,
        "SELECT id, name, kind FROM principals WHERE id = $1 FOR KEY SHARE",
        principal
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| Error::not_found("no such principal"))?;
    let former = sqlx::query_scalar!(
        "SELECT perms FROM grants WHERE namespace_id = $1 AND principal_id = $2",
        namespace.id,
        subject.id
    )
    .fetch_optional(&mut *tx)
    .await?;
    if former.as_deref().map(granted).as_ref() != Some(&permissions) {
        let perms: Vec<String> = permissions.iter().map(|&name| name.to_owned()).collect();
        sqlx::query!(
            "INSERT INTO grants (namespace_id, principal_id, perms) VALUES ($1, $2, $3)
             ON CONFLICT (namespace_id, principal_id) DO UPDATE SET perms = excluded.perms",
            namespace.id,
            subject.id,
            &perms
        )
        .execute(&mut *tx)
        .await?;
        let detail = json!({
            "namespace": namespace.prefix,
            "principal": subject.name,
            "permissions": permissions,
        });
        events::record_change(&mut *tx, &caller.name, Kind::GrantSet, detail).await?;
    }
    tx.commit().await?;
    Ok(Json(Grant {
        principal: subject,
        permissions,
    }))
}

/// `DELETE /api/v1/namespaces/{id}/grants/{principal}` takes from a
/// principal what it was granted in the namespace.
pub async fn delete(
    State(state): State<AppState>,
    caller: Caller,
    Path((namespace, principal)): Path<(String, String)>,
) -> Result<StatusCode, Error> {
    let namespace = id(&namespace, "namespace")?;
    let principal = principal_id(&principal, &caller)?;

    let mut tx = state.db.pool().begin().await?;
    let namespace = administer(&mut tx, &caller, namespace).await?;
    let name = sqlx::query_scalar!(
        "WITH deleted AS (
             DELETE FROM grants WHERE namespace_id = $1 AND principal_id = $2
             RETURNING principal_id
         )
         SELECT name FROM principals JOIN deleted ON deleted.principal_id = principals.id",
        namespace.id,
        principal
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| Error::not_found("no such grant"))?;
    let detail = json!({"namespace": namespace.prefix, "principal": name});
    events::record_change(&mut *tx, &caller.name, Kind::GrantDelete, detail).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    #[test]
    fn keeps_the_fewest_permissions_that_give_a_grant() {
        let granted = |names: &[&str]| {
            let names: Vec<String> = names.iter().map(|&name| name.to_owned()).collect();
            super::granted(&names)
        };
        assert_eq!(granted(&["push"]), ["push"]);
        assert_eq!(granted(&["admin", "pull", "admin"]), ["admin"]);
        assert_eq!(granted(&["delete", "push", "pull"]), ["push", "delete"]);
        assert_eq!(granted(&["delete", "pull", "delete"]), ["pull", "delete"]);
        assert_eq!(granted(&[]), [""; 0]);
    }
}

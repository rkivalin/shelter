//! The history of the registry: `/api/v1/events`.
//!
//! A caller sees the events that concern what it may see now: those of
//! the repositories it may pull from, their descriptions included, the
//! administrative events of the namespaces it is an admin of, and those of
//! itself and its access tokens. A global admin sees them all, and alone
//! sees the deletions of namespaces. The names in an event decide, as the
//! registry has them now, for an event of the past as well: one that names a
//! repository, a namespace or a principal goes to whoever may see what has
//! that name today.
//!
//! The list has the most recent events first, in pages: see
//! [`super::page`]. A page looks through at most [`SCAN`] events of the
//! history, so it can have fewer entries than `limit` and still have
//! `next`.

use axum::Json;
use axum::extract::{RawQuery, State};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;

use super::page::{Params, name_part};
use super::{Caller, Error};
use crate::events::Kind;
use crate::name::RepoName;
use crate::server::AppState;

/// The most events of the history that a page looks through for those
/// that the caller may see and that the request asks for.
pub const SCAN: i64 = 10_000;

/// The administrative events of a namespace, which name it by its prefix
/// in `detail`.
const NAMESPACE_KINDS: [Kind; 5] = [
    Kind::NamespaceCreate,
    Kind::NamespaceUpdate,
    Kind::GrantSet,
    Kind::GrantDelete,
    Kind::RetentionSet,
];

/// The events of a principal and of its access tokens, which name it in
/// `detail`.
const PRINCIPAL_KINDS: [Kind; 5] = [
    Kind::PrincipalCreate,
    Kind::PrincipalUpdate,
    Kind::PrincipalDelete,
    Kind::TokenCreate,
    Kind::TokenDelete,
];

/// The kinds of events that a request asks for with `type`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Type {
    /// Tags that were pushed.
    Pushes,
    /// Tags, manifests, blobs and repositories that clients deleted.
    Deletions,
    /// Tags and manifests that retention deleted.
    Retention,
    /// Administrative changes: of namespaces, grants, retention rules,
    /// principals, access tokens and the descriptions of repositories.
    Changes,
}

impl Type {
    fn parse(name: Option<&str>) -> Result<Option<Self>, Error> {
        let parsed = match name {
            None => return Ok(None),
            Some("pushes") => Self::Pushes,
            Some("deletions") => Self::Deletions,
            Some("retention") => Self::Retention,
            Some("changes") => Self::Changes,
            Some(_) => {
                return Err(Error::invalid(
                    "`type` is `pushes`, `deletions`, `retention` or `changes`",
                ));
            }
        };
        Ok(Some(parsed))
    }

    /// The kinds of the events of the type, and whether retention made
    /// them, when that decides.
    fn kinds(self) -> (Vec<Kind>, Option<bool>) {
        match self {
            Self::Pushes => (vec![Kind::TagPush], None),
            Self::Deletions => (
                vec![
                    Kind::TagDelete,
                    Kind::ManifestDelete,
                    Kind::BlobDelete,
                    Kind::RepositoryDelete,
                ],
                Some(false),
            ),
            Self::Retention => (vec![Kind::TagDelete, Kind::ManifestDelete], Some(true)),
            Self::Changes => (Kind::CHANGES.to_vec(), None),
        }
    }
}

/// An event, as a response has it.
#[derive(Debug, Serialize)]
pub struct Event {
    id: i64,
    at: DateTime<Utc>,
    actor: Option<String>,
    kind: String,
    repository: Option<String>,
    tag: Option<String>,
    digest: Option<String>,
    detail: Value,
    namespace_id: Option<i64>,
    principal_id: Option<i64>,
}

/// A page of the events, as a response has it.
#[derive(Serialize)]
pub struct Events {
    events: Vec<Event>,
    next: Option<String>,
}

/// `GET /api/v1/events` lists the events that the caller may see, the
/// most recent first. With `repository` it lists those of that
/// repository, with `search` those of the repositories whose names have
/// that text in them, and with `type` those of one type: `pushes`,
/// `deletions`, `retention` for what retention deleted, or `changes` for
/// the administrative ones.
///
/// An event that concerns no repository has the prefix of the namespace or
/// the name of the principal that it concerns in `detail`, and with them the
/// id of the namespace and of the principal that have that prefix and that
/// name now, if the registry has them.
pub async fn list(
    State(state): State<AppState>,
    caller: Caller,
    RawQuery(query): RawQuery,
) -> Result<Json<Events>, Error> {
    let params = Params::parse(query.as_deref())?;
    let invalid = || Error::invalid("`after` is not the `next` of a page of this list");
    let after = match params.after.as_deref() {
        Some(after) if after.bytes().all(|byte| byte.is_ascii_digit()) => {
            after.parse::<i64>().map_err(|_| invalid())?
        }
        Some(_) => return Err(invalid()),
        None => i64::MAX,
    };
    let repository = match params.repository.as_deref() {
        Some(name) => Some(
            RepoName::parse(name)
                .ok_or_else(|| Error::invalid("`repository` is not a repository name"))?,
        ),
        None => None,
    };
    let (kinds, by_retention) = match Type::parse(params.r#type.as_deref())? {
        Some(asked) => {
            let (kinds, by_retention) = asked.kinds();
            (Some(Kind::names(&kinds)), by_retention)
        }
        None => (None, None),
    };
    let search = match params.search.as_deref().map(name_part) {
        Some(None) => {
            return Ok(Json(Events {
                events: Vec::new(),
                next: None,
            }));
        }
        Some(part) => part,
        None => None,
    };

    let rows = sqlx::query!(
        r#"WITH spaces AS MATERIALIZED (
               SELECT namespaces.prefix,
                      namespaces.visibility = 'public'
                          OR COALESCE(grants.perms && ARRAY['pull', 'push', 'admin'], false)
                          AS pull,
                      COALESCE('admin' = ANY(grants.perms), false) AS admin
               FROM namespaces
               LEFT JOIN grants
                 ON grants.namespace_id = namespaces.id AND grants.principal_id = $1
           ),
           scanned AS MATERIALIZED (
               (SELECT id, kind, repo, detail FROM events
                WHERE $5::text IS NULL AND id < $4
                ORDER BY id DESC
                LIMIT $8)
               UNION ALL
               (SELECT id, kind, repo, detail FROM events
                WHERE repo = $5 AND id < $4
                ORDER BY id DESC
                LIMIT $8)
           ),
           shown AS (
               SELECT id FROM scanned
               WHERE ($6::text[] IS NULL OR kind = ANY($6))
                 AND ($7::bool IS NULL
                      OR COALESCE(detail->>'by' = 'retention', false) = $7)
                 AND ($12::text IS NULL OR strpos(repo, $12) > 0)
                 AND ($3 OR CASE
                     WHEN repo IS NOT NULL THEN COALESCE((
                         SELECT spaces.pull FROM spaces
                         WHERE spaces.prefix = repo
                            OR (spaces.prefix = '' OR right(spaces.prefix, 1) = '/')
                               AND starts_with(repo, spaces.prefix)
                         ORDER BY length(spaces.prefix) DESC
                         LIMIT 1
                     ), false)
                     WHEN kind = ANY($10) THEN EXISTS (
                         SELECT FROM spaces
                         WHERE spaces.admin AND spaces.prefix = detail->>'namespace'
                     )
                     WHEN kind = ANY($11) THEN
                         $2 IN (detail->>'principal', COALESCE(detail->>'name', ''))
                     ELSE false
                 END)
               ORDER BY id DESC
               LIMIT $9
           ),
           bounds AS (SELECT count(*) AS scanned, min(id) AS floor FROM scanned)
           SELECT bounds.scanned AS "scanned!", bounds.floor AS "floor?",
                  events.id AS "id?", events.at AS "at?", events.actor AS "actor?",
                  events.kind AS "kind?", events.repo AS "repo?", events.tag AS "tag?",
                  events.digest AS "digest?", events.detail AS "detail?",
                  namespaces.id AS "namespace_id?", principals.id AS "principal_id?"
           FROM bounds
           LEFT JOIN shown ON true
           LEFT JOIN events ON events.id = shown.id
           LEFT JOIN namespaces
             ON events.repo IS NULL AND namespaces.prefix = events.detail->>'namespace'
           LEFT JOIN principals
             ON events.repo IS NULL
            AND principals.name = COALESCE(events.detail->>'name', events.detail->>'principal')
           ORDER BY events.id DESC"#,
        caller.id,
        caller.name,
        caller.admin,
        after,
        repository.as_ref().map(RepoName::as_str),
        kinds as Option<Vec<&str>>,
        by_retention,
        SCAN,
        params.limit as i64 + 1,
        &Kind::names(&NAMESPACE_KINDS) as &[&str],
        &Kind::names(&PRINCIPAL_KINDS) as &[&str],
        search
    )
    .fetch_all(state.db.pool())
    .await?;

    let (scanned, floor) = rows
        .first()
        .map_or((0, None), |row| (row.scanned, row.floor));
    let mut events: Vec<Event> = rows
        .into_iter()
        .filter_map(|row| {
            Some(Event {
                id: row.id?,
                at: row.at?,
                actor: row.actor,
                kind: row.kind?,
                repository: row.repo,
                tag: row.tag,
                digest: row.digest,
                detail: row.detail?,
                namespace_id: row.namespace_id,
                principal_id: row.principal_id,
            })
        })
        .collect();
    let next = match events.len() > params.limit {
        true => {
            events.truncate(params.limit);
            events.last().map(|last| last.id.to_string())
        }
        false => floor
            .filter(|_| scanned == SCAN)
            .map(|floor| floor.to_string()),
    };
    Ok(Json(Events { events, next }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_type_of_events_asked_for() {
        assert_eq!(Type::parse(None).unwrap(), None);
        assert_eq!(Type::parse(Some("pushes")).unwrap(), Some(Type::Pushes));
        assert_eq!(Type::parse(Some("changes")).unwrap(), Some(Type::Changes));
        for name in ["push", "Pushes", "all", "tag.push"] {
            let error = Type::parse(Some(name)).unwrap_err();
            assert_eq!(error.status().as_u16(), 400, "{name}");
        }
    }

    #[test]
    fn has_each_administrative_kind_in_the_changes() {
        let (changes, by_retention) = Type::Changes.kinds();
        assert_eq!(by_retention, None);
        let others = [Kind::NamespaceDelete, Kind::RepositoryUpdate];
        let expected = NAMESPACE_KINDS.iter().chain(&PRINCIPAL_KINDS);
        let expected: Vec<_> = expected.chain(&others).collect();
        assert_eq!(changes.len(), expected.len());
        for kind in expected {
            assert!(changes.contains(kind), "{kind:?}");
        }
        for asked in [Type::Pushes, Type::Deletions, Type::Retention] {
            let (kinds, _) = asked.kinds();
            assert!(
                kinds.iter().all(|kind| !changes.contains(kind)),
                "{asked:?}"
            );
        }
    }
}

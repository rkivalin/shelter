//! Repositories and what they hold: `/api/v1/repositories`.
//!
//! A viewer sees the repositories that it may pull from: those of a
//! public namespace, those of a namespace where it has a grant to pull,
//! and every one when it is a global admin. A client without credentials
//! sees those of the public namespaces. A repository that the viewer may
//! not pull from is answered as one that doesn't exist.
//!
//! A repository names its namespace by its prefix, and by its id to a
//! viewer that may know of the namespace, as the namespace API has it: a
//! global admin, or a principal with a grant there.
//!
//! A repository is named by its name, as in
//! `/api/v1/repositories/library/app`, and what it holds by a path after
//! `/-/`, which no name has: `…/-/tags`, `…/-/manifests/<reference>` and
//! `…/-/manifests/<reference>/config`. A repository and a manifest are also
//! deleted at their paths, by a principal with the permission to delete in
//! the namespace, whether or not it may pull there. A principal with the
//! permission to push there gives the repository its description.
//!
//! A list comes in pages: see [`super::page`].

use std::collections::HashMap;

use anyhow::{Context, anyhow};
use axum::Json;
use axum::extract::{Path, RawQuery, State};
use axum::http::HeaderValue;
use axum::http::header::{ALLOW, CONTENT_TYPE};
use axum::response::{IntoResponse, Response};
use bytes::BytesMut;
use chrono::{DateTime, Utc};
use futures_util::TryStreamExt;
use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize};
use serde_json::json;
use serde_json::value::RawValue;
use sqlx::{PgConnection, PgExecutor, PgPool};
use tokio::task::spawn_blocking;
use tracing::Instrument;

use super::input::Input;
use super::namespaces::require_known;
use super::page::{Params, cut, name_part};
use super::{Caller, Error, Viewer, id, wrong_method};
use crate::access::{self, Permission, Permissions, Principal};
use crate::api;
use crate::events::{self, Kind};
use crate::name::{Digest, Reference, RepoName, Tag};
use crate::removal::{self, Removed};
use crate::server::AppState;
use crate::storage::Key;

/// The most tags, referrers and indexes that a manifest names of its own.
const LISTED: i64 = 100;

/// The largest manifest that a list reads to show what it says: the
/// platforms of an index, the annotations of a referrer. No real one is
/// as large, and a list reads no more than a page of them.
const MAX_READ: i64 = 256 * 1024;

/// The largest config that is shown.
const MAX_CONFIG: i64 = 1024 * 1024;

/// The most characters the description of a repository has.
const MAX_DESCRIPTION_LEN: usize = 2000;

fn unknown() -> Error {
    Error::not_found("no such repository")
}

fn unknown_manifest() -> Error {
    Error::not_found("no such manifest")
}

/// A repository in a list, as a response has it.
#[derive(Serialize)]
pub struct Listed {
    name: String,
    description: String,
    namespace: String,
    namespace_id: Option<i64>,
    visibility: String,
    last_push_at: DateTime<Utc>,
}

/// A page of the repositories, as a response has it.
#[derive(Serialize)]
pub struct Repositories {
    repositories: Vec<Listed>,
    next: Option<String>,
}

/// `GET /api/v1/repositories` lists the repositories that the viewer may
/// pull from in the order of their names. With `search`, it lists those
/// whose names have that text in them, and with `namespace`, the id of a
/// namespace that the viewer may know of, those that belong to that
/// namespace.
pub async fn list(
    State(state): State<AppState>,
    viewer: Viewer,
    RawQuery(query): RawQuery,
) -> Result<Json<Repositories>, Error> {
    let params = Params::parse(query.as_deref())?;
    let after = match params.after {
        Some(after) => RepoName::parse(&after)
            .ok_or_else(|| Error::invalid("`after` is not a repository name"))?
            .as_str()
            .to_owned(),
        None => String::new(),
    };
    let namespace = match params.namespace.as_deref() {
        Some(text) if text.bytes().all(|byte| byte.is_ascii_digit()) => {
            Some(id(text, "namespace")?)
        }
        Some(_) => return Err(Error::invalid("`namespace` is the id of a namespace")),
        None => None,
    };
    if let Some(namespace) = namespace {
        require_known(state.db.pool(), &viewer, namespace).await?;
    }
    let Some(search) = name_part(params.search.as_deref().unwrap_or_default()) else {
        return Ok(Json(Repositories {
            repositories: Vec::new(),
            next: None,
        }));
    };
    let mut repositories = sqlx::query_as!(
        Listed,
        r#"SELECT repos.name, repos.description, namespaces.prefix AS namespace,
                  CASE WHEN $3 OR grants.principal_id IS NOT NULL
                       THEN namespaces.id END AS "namespace_id?",
                  namespaces.visibility, repos.last_push_at
           FROM repos
           JOIN namespaces ON namespaces.id = repos.namespace_id
           LEFT JOIN grants ON grants.namespace_id = namespaces.id AND grants.principal_id = $4
           WHERE repos.name > $1 AND strpos(repos.name, $2) > 0
             AND ($5::bigint IS NULL OR repos.namespace_id = $5)
             AND (namespaces.visibility = 'public' OR $3
                  OR grants.perms && ARRAY['pull', 'push', 'admin'])
           ORDER BY repos.name
           LIMIT $6"#,
        after,
        search,
        viewer.admin(),
        viewer.id(),
        namespace,
        params.limit as i64 + 1
    )
    .fetch_all(state.db.pool())
    .await?;
    let next = cut(&mut repositories, params.limit, |last| last.name.clone());
    Ok(Json(Repositories { repositories, next }))
}

/// `GET /api/v1/repositories/{name}…` answers for a repository, or for
/// what it holds after `/-/`.
pub async fn read(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(path): Path<String>,
    RawQuery(query): RawQuery,
) -> Result<Response, Error> {
    let (name, target) = Target::parse(&path, state.max_name_len)?;
    let mut db = state.db.pool().acquire().await?;
    let repo = find(&mut db, viewer.principal(), &name).await?;
    drop(db);
    match target {
        Target::Repository => {
            let registry = state.signer.service();
            let repo = repository(state.db.pool(), registry, &name, repo).await?;
            Ok(Json(repo).into_response())
        }
        Target::Tags => {
            Ok(Json(tags(state.db.pool(), &repo, query.as_deref()).await?).into_response())
        }
        Target::Manifest(reference) => {
            Ok(Json(manifest(state.db.pool(), &repo, &reference).await?).into_response())
        }
        Target::Config(reference) => config(&state, &repo, &reference).await,
    }
}

/// The body of a request that changes a repository.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Update {
    description: String,
}

/// `PATCH /api/v1/repositories/{name}` sets the description of a repository,
/// and the empty text takes it away: see [`description`]. It answers with
/// the repository as [`read`] does.
///
/// The caller needs the permission to push in the namespace. Without it, a
/// caller that may pull from the repository gets `403`, and any other the
/// `404` of a repository that doesn't exist.
pub async fn update(
    State(state): State<AppState>,
    caller: Caller,
    Path(path): Path<String>,
    input: Result<Input<Update>, Error>,
) -> Result<Json<Repository>, Error> {
    let (name, target) = Target::parse(&path, state.max_name_len)?;
    if target != Target::Repository {
        return Err(target.wrong_method());
    }
    let Input(input) = input?;
    let description = description(&input.description)?;
    require(state.db.pool(), &caller, &name, Permission::Push).await?;

    let mut tx = state.db.pool().begin().await?;
    let former = sqlx::query!(
        "SELECT id, description FROM repos WHERE name = $1 FOR NO KEY UPDATE",
        name.as_str()
    )
    .fetch_optional(&mut *tx)
    .await?;
    let former = former.ok_or_else(unknown)?;
    if former.description != description {
        sqlx::query!(
            "UPDATE repos SET description = $2 WHERE id = $1",
            former.id,
            description
        )
        .execute(&mut *tx)
        .await?;
        let (actor, kind) = (Some(caller.name.as_str()), Kind::RepositoryUpdate);
        let detail = json!({"description": description});
        events::record_repo(&mut *tx, actor, kind, &name, detail).await?;
    }
    let repo = find(&mut tx, Some(&caller), &name).await?;
    let repo = repository(&mut *tx, state.signer.service(), &name, repo).await?;
    tx.commit().await?;
    Ok(Json(repo))
}

/// The description that `text` gives a repository: plain text of at most
/// [`MAX_DESCRIPTION_LEN`] characters, with `\n` for every line break and no
/// white space at its ends. A text that is longer is refused, and so is one
/// with a control character other than a line break or a tab.
fn description(text: &str) -> Result<String, Error> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    if text
        .chars()
        .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return Err(Error::invalid(
            "the description has a control character other than a line break or a tab",
        ));
    }
    let text = text.trim();
    if text.chars().count() > MAX_DESCRIPTION_LEN {
        return Err(Error::invalid(format!(
            "the description has more than {MAX_DESCRIPTION_LEN} characters"
        )));
    }
    Ok(text.to_owned())
}

/// What a delete took out of a repository, as a response has it.
#[derive(Serialize)]
pub struct Deleted {
    tags: u64,
    manifests: u64,
}

/// `DELETE /api/v1/repositories/{name}` deletes the repository with all
/// that it has: see [`removal::delete_repo`]. It goes on to its end when the
/// client goes away.
///
/// `DELETE /api/v1/repositories/{name}/-/manifests/{reference}` by a tag
/// deletes the tag and leaves the manifest. By a digest it deletes the
/// manifest with the tags that name it, its place in the indexes that list
/// it and what it alone kept: see [`removal::delete_with_kept`].
///
/// The caller needs the permission to delete in the namespace, and not the
/// one to pull. Without it, a caller that may pull from the repository gets
/// `403`, and any other the `404` of a repository that doesn't exist.
pub async fn delete(
    State(state): State<AppState>,
    caller: Caller,
    Path(path): Path<String>,
) -> Result<Json<Deleted>, Error> {
    let (name, target) = Target::parse(&path, state.max_name_len)?;
    let removed = match target {
        Target::Repository => {
            require(state.db.pool(), &caller, &name, Permission::Delete).await?;
            let delete = async move {
                let actor = Some(caller.name.as_str());
                removal::delete_repo(state.db.pool(), &state.store, actor, &name).await
            };
            let removed = tokio::spawn(delete.in_current_span()).await??;
            removed.ok_or_else(unknown)?
        }
        Target::Manifest(reference) => {
            require(state.db.pool(), &caller, &name, Permission::Delete).await?;
            delete_reference(state.db.pool(), &caller, &name, &reference).await?
        }
        Target::Tags | Target::Config(_) => return Err(target.wrong_method()),
    };
    Ok(Json(Deleted {
        tags: removed.tags,
        manifests: removed.manifests,
    }))
}

/// Refuses the request unless the registry has repository `name` and
/// `caller` has `permission` in its namespace.
async fn require(
    db: &PgPool,
    caller: &Caller,
    name: &RepoName,
    permission: Permission,
) -> Result<(), Error> {
    let permissions = access::permissions(db, Some(caller), name).await?;
    let allowed = permissions.has(permission);
    if !allowed && !permissions.has(Permission::Pull) {
        return Err(unknown());
    }
    let exists = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT FROM repos WHERE name = $1) AS "exists!""#,
        name.as_str()
    )
    .fetch_one(db)
    .await?;
    if !exists {
        return Err(unknown());
    }
    if !allowed {
        return Err(Error::forbidden(format!(
            "only a principal with the permission to {} in the namespace may do this",
            permission.as_str()
        )));
    }
    Ok(())
}

/// Deletes the tag or the manifest of repository `name` that `reference`
/// names.
async fn delete_reference(
    db: &PgPool,
    caller: &Caller,
    name: &RepoName,
    reference: &Reference,
) -> Result<Removed, Error> {
    let actor = Some(caller.name.as_str());
    match reference {
        Reference::Tag(tag) => {
            let manifest = removal::delete_tag(db, actor, name, tag).await?;
            manifest.ok_or_else(|| Error::not_found("no such tag"))?;
            Ok(Removed {
                tags: 1,
                manifests: 0,
            })
        }
        Reference::Digest(digest) => {
            let mut tx = db.begin().await?;
            let removed = removal::delete_with_kept(&mut tx, actor, name, digest).await?;
            let removed = removed.ok_or_else(unknown_manifest)?;
            tx.commit().await?;
            Ok(removed)
        }
    }
}

/// What a path under `/api/v1/repositories/` names.
#[derive(Debug, PartialEq, Eq)]
enum Target {
    Repository,
    Tags,
    Manifest(Reference),
    Config(Reference),
}

impl Target {
    /// Reads `path`, which is a repository name with at most `max_len`
    /// characters, and what follows it after `/-/`.
    fn parse(path: &str, max_len: usize) -> Result<(RepoName, Self), Error> {
        let (name, rest) = match path.split_once("/-/") {
            Some((name, rest)) => (name, Some(rest)),
            None => (path, None),
        };
        let name = RepoName::parse(name).filter(|name| name.as_str().len() <= max_len);
        let name = name.ok_or_else(unknown)?;
        let target = match rest {
            None => Self::Repository,
            Some("tags") => Self::Tags,
            Some(rest) => {
                let reference = rest.strip_prefix("manifests/");
                let reference = reference.ok_or_else(|| Error::not_found("no such endpoint"))?;
                let (reference, config) = match reference.strip_suffix("/config") {
                    Some(reference) => (reference, true),
                    None => (reference, false),
                };
                let reference = Reference::parse(reference).ok_or_else(unknown_manifest)?;
                match config {
                    true => Self::Config(reference),
                    false => Self::Manifest(reference),
                }
            }
        };
        Ok((name, target))
    }

    /// The answer to a request with a method that the path of the target
    /// doesn't take, though another path under `/api/v1/repositories/` does.
    fn wrong_method(&self) -> Error {
        let allow = match self {
            Self::Repository => "GET,HEAD,PATCH,DELETE",
            Self::Manifest(_) => "GET,HEAD,DELETE",
            Self::Tags | Self::Config(_) => "GET,HEAD",
        };
        wrong_method().with_header(ALLOW, HeaderValue::from_static(allow))
    }
}

/// A repository that the viewer may pull from.
struct Found {
    id: i64,
    description: String,
    namespace: String,
    namespace_id: Option<i64>,
    visibility: String,
    created_at: DateTime<Utc>,
    last_push_at: DateTime<Utc>,
    permissions: Permissions,
}

/// Repository `name` for `viewer`, or for a client without credentials,
/// unless the registry hasn't got it or the viewer may not pull from it.
async fn find(
    db: &mut PgConnection,
    viewer: Option<&Principal>,
    name: &RepoName,
) -> Result<Found, Error> {
    let permissions = access::permissions(&mut *db, viewer, name).await?;
    if !permissions.has(Permission::Pull) {
        return Err(unknown());
    }
    let found = sqlx::query!(
        r#"SELECT repos.id, repos.description, namespaces.prefix,
                  CASE WHEN $2 OR grants.principal_id IS NOT NULL
                       THEN namespaces.id END AS "namespace_id?",
                  namespaces.visibility, repos.created_at, repos.last_push_at
           FROM repos
           JOIN namespaces ON namespaces.id = repos.namespace_id
           LEFT JOIN grants ON grants.namespace_id = namespaces.id AND grants.principal_id = $3
           WHERE repos.name = $1"#,
        name.as_str(),
        viewer.is_some_and(|viewer| viewer.admin),
        viewer.map(|viewer| viewer.id)
    )
    .fetch_optional(db)
    .await?;
    let found = found.ok_or_else(unknown)?;
    Ok(Found {
        id: found.id,
        description: found.description,
        namespace: found.prefix,
        namespace_id: found.namespace_id,
        visibility: found.visibility,
        created_at: found.created_at,
        last_push_at: found.last_push_at,
        permissions,
    })
}

/// A repository, as a response has it.
#[derive(Serialize)]
pub struct Repository {
    name: String,
    description: String,
    registry: String,
    namespace: String,
    namespace_id: Option<i64>,
    visibility: String,
    created_at: DateTime<Utc>,
    last_push_at: DateTime<Utc>,
    tags: i64,
    permissions: Vec<&'static str>,
}

/// A repository with `registry`, the host that clients pull from it at, how
/// many tags it has and what the viewer may do in it.
async fn repository(
    db: impl PgExecutor<'_>,
    registry: &str,
    name: &RepoName,
    repo: Found,
) -> Result<Repository, Error> {
    let tags = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM tags WHERE repo_id = $1"#,
        repo.id
    )
    .fetch_one(db)
    .await?;
    Ok(Repository {
        name: name.as_str().to_owned(),
        description: repo.description,
        registry: registry.to_owned(),
        namespace: repo.namespace,
        namespace_id: repo.namespace_id,
        visibility: repo.visibility,
        created_at: repo.created_at,
        last_push_at: repo.last_push_at,
        tags,
        permissions: repo.permissions.names(),
    })
}

/// The order of a list of tags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Order {
    /// The most recently pushed first.
    Pushed,
    /// In the order of the bytes of their names.
    Name,
}

/// The tag that a page of tags starts after.
#[derive(Debug, PartialEq, Eq)]
struct Position {
    pushed_at: Option<DateTime<Utc>>,
    name: String,
}

impl Position {
    /// Reads `after` as a list of tags in `order` spells it in `next`: a
    /// tag, after the time it was pushed in microseconds and a `,` when
    /// the most recently pushed come first.
    fn parse(after: Option<&str>, order: Order) -> Result<Self, Error> {
        let Some(after) = after else {
            return Ok(Self {
                pushed_at: None,
                name: String::new(),
            });
        };
        let invalid = || Error::invalid("`after` is not the `next` of a page of this list");
        let (pushed_at, name) = match order {
            Order::Name => (None, after),
            Order::Pushed => {
                let (micros, name) = after.split_once(',').ok_or_else(invalid)?;
                let micros = micros.parse().map_err(|_| invalid())?;
                let pushed_at = DateTime::from_timestamp_micros(micros).ok_or_else(invalid)?;
                (Some(pushed_at), name)
            }
        };
        let name = Tag::parse(name).ok_or_else(invalid)?.as_str().to_owned();
        Ok(Self { pushed_at, name })
    }

    /// How `next` spells the position after the tag `name` that was
    /// pushed at `pushed_at`, in a list in `order`.
    fn spell(order: Order, name: &str, pushed_at: DateTime<Utc>) -> String {
        match order {
            Order::Name => name.to_owned(),
            Order::Pushed => format!("{},{name}", pushed_at.timestamp_micros()),
        }
    }
}

/// A tag in a list, as a response has it.
#[derive(Serialize)]
pub struct TagEntry {
    name: String,
    digest: String,
    pushed_at: DateTime<Utc>,
    media_type: String,
    artifact_type: Option<String>,
    blob_size: i64,
    platforms: Option<Vec<String>>,
    referrers: Vec<Referrers>,
}

/// How many referrers of an artifact type a manifest has.
#[derive(Clone, Serialize)]
pub struct Referrers {
    artifact_type: Option<String>,
    count: i64,
}

/// A page of the tags of a repository, as a response has it.
#[derive(Serialize)]
pub struct Tags {
    tags: Vec<TagEntry>,
    next: Option<String>,
}

/// A tag as the list of a repository's tags has it.
struct Named {
    name: String,
    manifest: String,
    pushed_at: DateTime<Utc>,
}

/// The tags of a repository, the most recently pushed first, or with
/// `sort=name` in the order of their names. Each has the manifest that it
/// names with the bytes of the blobs it uses, the platforms of an index
/// and how many referrers of each artifact type it has.
async fn tags(db: &PgPool, repo: &Found, query: Option<&str>) -> Result<Tags, Error> {
    let params = Params::parse(query)?;
    let order = match params.sort.as_deref() {
        None | Some("pushed") => Order::Pushed,
        Some("name") => Order::Name,
        Some(_) => return Err(Error::invalid("`sort` is `pushed` or `name`")),
    };
    let after = Position::parse(params.after.as_deref(), order)?;
    let limit = params.limit as i64 + 1;
    let mut named = match order {
        Order::Pushed => {
            sqlx::query_as!(
                Named,
                r#"SELECT name, manifest, pushed_at FROM tags
                   WHERE repo_id = $1
                     AND (pushed_at, name) < (COALESCE($2::timestamptz, 'infinity'), $3::text)
                   ORDER BY pushed_at DESC, name DESC
                   LIMIT $4"#,
                repo.id,
                after.pushed_at,
                after.name,
                limit
            )
            .fetch_all(db)
            .await?
        }
        Order::Name => {
            sqlx::query_as!(
                Named,
                "SELECT name, manifest, pushed_at FROM tags
                 WHERE repo_id = $1 AND name > $2
                 ORDER BY name
                 LIMIT $3",
                repo.id,
                after.name,
                limit
            )
            .fetch_all(db)
            .await?
        }
    };
    let next = cut(&mut named, params.limit, |last| {
        Position::spell(order, &last.name, last.pushed_at)
    });

    let mut digests: Vec<String> = named.iter().map(|tag| tag.manifest.clone()).collect();
    digests.sort_unstable();
    digests.dedup();
    let shown = details(db, repo.id, &digests).await?;
    let referrers = referrers_by_type(db, repo.id, &digests).await?;
    let tags = named.into_iter().filter_map(|tag| {
        let shown = shown.get(&tag.manifest)?;
        Some(TagEntry {
            referrers: referrers.get(&tag.manifest).cloned().unwrap_or_default(),
            name: tag.name,
            digest: tag.manifest,
            pushed_at: tag.pushed_at,
            media_type: shown.media_type.clone(),
            artifact_type: shown.artifact_type.clone(),
            blob_size: shown.blob_size,
            platforms: shown.platforms.clone(),
        })
    });
    Ok(Tags {
        tags: tags.collect(),
        next,
    })
}

/// What a list shows of a manifest.
struct Shown {
    media_type: String,
    artifact_type: Option<String>,
    blob_size: i64,
    platforms: Option<Vec<String>>,
}

/// What a list shows of the manifests of repository `repo_id` that
/// `digests` name, by their digests. A manifest that the repository
/// hasn't got is left out.
///
/// The bytes of the blobs that a manifest uses are those of its config
/// and its layers, and for an index those of the manifests that it lists:
/// each blob once, however many of them use it. A blob that the
/// repository has lost since is not counted.
async fn details(
    db: &PgPool,
    repo_id: i64,
    digests: &[String],
) -> Result<HashMap<String, Shown>, Error> {
    let index_types: Vec<String> = api::index_types().map(str::to_owned).collect();
    let rows = sqlx::query!(
        r#"SELECT manifests.digest, manifests.media_type, manifests.artifact_type,
                  CASE WHEN manifests.media_type = ANY($3) AND manifests.size <= $4
                       THEN manifests.raw END AS raw,
                  (SELECT COALESCE(sum(blobs.size), 0) FROM blobs
                   WHERE blobs.digest IN (
                       SELECT used.blob FROM manifest_blobs AS used
                       WHERE used.repo_id = manifests.repo_id
                         AND used.manifest = manifests.digest
                       UNION
                       SELECT used.blob
                       FROM manifest_children AS listed
                       JOIN manifest_blobs AS used
                         ON used.repo_id = listed.repo_id AND used.manifest = listed.child
                       WHERE listed.repo_id = manifests.repo_id
                         AND listed.parent = manifests.digest
                   ))::bigint AS "blob_size!"
           FROM manifests
           WHERE manifests.repo_id = $1 AND manifests.digest = ANY($2)"#,
        repo_id,
        digests,
        &index_types,
        MAX_READ
    )
    .fetch_all(db)
    .await?;
    let read = spawn_blocking(move || {
        let rows = rows.into_iter();
        let shown = rows.map(|row| {
            let platforms = row.raw.as_deref().and_then(platforms);
            let shown = Shown {
                media_type: row.media_type,
                artifact_type: row.artifact_type,
                blob_size: row.blob_size,
                platforms,
            };
            (row.digest, shown)
        });
        shown.collect::<HashMap<_, _>>()
    });
    Ok(read.await?)
}

/// How many referrers of each artifact type the manifests of repository
/// `repo_id` that `digests` name have, by their digests.
async fn referrers_by_type(
    db: &PgPool,
    repo_id: i64,
    digests: &[String],
) -> Result<HashMap<String, Vec<Referrers>>, Error> {
    let rows = sqlx::query!(
        r#"SELECT subject AS "subject!", artifact_type, count(*) AS "count!"
           FROM manifests
           WHERE repo_id = $1 AND subject = ANY($2)
           GROUP BY subject, artifact_type
           ORDER BY subject, artifact_type"#,
        repo_id,
        digests
    )
    .fetch_all(db)
    .await?;
    let mut by_subject: HashMap<String, Vec<Referrers>> = HashMap::new();
    for row in rows {
        by_subject.entry(row.subject).or_default().push(Referrers {
            artifact_type: row.artifact_type,
            count: row.count,
        });
    }
    Ok(by_subject)
}

/// What the registry reads of a manifest to show it: the manifests that
/// an index lists, with their platforms, and the config of an image
/// manifest.
#[derive(Deserialize)]
struct Document {
    manifests: Option<Vec<Descriptor>>,
    config: Option<Descriptor>,
}

#[derive(Deserialize)]
struct Descriptor {
    digest: Option<String>,
    platform: Option<Platform>,
}

#[derive(Deserialize)]
struct Platform {
    os: Option<String>,
    architecture: Option<String>,
    variant: Option<String>,
}

/// The platforms of the manifests that the index `raw` lists, each once,
/// as `os/architecture` or `os/architecture/variant`.
fn platforms(raw: &[u8]) -> Option<Vec<String>> {
    let document: Document = serde_json::from_slice(raw).ok()?;
    let mut platforms = Vec::new();
    let listed = document.manifests?.into_iter();
    for platform in listed.filter_map(|listed| listed.platform) {
        let (Some(os), Some(architecture)) = (platform.os, platform.architecture) else {
            continue;
        };
        let platform = match platform.variant.filter(|variant| !variant.is_empty()) {
            Some(variant) => format!("{os}/{architecture}/{variant}"),
            None => format!("{os}/{architecture}"),
        };
        if !platforms.contains(&platform) {
            platforms.push(platform);
        }
    }
    Some(platforms)
}

/// A manifest with what the repository knows about it, as a response has
/// it.
#[derive(Serialize)]
pub struct Manifest {
    digest: String,
    media_type: String,
    artifact_type: Option<String>,
    subject: Option<String>,
    size: i64,
    pushed_at: DateTime<Utc>,
    blob_size: i64,
    tags: Vec<String>,
    manifest: Box<RawValue>,
    children: Vec<Child>,
    referrers: Vec<Referrer>,
    indexes: Vec<String>,
}

/// A manifest that an index lists and the repository has, as a response
/// has it.
#[derive(Serialize)]
pub struct Child {
    digest: String,
    media_type: String,
    blob_size: i64,
}

/// A manifest whose subject is another, as a response has it.
#[derive(Serialize)]
pub struct Referrer {
    digest: String,
    media_type: String,
    artifact_type: Option<String>,
    size: i64,
    pushed_at: DateTime<Utc>,
    annotations: Option<Box<RawValue>>,
}

/// A manifest as the database has it.
struct Stored {
    digest: String,
    media_type: String,
    artifact_type: Option<String>,
    subject: Option<String>,
    size: i64,
    pushed_at: DateTime<Utc>,
    raw: Vec<u8>,
}

/// The manifest of repository `repo` that `reference` names.
async fn stored(db: &PgPool, repo: &Found, reference: &Reference) -> Result<Stored, Error> {
    let (digest, tag) = match reference {
        Reference::Digest(digest) => (Some(digest.as_str()), None),
        Reference::Tag(tag) => (None, Some(tag.as_str())),
    };
    let stored = sqlx::query_as!(
        Stored,
        r#"SELECT digest, media_type, artifact_type, subject, size AS "size!", pushed_at, raw
           FROM manifests
           WHERE repo_id = $1
             AND digest = COALESCE($2, (SELECT manifest FROM tags WHERE repo_id = $1 AND name = $3))"#,
        repo.id,
        digest,
        tag
    )
    .fetch_optional(db)
    .await?;
    stored.ok_or_else(unknown_manifest)
}

/// The manifest that `reference` names, with the tags that name it, the
/// bytes of the blobs it uses, the manifests it lists that the repository
/// has, its referrers, the most recently pushed first, and the indexes
/// that list it.
async fn manifest(db: &PgPool, repo: &Found, reference: &Reference) -> Result<Manifest, Error> {
    let stored = stored(db, repo, reference).await?;
    let raw = String::from_utf8(stored.raw).context("a manifest that isn't UTF-8")?;
    let (manifest, listed) = spawn_blocking(move || -> Result<_, anyhow::Error> {
        let document: Option<Document> = serde_json::from_str(&raw).ok();
        let listed = document.and_then(|document| document.manifests);
        let listed = listed.into_iter().flatten();
        let listed: Vec<String> = listed.filter_map(|listed| listed.digest).collect();
        Ok((RawValue::from_string(raw)?, listed))
    })
    .await??;

    let mut digests = listed.clone();
    digests.push(stored.digest.clone());
    let mut shown = details(db, repo.id, &digests).await?;
    let blob_size = shown.get(&stored.digest).map_or(0, |shown| shown.blob_size);
    let mut children = Vec::new();
    for digest in listed {
        if children.iter().any(|child: &Child| child.digest == digest) {
            continue;
        }
        if let Some(shown) = shown.remove(&digest) {
            children.push(Child {
                digest,
                media_type: shown.media_type,
                blob_size: shown.blob_size,
            });
        }
    }

    let tags = sqlx::query_scalar!(
        "SELECT name FROM tags WHERE repo_id = $1 AND manifest = $2 ORDER BY name LIMIT $3",
        repo.id,
        stored.digest,
        LISTED
    )
    .fetch_all(db)
    .await?;
    let indexes = sqlx::query_scalar!(
        "SELECT parent FROM manifest_children
         WHERE repo_id = $1 AND child = $2
         ORDER BY parent
         LIMIT $3",
        repo.id,
        stored.digest,
        LISTED
    )
    .fetch_all(db)
    .await?;
    let referrers = sqlx::query!(
        r#"SELECT digest, media_type, artifact_type, size AS "size!", pushed_at,
                  CASE WHEN size <= $3 THEN raw END AS raw
           FROM manifests
           WHERE repo_id = $1 AND subject = $2
           ORDER BY pushed_at DESC, digest
           LIMIT $4"#,
        repo.id,
        stored.digest,
        MAX_READ,
        LISTED
    )
    .fetch_all(db)
    .await?;
    let referrers = spawn_blocking(move || {
        let referrers = referrers.into_iter().map(|referrer| {
            let annotations = referrer.raw.as_deref().and_then(api::annotations);
            Referrer {
                annotations: annotations.map(ToOwned::to_owned),
                digest: referrer.digest,
                media_type: referrer.media_type,
                artifact_type: referrer.artifact_type,
                size: referrer.size,
                pushed_at: referrer.pushed_at,
            }
        });
        referrers.collect::<Vec<_>>()
    })
    .await?;

    Ok(Manifest {
        digest: stored.digest,
        media_type: stored.media_type,
        artifact_type: stored.artifact_type,
        subject: stored.subject,
        size: stored.size,
        pushed_at: stored.pushed_at,
        blob_size,
        tags,
        manifest,
        children,
        referrers,
        indexes,
    })
}

/// The config of the image manifest that `reference` names, as JSON: the
/// object that says what the image runs and how it was built. A config of
/// another kind, or of more than 1 MiB, is not shown.
async fn config(state: &AppState, repo: &Found, reference: &Reference) -> Result<Response, Error> {
    let stored = stored(state.db.pool(), repo, reference).await?;
    let document: Option<Document> = serde_json::from_slice(&stored.raw).ok();
    let digest = document
        .and_then(|document| document.config)
        .and_then(|config| config.digest)
        .and_then(|digest| Digest::parse(&digest));
    let digest = digest.ok_or_else(|| Error::not_found("the manifest has no config"))?;
    let blob = sqlx::query!(
        "SELECT blobs.storage_key, blobs.size
         FROM repo_blobs JOIN blobs ON blobs.digest = repo_blobs.digest
         WHERE repo_blobs.repo_id = $1 AND repo_blobs.digest = $2",
        repo.id,
        digest.as_str()
    )
    .fetch_optional(state.db.pool())
    .await?;
    let blob = blob.ok_or_else(|| Error::not_found("the repository doesn't have the config"))?;
    if blob.size > MAX_CONFIG {
        return Err(Error::not_found("the config is too large to show"));
    }
    let key = Key::parse(&blob.storage_key).context("a blob with a malformed storage key")?;
    let mut stream = state.store.get(&key, None).await?;
    let mut data = BytesMut::new();
    while let Some(piece) = stream.try_next().await? {
        data.extend_from_slice(&piece);
        if data.len() as i64 > blob.size {
            let larger = anyhow!("the object {} is larger than its blob", key.as_str());
            return Err(larger.into());
        }
    }
    if serde_json::from_slice::<IgnoredAny>(&data).is_err() {
        return Err(Error::not_found("the config isn't JSON"));
    }
    let json = HeaderValue::from_static("application/json");
    Ok(([(CONTENT_TYPE, json)], data.freeze()).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIGEST: &str = "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    fn target(path: &str) -> Result<(String, Target), StatusCodeOf> {
        Target::parse(path, 100)
            .map(|(name, target)| (name.as_str().to_owned(), target))
            .map_err(|error| StatusCodeOf(error.status().as_u16()))
    }

    #[derive(Debug, PartialEq, Eq)]
    struct StatusCodeOf(u16);

    fn tag(tag: &str) -> Reference {
        Reference::Tag(Tag::parse(tag).unwrap())
    }

    fn digest() -> Reference {
        Reference::Digest(Digest::parse(DIGEST).unwrap())
    }

    #[test]
    fn finds_the_repository_and_what_a_path_asks_of_it() {
        let named = |name: &str, target| Ok((name.to_owned(), target));
        assert_eq!(target("app"), named("app", Target::Repository));
        assert_eq!(
            target("library/app"),
            named("library/app", Target::Repository)
        );
        assert_eq!(target("a/tags"), named("a/tags", Target::Repository));
        assert_eq!(target("a/b/-/tags"), named("a/b", Target::Tags));
        assert_eq!(
            target("a/b/-/manifests/latest"),
            named("a/b", Target::Manifest(tag("latest")))
        );
        assert_eq!(
            target(&format!("a/-/manifests/{DIGEST}")),
            named("a", Target::Manifest(digest()))
        );
        assert_eq!(
            target("a/-/manifests/config"),
            named("a", Target::Manifest(tag("config")))
        );
        assert_eq!(
            target(&format!("a/-/manifests/{DIGEST}/config")),
            named("a", Target::Config(digest()))
        );
        assert_eq!(
            target("a/-/manifests/v1/config"),
            named("a", Target::Config(tag("v1")))
        );
    }

    #[test]
    fn has_nothing_at_a_path_that_names_nothing() {
        let long = "a".repeat(101);
        for path in [
            "",
            "-",
            "A",
            "a/",
            "/a",
            &long,
            "a/-",
            "a/-/",
            "a/-/tag",
            "a/-/tags/",
            "a/-/manifests",
            "a/-/manifests/",
            "a/-/manifests/a:b",
            "a/-/manifests/v1/other",
            "a/-/manifests/v1/config/more",
            "a/-/blobs/x",
        ] {
            assert_eq!(target(path).unwrap_err(), StatusCodeOf(404), "{path}");
        }
    }

    #[test]
    fn spells_where_a_page_of_tags_ends_so_that_it_reads_back() {
        let pushed_at = DateTime::from_timestamp_micros(1_797_112_085_652_123).unwrap();
        let spelled = Position::spell(Order::Pushed, "v1.0", pushed_at);
        assert_eq!(spelled, "1797112085652123,v1.0");
        assert_eq!(
            Position::parse(Some(&spelled), Order::Pushed).unwrap(),
            Position {
                pushed_at: Some(pushed_at),
                name: "v1.0".to_owned()
            }
        );
        let spelled = Position::spell(Order::Name, "v1.0", pushed_at);
        assert_eq!(
            Position::parse(Some(&spelled), Order::Name).unwrap(),
            Position {
                pushed_at: None,
                name: "v1.0".to_owned()
            }
        );
        assert_eq!(
            Position::parse(None, Order::Pushed).unwrap(),
            Position {
                pushed_at: None,
                name: String::new()
            }
        );

        for (after, order) in [
            ("v1.0", Order::Pushed),
            ("x,v1.0", Order::Pushed),
            ("1,", Order::Pushed),
            ("1,a,b", Order::Pushed),
            ("99999999999999999999,a", Order::Pushed),
            ("1,v1.0", Order::Name),
            ("a/b", Order::Name),
        ] {
            let error = Position::parse(Some(after), order).unwrap_err();
            assert_eq!(error.status().as_u16(), 400, "{after}");
        }
    }

    #[test]
    fn names_the_platforms_of_an_index_once_each() {
        let index = json!({
            "schemaVersion": 2,
            "manifests": [
                {"digest": DIGEST, "platform": {"os": "linux", "architecture": "amd64"}},
                {"digest": DIGEST, "platform": {"os": "linux", "architecture": "arm64", "variant": "v8"}},
                {"digest": DIGEST, "platform": {"os": "linux", "architecture": "arm", "variant": ""}},
                {"digest": DIGEST, "platform": {"os": "linux", "architecture": "amd64"}},
                {"digest": DIGEST, "platform": {"os": "unknown", "architecture": "unknown"}},
                {"digest": DIGEST, "platform": {"os": "linux"}},
                {"digest": DIGEST}
            ]
        });
        assert_eq!(
            platforms(index.to_string().as_bytes()).unwrap(),
            [
                "linux/amd64",
                "linux/arm64/v8",
                "linux/arm",
                "unknown/unknown"
            ]
        );
        assert_eq!(platforms(br#"{"manifests": []}"#).unwrap(), [""; 0]);
        for raw in [&b"{}"[..], b"[]", b"{\"manifests\": {}}", b"not json"] {
            assert_eq!(platforms(raw), None);
        }
    }
}

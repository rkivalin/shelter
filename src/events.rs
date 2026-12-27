//! The history of the registry: a row for each change that someone may
//! later ask about, and the job that deletes the rows that are older than
//! the history keeps them.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::Value;
use sqlx::{PgExecutor, PgPool};
use tokio::time::sleep;
use tracing::{info, warn};

use crate::db::{self, Db};
use crate::metrics::Metrics;
use crate::name::{Digest, RepoName, Tag};

/// How often a server prunes the history.
pub const INTERVAL: Duration = Duration::from_secs(60 * 60);

/// The most events that a pass deletes in one statement.
pub const BATCH: i64 = 10_000;

/// What an event tells of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A tag was pushed: it is new, or it names another manifest now, or
    /// the same one again.
    TagPush,
    /// A tag was deleted, alone or with the manifest it named.
    TagDelete,
    /// A manifest was deleted: by its digest, with another one that kept
    /// it, with its repository, or by retention.
    ManifestDelete,
    /// A repository was deleted by a request, which has come to its end.
    /// Garbage collection removes an empty one without an event.
    RepositoryDelete,
    /// A repository got a description, another one than it had, or none.
    RepositoryUpdate,
    /// A blob was taken out of a repository.
    BlobDelete,
    /// A namespace was created.
    NamespaceCreate,
    /// The visibility of a namespace changed.
    NamespaceUpdate,
    /// A namespace was deleted.
    NamespaceDelete,
    /// A principal was given permissions in a namespace, or other ones
    /// than it had there.
    GrantSet,
    /// A principal lost its permissions in a namespace.
    GrantDelete,
    /// A robot was created, or a user by its first sign-in.
    PrincipalCreate,
    /// A principal was disabled or enabled, or made a global admin or no
    /// longer one, or a user got another name.
    PrincipalUpdate,
    /// A principal was deleted.
    PrincipalDelete,
    /// A principal got a new access token.
    TokenCreate,
    /// An access token was deleted.
    TokenDelete,
    /// A namespace got retention rules, other ones than it had, or none.
    RetentionSet,
}

impl Kind {
    /// The kinds of the administrative changes, which the history keeps for
    /// [`Keep::changes`]. Every other kind is about content.
    pub const CHANGES: [Self; 12] = [
        Self::RepositoryUpdate,
        Self::NamespaceCreate,
        Self::NamespaceUpdate,
        Self::NamespaceDelete,
        Self::GrantSet,
        Self::GrantDelete,
        Self::PrincipalCreate,
        Self::PrincipalUpdate,
        Self::PrincipalDelete,
        Self::TokenCreate,
        Self::TokenDelete,
        Self::RetentionSet,
    ];

    /// The kind as the `events` table has it, such as `tag.push`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TagPush => "tag.push",
            Self::TagDelete => "tag.delete",
            Self::ManifestDelete => "manifest.delete",
            Self::RepositoryDelete => "repository.delete",
            Self::RepositoryUpdate => "repository.update",
            Self::BlobDelete => "blob.delete",
            Self::NamespaceCreate => "namespace.create",
            Self::NamespaceUpdate => "namespace.update",
            Self::NamespaceDelete => "namespace.delete",
            Self::GrantSet => "grant.set",
            Self::GrantDelete => "grant.delete",
            Self::PrincipalCreate => "principal.create",
            Self::PrincipalUpdate => "principal.update",
            Self::PrincipalDelete => "principal.delete",
            Self::TokenCreate => "token.create",
            Self::TokenDelete => "token.delete",
            Self::RetentionSet => "retention.set",
        }
    }

    /// The kinds as the `events` table has them.
    pub fn names(kinds: &[Self]) -> Vec<&'static str> {
        kinds.iter().map(|kind| kind.as_str()).collect()
    }
}

/// Appends an event about `digest` in repository `repo`: the manifest that
/// `tag` names or named, or the manifest or the blob that was deleted.
/// `actor` is the name of the principal who made the change, or nothing
/// for an anonymous client. Do it in the transaction that makes the
/// change, so that the history has what happened and nothing else.
pub async fn record(
    db: impl PgExecutor<'_>,
    actor: Option<&str>,
    kind: Kind,
    repo: &RepoName,
    tag: Option<&Tag>,
    digest: &Digest,
) -> sqlx::Result<()> {
    sqlx::query!(
        "INSERT INTO events (actor, kind, repo, tag, digest) VALUES ($1, $2, $3, $4, $5)",
        actor,
        kind.as_str(),
        repo.as_str(),
        tag.map(Tag::as_str),
        digest.as_str()
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Appends an event about repository `repo` itself, and not about a
/// manifest or a blob in it. `actor` is the name of the principal who made
/// the change, and `detail` a JSON object that says more about it. Do it in
/// the transaction that makes the change.
pub async fn record_repo(
    db: impl PgExecutor<'_>,
    actor: Option<&str>,
    kind: Kind,
    repo: &RepoName,
    detail: Value,
) -> sqlx::Result<()> {
    sqlx::query!(
        "INSERT INTO events (actor, kind, repo, detail) VALUES ($1, $2, $3, $4)",
        actor,
        kind.as_str(),
        repo.as_str(),
        detail
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Appends an event about an administrative change that concerns no
/// repository: one to a namespace, a grant, a principal, an access token or
/// the retention rules of a namespace. `actor` is the name of the principal
/// who made the change, `kind` one of [`Kind::CHANGES`], and `detail` a JSON
/// object that names what changed and how, such as
/// `{"namespace": "team/", "visibility": "public"}`. Do it in the
/// transaction that makes the change.
pub async fn record_change(
    db: impl PgExecutor<'_>,
    actor: &str,
    kind: Kind,
    detail: Value,
) -> sqlx::Result<()> {
    debug_assert!(
        Kind::CHANGES.contains(&kind),
        "{kind:?} is missing from the kinds of administrative changes"
    );
    sqlx::query!(
        "INSERT INTO events (actor, kind, detail) VALUES ($1, $2, $3)",
        actor,
        kind.as_str(),
        detail
    )
    .execute(db)
    .await?;
    Ok(())
}

/// How long the history keeps its events. It keeps an event for good where
/// there is no time for it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Keep {
    /// How long it keeps an event about content: a push, or a delete of a
    /// tag, a manifest, a blob or a repository.
    pub content: Option<Duration>,
    /// How long it keeps an administrative change: an event of one of the
    /// kinds in [`Kind::CHANGES`].
    pub changes: Option<Duration>,
}

impl Keep {
    /// Whether the history keeps every event for good, so that a pass
    /// has nothing to do.
    pub fn forever(&self) -> bool {
        self.content.is_none() && self.changes.is_none()
    }
}

/// What a pass deleted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pruned {
    /// The events about content.
    pub content: u64,
    /// The administrative changes.
    pub changes: u64,
}

/// Deletes the events that are older than `keep` keeps them, at most
/// [`BATCH`] of them in a transaction. It never deletes an event that is
/// younger. An event has the time its transaction began, and one may be
/// left for as long as that transaction took, until a later pass.
///
/// Passes can run at the same time, in this instance or in others: what
/// one has locked the others pass over.
pub async fn prune(db: &PgPool, keep: Keep) -> Result<Pruned> {
    let mut pruned = Pruned::default();
    if keep.forever() {
        return Ok(pruned);
    }
    let content = cut(db, keep.content).await;
    let content = content.context("finding the oldest event about content to keep")?;
    let changes = cut(db, keep.changes).await;
    let changes = changes.context("finding the oldest administrative change to keep")?;
    let seconds = |kept: Option<Duration>| kept.map(|kept| kept.as_secs_f64());
    let kinds = Kind::names(&Kind::CHANGES);
    let mut after = 0;
    loop {
        let batch = sqlx::query!(
            r#"WITH pruned AS (
                   DELETE FROM events
                   WHERE id IN (
                       SELECT id FROM events
                       WHERE id > $1
                         AND id < GREATEST($2::bigint, $3::bigint)
                         AND CASE WHEN kind = ANY($7)
                                  THEN id < $3 AND at < now() - make_interval(secs => $5)
                                  ELSE id < $2 AND at < now() - make_interval(secs => $4)
                             END
                       ORDER BY id
                       LIMIT $6
                       FOR UPDATE SKIP LOCKED
                   )
                   RETURNING id, kind = ANY($7) AS change
               )
               SELECT count(*) FILTER (WHERE NOT change) AS "content!",
                      count(*) FILTER (WHERE change) AS "changes!",
                      max(id) AS last
               FROM pruned"#,
            after,
            content,
            changes,
            seconds(keep.content),
            seconds(keep.changes),
            BATCH,
            &kinds as &[&str]
        )
        .fetch_one(db)
        .await
        .context("deleting old events")?;
        pruned.content += batch.content as u64;
        pruned.changes += batch.changes as u64;
        match batch.last {
            Some(last) if batch.content + batch.changes == BATCH => after = last,
            _ => break,
        }
    }
    if pruned != Pruned::default() {
        let Pruned { content, changes } = pruned;
        info!(content, changes, "pruned the history");
    }
    Ok(pruned)
}

/// The id of the oldest event that is younger than `kept`, or one past
/// the newest event when none is: no event before it is younger. Without
/// a time, it is 0, which no event comes before.
async fn cut(db: &PgPool, kept: Option<Duration>) -> sqlx::Result<i64> {
    let Some(kept) = kept else {
        return Ok(0);
    };
    sqlx::query_scalar!(
        r#"SELECT COALESCE(
               (SELECT id FROM events
                WHERE at >= now() - make_interval(secs => $1)
                ORDER BY id
                LIMIT 1),
               (SELECT max(id) + 1 FROM events),
               0
           ) AS "cut!""#,
        kept.as_secs_f64()
    )
    .fetch_one(db)
    .await
}

/// Prunes the history every `interval` as `keep` says, for as long as it
/// is polled. A pass that fails is logged, and the next one starts over. A
/// pass waits for a read-only database to take writes. `metrics` counts
/// the passes and the events they deleted.
pub async fn run(db: Db, metrics: Arc<Metrics>, keep: Keep, interval: Duration) {
    loop {
        sleep(interval).await;
        db::writable(&db, "history", db::RECHECK).await;
        match metrics.events.pass(prune(db.pool(), keep)).await {
            Ok(pruned) => metrics.events_deleted.add(pruned.content + pruned.changes),
            Err(err) => warn!(cause = format!("{err:#}"), "couldn't prune the history"),
        }
    }
}

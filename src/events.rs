//! The history of the registry: a row for each change that someone may
//! later ask about.

use serde_json::Value;
use sqlx::PgExecutor;

use crate::name::{Digest, RepoName, Tag};

/// What an event tells of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A tag was pushed: it is new, or it names another manifest now, or
    /// the same one again.
    TagPush,
    /// A tag was deleted, alone or with the manifest it named.
    TagDelete,
    /// A manifest was deleted by its digest.
    ManifestDelete,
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
    /// The kind as the `events` table has it, such as `tag.push`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TagPush => "tag.push",
            Self::TagDelete => "tag.delete",
            Self::ManifestDelete => "manifest.delete",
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

/// Appends an event about an administrative change: one to a namespace, a
/// grant, a principal, an access token or the retention rules of a
/// namespace. `actor` is the name of the principal who made the change,
/// and `detail` a JSON object that names what changed and how, such as
/// `{"namespace": "team/", "visibility": "public"}`. Do it in the
/// transaction that makes the change.
pub async fn record_change(
    db: impl PgExecutor<'_>,
    actor: &str,
    kind: Kind,
    detail: Value,
) -> sqlx::Result<()> {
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

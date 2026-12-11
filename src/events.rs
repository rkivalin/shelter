//! The history of the registry: a row for each change that someone may
//! later ask about.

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
}

impl Kind {
    /// The kind as the `events` table has it, such as `tag.push`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TagPush => "tag.push",
            Self::TagDelete => "tag.delete",
            Self::ManifestDelete => "manifest.delete",
            Self::BlobDelete => "blob.delete",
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

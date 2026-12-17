//! Manifests: the requests that push one, read one and delete one, and the
//! tags that name them.

use std::time::Duration;

use axum::body::{Body, HttpBody};
use axum::extract::Request;
use axum::http::header::{ACCEPT, CONTENT_LENGTH, CONTENT_TYPE, LOCATION};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use bytes::{Bytes, BytesMut};
use futures_util::TryStreamExt;
use serde::Deserialize;
use sqlx::PgPool;
use sqlx::error::ErrorKind;
use tokio::task::spawn_blocking;
use tokio::time::timeout;

use super::{Caller, Code, DOCKER_CONTENT_DIGEST, Error, no_namespace};
use crate::access::namespaces;
use crate::events::{self, Kind as Event};
use crate::hash::Hasher;
use crate::name::{Algorithm, Digest, Reference, RepoName, Tag};
use crate::server::AppState;

/// The most bytes a manifest has: 4 MiB, the size that the spec asks a
/// registry to take.
pub(super) const MAX_SIZE: usize = 4 * 1024 * 1024;

/// How long a push may send nothing of its manifest before it is given up.
const IDLE_LIMIT: Duration = Duration::from_secs(60);

/// The header that tells the client that pushed a manifest with a subject
/// that the registry lists the manifest among the referrers of that
/// subject. Without it, the client keeps such a list itself, under a tag.
const OCI_SUBJECT: HeaderName = HeaderName::from_static("oci-subject");

/// What a manifest lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
    /// The blobs of one image or artifact: a config and layers.
    Image,
    /// Other manifests.
    Index,
}

/// The media types of the manifests that shelter stores.
const MEDIA_TYPES: [(&str, Shape); 4] = [
    ("application/vnd.oci.image.manifest.v1+json", Shape::Image),
    ("application/vnd.oci.image.index.v1+json", Shape::Index),
    (
        "application/vnd.docker.distribution.manifest.v2+json",
        Shape::Image,
    ),
    (
        "application/vnd.docker.distribution.manifest.list.v2+json",
        Shape::Index,
    ),
];

/// The media types of the manifests that list other manifests: an OCI
/// image index and a Docker manifest list.
pub fn index_types() -> impl Iterator<Item = &'static str> {
    let indexes = MEDIA_TYPES
        .iter()
        .filter(|(_, shape)| *shape == Shape::Index);
    indexes.map(|&(media_type, _)| media_type)
}

/// The media types of the layers that clients fetch from the URLs in their
/// descriptors, and may not have pushed.
const FOREIGN_LAYERS: [&str; 4] = [
    "application/vnd.oci.image.layer.nondistributable.v1.tar",
    "application/vnd.oci.image.layer.nondistributable.v1.tar+gzip",
    "application/vnd.oci.image.layer.nondistributable.v1.tar+zstd",
    "application/vnd.docker.image.rootfs.foreign.diff.tar.gzip",
];

/// `PUT /v2/<name>/manifests/<reference>` stores the body as a manifest of
/// the repository, which it creates if it isn't there. By a tag, the tag
/// names the manifest from here on. By a digest, the body has to have that
/// digest, or the answer is `DIGEST_INVALID`.
///
/// The body is an OCI image manifest or index, or a Docker schema 2
/// manifest or manifest list, of at most 4 MiB. Its type is its
/// `mediaType`, which the `Content-Type` has to agree with, or the
/// `Content-Type` when it has none. The repository must have the config
/// and the layers of an image manifest and the manifests that an index
/// lists, or the answer is `MANIFEST_BLOB_UNKNOWN`. It needn't have a
/// layer that names URLs to fetch it from, nor the subject.
///
/// Pushing a manifest that is there already gives it back the references
/// that the deletion of a blob or of a listed manifest took from it.
pub async fn push(
    state: &AppState,
    caller: &Caller,
    name: &RepoName,
    reference: &Reference,
    request: Request,
) -> Result<Response, Error> {
    let content_type = request
        .headers()
        .get(CONTENT_TYPE)
        .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned());
    let raw = receive(request.into_body(), IDLE_LIMIT).await?;
    let algorithm = match reference {
        Reference::Digest(digest) => digest.algorithm(),
        Reference::Tag(_) => Algorithm::Sha256,
    };
    let read = spawn_blocking({
        let raw = raw.clone();
        move || {
            let mut hasher = Hasher::new(algorithm);
            hasher.update(&raw);
            (
                hasher.finish(),
                Manifest::parse(&raw, content_type.as_deref()),
            )
        }
    });
    let (digest, manifest) = read.await?;
    let tag = match reference {
        Reference::Digest(named) if *named != digest => {
            return Err(Error::new(
                Code::DigestInvalid,
                "the digest isn't that of the manifest",
            ));
        }
        Reference::Digest(_) => None,
        Reference::Tag(tag) => Some(tag),
    };
    let manifest = manifest?;
    let actor = caller.name();
    store(state.db.pool(), actor, name, tag, &digest, &manifest, &raw).await?;

    let location = format!("/v2/{}/manifests/{}", name.as_str(), digest.as_str());
    let mut headers = HeaderMap::new();
    headers.insert(LOCATION, HeaderValue::from_str(&location)?);
    headers.insert(
        DOCKER_CONTENT_DIGEST,
        HeaderValue::from_str(digest.as_str())?,
    );
    if let Some(subject) = &manifest.subject {
        headers.insert(OCI_SUBJECT, HeaderValue::from_str(subject.as_str())?);
    }
    Ok((StatusCode::CREATED, headers).into_response())
}

/// `GET /v2/<name>/manifests/<reference>` sends the manifest that the tag
/// names or that has the digest, as the bytes that were pushed, and `HEAD`
/// its headers alone.
///
/// A manifest is sent in the type it was pushed in or not at all: when the
/// `Accept` of the request doesn't take that type, the answer is
/// `MANIFEST_UNKNOWN`. A request without `Accept` takes any type.
pub async fn read(
    state: &AppState,
    name: &RepoName,
    reference: &Reference,
    request: Request,
) -> Result<Response, Error> {
    let with_body = request.method() != Method::HEAD;
    let stored = Stored::find(state.db.pool(), name, reference, with_body).await?;
    if !accepts(request.headers(), &stored.media_type) {
        let message = format!(
            "the manifest is of type {}, which the request doesn't accept",
            stored.media_type
        );
        return Err(Error::new(Code::ManifestUnknown, message));
    }
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_str(&stored.media_type)?);
    headers.insert(
        DOCKER_CONTENT_DIGEST,
        HeaderValue::from_str(&stored.digest)?,
    );
    headers.insert(CONTENT_LENGTH, HeaderValue::from(stored.size));
    Ok((headers, stored.raw.unwrap_or_default()).into_response())
}

/// `DELETE /v2/<name>/manifests/<reference>` by a tag deletes the tag and
/// leaves the manifest. By a digest it deletes the manifest and the tags
/// that name it. An index that lists the manifest stays, but from here on
/// it is missing it. The blobs of the manifest stay in the repository,
/// for garbage collection to remove.
pub async fn delete(
    state: &AppState,
    caller: &Caller,
    name: &RepoName,
    reference: &Reference,
) -> Result<Response, Error> {
    let actor = caller.name();
    let digest = match reference {
        Reference::Tag(tag) => untag(state.db.pool(), actor, name, tag).await?,
        Reference::Digest(digest) => {
            remove(state.db.pool(), actor, name, digest).await?;
            digest.as_str().to_owned()
        }
    };
    let headers = [(DOCKER_CONTENT_DIGEST, HeaderValue::from_str(&digest)?)];
    Ok((StatusCode::ACCEPTED, headers).into_response())
}

/// Reads the body of a push to its end. The error is `413` for more than
/// [`MAX_SIZE`] bytes, at once when the request says how many it brings,
/// and `408` for a client that sends nothing for as long as `patience`.
async fn receive(body: Body, patience: Duration) -> Result<Bytes, Error> {
    let too_large =
        || invalid("the manifest is larger than 4 MiB").with_status(StatusCode::PAYLOAD_TOO_LARGE);
    if body.size_hint().lower() > MAX_SIZE as u64 {
        return Err(too_large());
    }
    let mut body = body.into_data_stream();
    let mut raw = BytesMut::new();
    loop {
        let chunk = match timeout(patience, body.try_next()).await {
            Ok(Ok(Some(chunk))) => chunk,
            Ok(Ok(None)) => return Ok(raw.freeze()),
            Ok(Err(_)) => return Err(invalid("the request body ended early")),
            Err(_) => {
                return Err(invalid("the request body stopped arriving")
                    .with_status(StatusCode::REQUEST_TIMEOUT));
            }
        };
        if raw.len() + chunk.len() > MAX_SIZE {
            return Err(too_large());
        }
        raw.extend_from_slice(&chunk);
    }
}

/// What shelter reads of a manifest. It keeps the bytes as they came, so
/// whatever else they say is up to the client.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Document {
    schema_version: Option<u64>,
    media_type: Option<String>,
    artifact_type: Option<String>,
    config: Option<Descriptor>,
    layers: Option<Vec<Descriptor>>,
    manifests: Option<Vec<Descriptor>>,
    subject: Option<Descriptor>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Descriptor {
    media_type: Option<String>,
    digest: String,
    urls: Option<Vec<String>>,
}

impl Descriptor {
    fn digest(&self) -> Result<Digest, Error> {
        Digest::parse(&self.digest).ok_or_else(|| {
            invalid(
                "invalid digest in the manifest: \
                 expected sha256 or sha512 with the hash in lower-case hex",
            )
        })
    }

    /// Whether this is a layer that the repository needn't have.
    fn is_foreign(&self) -> bool {
        let has_urls = self.urls.as_ref().is_some_and(|urls| !urls.is_empty());
        let media_type = self.media_type.as_deref();
        has_urls && media_type.is_some_and(|media_type| FOREIGN_LAYERS.contains(&media_type))
    }
}

/// A manifest as the database knows it apart from its bytes: what it is
/// and what it refers to.
#[derive(Debug, PartialEq, Eq)]
struct Manifest {
    media_type: &'static str,
    /// The type that the manifest has as a referrer: its `artifactType`,
    /// or else the media type of the config of an image manifest.
    artifact_type: Option<String>,
    subject: Option<Digest>,
    /// The blobs that the repository must have.
    blobs: Vec<Digest>,
    /// The layers that the repository may have.
    foreign: Vec<Digest>,
    /// The manifests that an index lists.
    children: Vec<Digest>,
}

impl Manifest {
    /// Reads a manifest that was pushed with `content_type`. The error is
    /// `MANIFEST_INVALID` for anything but a manifest of a type in
    /// [`MEDIA_TYPES`] that has the shape of its type, and for an artifact
    /// type with a NUL character, which the database has no text for.
    fn parse(raw: &[u8], content_type: Option<&str>) -> Result<Self, Error> {
        let document: Document = serde_json::from_slice(raw)
            .map_err(|err| invalid(format!("the manifest can't be read: {err}")))?;
        if document.schema_version != Some(2) {
            return Err(invalid("the manifest isn't of schema version 2"));
        }
        let content_type = content_type.map(|content_type| {
            let essence = content_type.split(';').next().unwrap_or_default();
            essence.trim().to_ascii_lowercase()
        });
        let named = match (&document.media_type, &content_type) {
            (Some(media_type), Some(content_type)) if media_type != content_type => {
                return Err(invalid(
                    "the Content-Type isn't the mediaType of the manifest",
                ));
            }
            (Some(media_type), _) => media_type,
            (None, Some(content_type)) => content_type,
            (None, None) => {
                return Err(invalid(
                    "the manifest has no mediaType, and the request no Content-Type",
                ));
            }
        };
        let known = MEDIA_TYPES.iter().find(|(known, _)| known == named);
        let &(media_type, shape) = known.ok_or_else(|| {
            invalid(
                "unsupported manifest type: expected an OCI image manifest or index, \
                 or a Docker schema 2 manifest or manifest list",
            )
        })?;

        let mut manifest = Self {
            media_type,
            artifact_type: document.artifact_type.filter(|kind| !kind.is_empty()),
            subject: document
                .subject
                .as_ref()
                .map(Descriptor::digest)
                .transpose()?,
            blobs: Vec::new(),
            foreign: Vec::new(),
            children: Vec::new(),
        };
        match shape {
            Shape::Image => {
                if document.manifests.is_some() {
                    return Err(invalid("an image manifest lists no manifests"));
                }
                let config = document
                    .config
                    .ok_or_else(|| invalid("an image manifest has a config"))?;
                manifest.blobs.push(config.digest()?);
                for layer in document.layers.unwrap_or_default() {
                    let digest = layer.digest()?;
                    if layer.is_foreign() {
                        manifest.foreign.push(digest);
                    } else {
                        manifest.blobs.push(digest);
                    }
                }
                if manifest.artifact_type.is_none() {
                    manifest.artifact_type = config.media_type.filter(|kind| !kind.is_empty());
                }
            }
            Shape::Index => {
                if document.config.is_some() || document.layers.is_some() {
                    return Err(invalid("an index has no config and no layers"));
                }
                for child in document.manifests.unwrap_or_default() {
                    manifest.children.push(child.digest()?);
                }
            }
        }
        let artifact_type = manifest.artifact_type.as_deref();
        if artifact_type.is_some_and(|kind| kind.contains('\0')) {
            return Err(invalid("the artifact type has a NUL character"));
        }
        Ok(manifest)
    }
}

/// Records a manifest of repository `name` with what it refers to, and
/// `tag` as a name for it, as pushed by `actor`. Nothing is recorded if the repository is missing
/// something that the manifest needs: the error is `MANIFEST_BLOB_UNKNOWN`.
/// Nor is it if the repository is new and no namespace takes its name: the
/// error is `DENIED`.
async fn store(
    db: &PgPool,
    actor: Option<&str>,
    name: &RepoName,
    tag: Option<&Tag>,
    digest: &Digest,
    manifest: &Manifest,
    raw: &[u8],
) -> Result<(), Error> {
    let mut tx = db.begin().await?;
    // The update holds the row of the repository until the commit, so the
    // pushes of manifests to one repository take turns.
    let repo_id = loop {
        let repo_id = sqlx::query_scalar!(
            "UPDATE repos SET last_push_at = now() WHERE name = $1 RETURNING id",
            name.as_str()
        )
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(repo_id) = repo_id {
            break repo_id;
        }
        if !namespaces::create_repo(&mut tx, name).await? {
            return Err(no_namespace());
        }
    };
    sqlx::query!(
        "INSERT INTO manifests (repo_id, digest, media_type, artifact_type, subject, raw)
         VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (repo_id, digest) DO UPDATE
         SET media_type = EXCLUDED.media_type, pushed_at = now()",
        repo_id,
        digest.as_str(),
        manifest.media_type,
        manifest.artifact_type,
        manifest.subject.as_ref().map(Digest::as_str),
        raw
    )
    .execute(&mut *tx)
    .await?;

    if !(manifest.blobs.is_empty() && manifest.foreign.is_empty()) {
        let missing = sqlx::query_scalar!(
            r#"WITH required AS (
                   SELECT DISTINCT blob FROM UNNEST($3::text[]) AS named (blob)
               ), used AS (
                   SELECT blob FROM required
                   UNION SELECT blob FROM UNNEST($4::text[]) AS named (blob)
               ), recorded AS (
                   INSERT INTO manifest_blobs (repo_id, manifest, blob)
                   SELECT $1, $2, used.blob
                   FROM used
                   JOIN repo_blobs ON repo_blobs.repo_id = $1 AND repo_blobs.digest = used.blob
                   ON CONFLICT DO NOTHING
               )
               SELECT blob AS "blob!" FROM required
               WHERE NOT EXISTS (
                   SELECT FROM repo_blobs
                   WHERE repo_blobs.repo_id = $1 AND repo_blobs.digest = required.blob
               )
               ORDER BY blob"#,
            repo_id,
            digest.as_str(),
            &texts(&manifest.blobs),
            &texts(&manifest.foreign)
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(|err| deleted_meanwhile(err, "manifest_blobs_repo_id_blob_fkey"))?;
        if let Some(missing) = unknown_reference("blob", &missing) {
            return Err(missing);
        }
    }
    if !manifest.children.is_empty() {
        let missing = sqlx::query_scalar!(
            r#"WITH listed AS (
                   SELECT DISTINCT child FROM UNNEST($3::text[]) AS named (child)
               ), recorded AS (
                   INSERT INTO manifest_children (repo_id, parent, child)
                   SELECT $1, $2, listed.child
                   FROM listed
                   JOIN manifests ON manifests.repo_id = $1 AND manifests.digest = listed.child
                   ON CONFLICT DO NOTHING
               )
               SELECT child AS "child!" FROM listed
               WHERE NOT EXISTS (
                   SELECT FROM manifests
                   WHERE manifests.repo_id = $1 AND manifests.digest = listed.child
               )
               ORDER BY child"#,
            repo_id,
            digest.as_str(),
            &texts(&manifest.children)
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(|err| deleted_meanwhile(err, "manifest_children_repo_id_child_fkey"))?;
        if let Some(missing) = unknown_reference("manifest", &missing) {
            return Err(missing);
        }
    }

    if let Some(tag) = tag {
        sqlx::query!(
            "INSERT INTO tags (repo_id, name, manifest) VALUES ($1, $2, $3)
             ON CONFLICT (repo_id, name) DO UPDATE
             SET manifest = EXCLUDED.manifest, pushed_at = now()",
            repo_id,
            tag.as_str(),
            digest.as_str()
        )
        .execute(&mut *tx)
        .await?;
        events::record(&mut *tx, actor, Event::TagPush, name, Some(tag), digest).await?;
    }
    tx.commit().await?;
    Ok(())
}

fn texts(digests: &[Digest]) -> Vec<String> {
    let texts = digests.iter().map(|digest| digest.as_str().to_owned());
    texts.collect()
}

/// The error for a manifest that refers to things the repository doesn't
/// have, if `missing` names any.
fn unknown_reference(what: &str, missing: &[String]) -> Option<Error> {
    let (first, others) = missing.split_first()?;
    let more = match others.len() {
        0 => String::new(),
        others => format!(" and {others} more that the manifest refers to"),
    };
    let message = format!("the repository doesn't have {what} {first}{more}");
    Some(Error::new(Code::ManifestBlobUnknown, message))
}

/// The error for a push that failed with `err`. A reference that breaks
/// the foreign key `constraint` is one to a blob or a manifest that was
/// deleted after the push had found it.
fn deleted_meanwhile(err: sqlx::Error, constraint: &str) -> Error {
    match &err {
        sqlx::Error::Database(failure)
            if failure.kind() == ErrorKind::ForeignKeyViolation
                && failure.constraint() == Some(constraint) =>
        {
            Error::new(
                Code::ManifestBlobUnknown,
                "something the manifest refers to was deleted while it was pushed",
            )
        }
        _ => err.into(),
    }
}

/// A manifest as a response carries it.
struct Stored {
    digest: String,
    media_type: String,
    size: i64,
    /// The bytes, if they were asked for.
    raw: Option<Vec<u8>>,
}

impl Stored {
    /// Finds the manifest of repository `name` that `reference` names, with
    /// its bytes or without them. A manifest of another repository is as
    /// unknown as one that no repository has.
    async fn find(
        db: &PgPool,
        name: &RepoName,
        reference: &Reference,
        with_body: bool,
    ) -> Result<Self, Error> {
        let stored = match reference {
            Reference::Digest(digest) => {
                sqlx::query_as!(
                    Stored,
                    "SELECT manifests.digest, manifests.media_type, manifests.size,
                            CASE WHEN $3 THEN manifests.raw END AS raw
                     FROM manifests JOIN repos ON repos.id = manifests.repo_id
                     WHERE repos.name = $1 AND manifests.digest = $2",
                    name.as_str(),
                    digest.as_str(),
                    with_body
                )
                .fetch_optional(db)
                .await?
            }
            Reference::Tag(tag) => {
                sqlx::query_as!(
                    Stored,
                    "SELECT manifests.digest, manifests.media_type, manifests.size,
                            CASE WHEN $3 THEN manifests.raw END AS raw
                     FROM tags
                     JOIN repos ON repos.id = tags.repo_id
                     JOIN manifests
                         ON manifests.repo_id = tags.repo_id AND manifests.digest = tags.manifest
                     WHERE repos.name = $1 AND tags.name = $2",
                    name.as_str(),
                    tag.as_str(),
                    with_body
                )
                .fetch_optional(db)
                .await?
            }
        };
        stored.ok_or_else(|| match reference {
            Reference::Digest(_) => unknown_manifest(),
            Reference::Tag(_) => unknown_tag(),
        })
    }
}

/// Whether a request with these headers takes a manifest of `media_type`.
/// An `Accept` takes it by naming the type, by a range such as
/// `application/*` or by `*/*`, and refuses it with a weight of `q=0`. Of
/// several that apply, the most precise one decides.
fn accepts(headers: &HeaderMap, media_type: &str) -> bool {
    let mut ranges = headers
        .get_all(ACCEPT)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .filter(|range| !range.trim().is_empty())
        .peekable();
    if ranges.peek().is_none() {
        return true;
    }
    let top_level = media_type.split('/').next().unwrap_or_default();
    let verdicts = ranges.filter_map(|range| {
        let mut parts = range.split(';').map(str::trim);
        let named = parts.next()?;
        let precision = if named.eq_ignore_ascii_case(media_type) {
            2
        } else if named == "*/*" {
            0
        } else if named
            .strip_suffix("/*")
            .is_some_and(|top| top.eq_ignore_ascii_case(top_level))
        {
            1
        } else {
            return None;
        };
        let refused = parts.any(|parameter| {
            let weight = parameter.split_once('=').filter(|(name, _)| {
                let name = name.trim();
                name.eq_ignore_ascii_case("q")
            });
            weight.is_some_and(|(_, weight)| weight.trim().parse() == Ok(0.0))
        });
        Some((precision, !refused))
    });
    verdicts.max().is_some_and(|(_, taken)| taken)
}

/// Deletes `tag` of repository `name` for `actor` and returns the digest
/// of the manifest that it named.
async fn untag(
    db: &PgPool,
    actor: Option<&str>,
    name: &RepoName,
    tag: &Tag,
) -> Result<String, Error> {
    let manifest = sqlx::query_scalar!(
        r#"WITH removed AS (
               DELETE FROM tags USING repos
               WHERE repos.id = tags.repo_id AND repos.name = $1 AND tags.name = $2
               RETURNING tags.manifest
           ), recorded AS (
               INSERT INTO events (actor, kind, repo, tag, digest)
               SELECT $4, $3, $1, $2, manifest FROM removed
           )
           SELECT manifest AS "manifest!" FROM removed"#,
        name.as_str(),
        tag.as_str(),
        Event::TagDelete.as_str(),
        actor
    )
    .fetch_optional(db)
    .await?;
    manifest.ok_or_else(unknown_tag)
}

/// Deletes manifest `digest` of repository `name` for `actor`, with the
/// tags that name it and its place in the indexes that list it.
async fn remove(
    db: &PgPool,
    actor: Option<&str>,
    name: &RepoName,
    digest: &Digest,
) -> Result<(), Error> {
    let mut tx = db.begin().await?;
    // The lock settles the order with a push that refers to the manifest,
    // by a tag or from an index: either its reference is in before the
    // references are removed, or the push finds the manifest gone.
    let repo_id = sqlx::query_scalar!(
        "SELECT manifests.repo_id
         FROM manifests JOIN repos ON repos.id = manifests.repo_id
         WHERE repos.name = $1 AND manifests.digest = $2
         FOR UPDATE OF manifests",
        name.as_str(),
        digest.as_str()
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(unknown_manifest)?;
    sqlx::query!(
        "WITH removed AS (
             DELETE FROM tags WHERE repo_id = $1 AND manifest = $2 RETURNING name
         )
         INSERT INTO events (actor, kind, repo, tag, digest)
         SELECT $5, $3, $4, name, $2 FROM removed",
        repo_id,
        digest.as_str(),
        Event::TagDelete.as_str(),
        name.as_str(),
        actor
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "DELETE FROM manifest_children WHERE repo_id = $1 AND child = $2",
        repo_id,
        digest.as_str()
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "DELETE FROM manifests WHERE repo_id = $1 AND digest = $2",
        repo_id,
        digest.as_str()
    )
    .execute(&mut *tx)
    .await?;
    events::record(&mut *tx, actor, Event::ManifestDelete, name, None, digest).await?;
    tx.commit().await?;
    Ok(())
}

fn unknown_manifest() -> Error {
    Error::new(
        Code::ManifestUnknown,
        "the repository doesn't have the manifest",
    )
}

fn unknown_tag() -> Error {
    Error::new(Code::ManifestUnknown, "the repository has no such tag")
}

fn invalid(message: impl Into<String>) -> Error {
    Error::new(Code::ManifestInvalid, message)
}

#[cfg(test)]
mod tests {
    use std::io;

    use axum::http::header::HeaderName;
    use futures_util::{StreamExt, stream};
    use serde_json::{Value, json};

    use super::*;

    const OCI_MANIFEST: &str = "application/vnd.oci.image.manifest.v1+json";
    const OCI_INDEX: &str = "application/vnd.oci.image.index.v1+json";
    const DOCKER_MANIFEST: &str = "application/vnd.docker.distribution.manifest.v2+json";
    const DOCKER_LIST: &str = "application/vnd.docker.distribution.manifest.list.v2+json";
    const OCI_CONFIG: &str = "application/vnd.oci.image.config.v1+json";
    const OCI_LAYER: &str = "application/vnd.oci.image.layer.v1.tar+gzip";

    fn digest(n: u8) -> Digest {
        Digest::parse(&format!("sha256:{n:064x}")).unwrap()
    }

    fn descriptor(media_type: &str, n: u8) -> Value {
        json!({"mediaType": media_type, "digest": digest(n).as_str(), "size": 1})
    }

    fn image() -> Value {
        json!({
            "schemaVersion": 2,
            "mediaType": OCI_MANIFEST,
            "config": descriptor(OCI_CONFIG, 1),
            "layers": [descriptor(OCI_LAYER, 2), descriptor(OCI_LAYER, 3)],
        })
    }

    fn index() -> Value {
        json!({
            "schemaVersion": 2,
            "mediaType": OCI_INDEX,
            "manifests": [descriptor(OCI_MANIFEST, 1), descriptor(OCI_INDEX, 2)],
        })
    }

    /// `document` with `value` in place of whatever it has at `key`.
    fn with(mut document: Value, key: &str, value: Value) -> Value {
        document[key] = value;
        document
    }

    fn without(mut document: Value, key: &str) -> Value {
        document.as_object_mut().unwrap().remove(key);
        document
    }

    fn parse(document: &Value, content_type: Option<&str>) -> Result<Manifest, Error> {
        Manifest::parse(document.to_string().as_bytes(), content_type)
    }

    #[track_caller]
    fn assert_invalid(document: &Value, content_type: Option<&str>) {
        let error = parse(document, content_type).unwrap_err();
        assert_eq!(
            (error.status(), error.code()),
            (StatusCode::BAD_REQUEST, Code::ManifestInvalid),
            "{document}"
        );
    }

    #[test]
    fn reads_what_an_image_manifest_refers_to() {
        let document = with(image(), "annotations", json!({"org.example.key": "value"}));
        let document = with(document, "org.example.field", json!([1, 2, 3]));
        assert_eq!(
            parse(&document, Some(OCI_MANIFEST)).unwrap(),
            Manifest {
                media_type: OCI_MANIFEST,
                artifact_type: Some(OCI_CONFIG.to_owned()),
                subject: None,
                blobs: vec![digest(1), digest(2), digest(3)],
                foreign: vec![],
                children: vec![],
            }
        );

        let docker = with(image(), "mediaType", json!(DOCKER_MANIFEST));
        let manifest = parse(&docker, Some(DOCKER_MANIFEST)).unwrap();
        assert_eq!(manifest.media_type, DOCKER_MANIFEST);
        assert_eq!(manifest.blobs, [digest(1), digest(2), digest(3)]);

        for layers in [json!([]), json!(null)] {
            let manifest = parse(&with(image(), "layers", layers), None).unwrap();
            assert_eq!(manifest.blobs, [digest(1)]);
        }
        let manifest = parse(&without(image(), "layers"), None).unwrap();
        assert_eq!(manifest.blobs, [digest(1)]);
    }

    #[test]
    fn reads_what_an_index_lists() {
        assert_eq!(
            parse(&index(), Some(OCI_INDEX)).unwrap(),
            Manifest {
                media_type: OCI_INDEX,
                artifact_type: None,
                subject: None,
                blobs: vec![],
                foreign: vec![],
                children: vec![digest(1), digest(2)],
            }
        );

        let docker = with(index(), "mediaType", json!(DOCKER_LIST));
        let manifest = parse(&docker, Some(DOCKER_LIST)).unwrap();
        assert_eq!(manifest.media_type, DOCKER_LIST);
        assert_eq!(manifest.children, [digest(1), digest(2)]);

        for manifests in [json!([]), json!(null)] {
            let manifest = parse(&with(index(), "manifests", manifests), None).unwrap();
            assert!(manifest.children.is_empty());
        }
        assert!(parse(&without(index(), "manifests"), None).is_ok());
    }

    #[test]
    fn takes_the_type_of_a_manifest_from_the_manifest_or_from_the_request() {
        for content_type in [
            None,
            Some(OCI_MANIFEST),
            Some("application/vnd.oci.image.manifest.v1+json; charset=utf-8"),
            Some("Application/VND.OCI.image.manifest.v1+JSON"),
        ] {
            let manifest = parse(&image(), content_type).unwrap();
            assert_eq!(manifest.media_type, OCI_MANIFEST, "{content_type:?}");
        }

        let untyped = without(image(), "mediaType");
        for media_type in [OCI_MANIFEST, DOCKER_MANIFEST] {
            let manifest = parse(&untyped, Some(media_type)).unwrap();
            assert_eq!(manifest.media_type, media_type);
        }
        let untyped = without(index(), "mediaType");
        assert_eq!(
            parse(&untyped, Some(OCI_INDEX)).unwrap().media_type,
            OCI_INDEX
        );
    }

    #[test]
    fn refuses_a_manifest_whose_type_is_unclear_or_not_one_it_stores() {
        assert_invalid(&image(), Some(DOCKER_MANIFEST));
        assert_invalid(&image(), Some("application/json"));
        assert_invalid(&image(), Some(""));
        assert_invalid(&without(image(), "mediaType"), None);
        assert_invalid(&with(image(), "mediaType", json!(7)), Some(OCI_MANIFEST));

        let upper_case = OCI_MANIFEST.to_uppercase();
        assert_invalid(&with(image(), "mediaType", json!(upper_case)), None);
        for media_type in [
            "application/vnd.docker.distribution.manifest.v1+json",
            "application/vnd.docker.distribution.manifest.v1+prettyjws",
            "application/vnd.oci.artifact.manifest.v1+json",
            "application/json",
            "",
        ] {
            let typed = with(image(), "mediaType", json!(media_type));
            assert_invalid(&typed, Some(media_type));
            assert_invalid(&typed, None);
            assert_invalid(&without(image(), "mediaType"), Some(media_type));
        }
    }

    #[test]
    fn refuses_a_manifest_that_does_not_have_the_shape_of_its_type() {
        assert_invalid(&with(image(), "manifests", json!([])), None);
        assert_invalid(&with(image(), "mediaType", json!(OCI_INDEX)), None);
        assert_invalid(&without(image(), "config"), None);
        assert_invalid(&with(image(), "config", json!(null)), None);
        assert_invalid(&with(index(), "layers", json!([])), None);
        assert_invalid(&with(index(), "config", descriptor(OCI_CONFIG, 1)), None);
        assert_invalid(&with(index(), "mediaType", json!(OCI_MANIFEST)), None);
        assert_invalid(&without(index(), "mediaType"), Some(DOCKER_MANIFEST));

        for version in [json!(1), json!("2"), json!(2.5), json!(null)] {
            assert_invalid(&with(image(), "schemaVersion", version), None);
        }
        assert_invalid(&without(image(), "schemaVersion"), None);
    }

    #[test]
    fn refuses_what_is_not_a_manifest() {
        for raw in [
            &b""[..],
            b"manifest",
            b"[]",
            b"null",
            b"{\"schemaVersion\": 2",
            b"\xff\xfe",
        ] {
            let error = Manifest::parse(raw, Some(OCI_MANIFEST)).unwrap_err();
            assert_eq!(error.code(), Code::ManifestInvalid, "{raw:?}");
        }

        let twice = image().to_string().replacen(
            "\"config\":",
            "\"config\":{\"digest\":\"sha256:00\"},\"config\":",
            1,
        );
        let error = Manifest::parse(twice.as_bytes(), None).unwrap_err();
        assert_eq!(error.code(), Code::ManifestInvalid);
    }

    #[test]
    fn refuses_a_descriptor_without_a_digest_it_can_store() {
        let sha384 = format!("sha384:{}", "0".repeat(96));
        let upper_case = digest(10).as_str().to_uppercase();
        for invalid in [json!("sha256:0123"), json!(sha384), json!(upper_case)] {
            let mut bad = descriptor(OCI_LAYER, 1);
            bad["digest"] = invalid;
            assert_invalid(&with(image(), "config", bad.clone()), None);
            assert_invalid(&with(image(), "layers", json!([bad])), None);
            assert_invalid(&with(index(), "manifests", json!([bad])), None);
            assert_invalid(&with(image(), "subject", bad.clone()), None);
            assert_invalid(&with(index(), "subject", bad.clone()), None);
        }
        let missing = json!({"mediaType": OCI_LAYER, "size": 1});
        assert_invalid(&with(image(), "layers", json!([missing])), None);
    }

    #[test]
    fn leaves_a_layer_that_names_urls_to_the_client() {
        let foreign =
            |media_type: &str, n: u8, urls: Value| with(descriptor(media_type, n), "urls", urls);
        let urls = || json!(["https://layers.example.com/layer"]);
        let layers = json!([
            foreign(FOREIGN_LAYERS[0], 2, urls()),
            foreign(FOREIGN_LAYERS[1], 3, urls()),
            foreign(FOREIGN_LAYERS[2], 4, urls()),
            foreign(FOREIGN_LAYERS[3], 5, urls()),
            foreign(FOREIGN_LAYERS[1], 6, json!([])),
            descriptor(FOREIGN_LAYERS[1], 7),
            foreign(OCI_LAYER, 8, urls()),
            descriptor(OCI_LAYER, 9),
        ]);
        let manifest = parse(&with(image(), "layers", layers), None).unwrap();
        assert_eq!(
            manifest.foreign,
            [digest(2), digest(3), digest(4), digest(5)]
        );
        assert_eq!(
            manifest.blobs,
            [digest(1), digest(6), digest(7), digest(8), digest(9)]
        );
    }

    #[test]
    fn reads_the_subject_and_the_artifact_type() {
        let artifact = "application/vnd.example.artifact";
        let subject = descriptor(OCI_MANIFEST, 9);

        let referrer = with(image(), "subject", subject.clone());
        let manifest = parse(&referrer, None).unwrap();
        assert_eq!(manifest.subject, Some(digest(9)));
        assert_eq!(manifest.artifact_type.as_deref(), Some(OCI_CONFIG));
        assert_eq!(manifest.blobs, [digest(1), digest(2), digest(3)]);

        let typed = with(referrer.clone(), "artifactType", json!(artifact));
        let manifest = parse(&typed, None).unwrap();
        assert_eq!(manifest.artifact_type.as_deref(), Some(artifact));

        let untyped = with(referrer, "artifactType", json!(""));
        let manifest = parse(&untyped, None).unwrap();
        assert_eq!(manifest.artifact_type.as_deref(), Some(OCI_CONFIG));

        let referrer = with(index(), "subject", subject);
        let manifest = parse(&referrer, None).unwrap();
        assert_eq!(manifest.subject, Some(digest(9)));
        assert_eq!(manifest.artifact_type, None);
        assert_eq!(manifest.children, [digest(1), digest(2)]);

        let typed = with(referrer, "artifactType", json!(artifact));
        let manifest = parse(&typed, None).unwrap();
        assert_eq!(manifest.artifact_type.as_deref(), Some(artifact));
    }

    #[test]
    fn refuses_an_artifact_type_that_it_cannot_store() {
        let unstorable = "application/vnd.example\0artifact";
        assert_invalid(&with(image(), "artifactType", json!(unstorable)), None);
        assert_invalid(&with(index(), "artifactType", json!(unstorable)), None);
        let config = descriptor(unstorable, 1);
        assert_invalid(&with(image(), "config", config.clone()), None);

        let typed = with(image(), "artifactType", json!("application/vnd.example"));
        let manifest = parse(&with(typed, "config", config), None).unwrap();
        assert_eq!(
            manifest.artifact_type.as_deref(),
            Some("application/vnd.example")
        );
    }

    fn headers(accept: &[&str]) -> HeaderMap {
        let accept = accept.iter().map(|value| {
            let name = HeaderName::from_static("accept");
            (name, HeaderValue::from_str(value).unwrap())
        });
        accept.collect()
    }

    #[test]
    fn serves_a_type_that_the_request_accepts() {
        for accept in [
            &[][..],
            &[""],
            &[OCI_MANIFEST],
            &["Application/VND.OCI.Image.Manifest.v1+json"],
            &[" application/vnd.oci.image.manifest.v1+json ; q=0.5"],
            &["application/vnd.docker.distribution.manifest.v2+json, \
                 application/vnd.oci.image.manifest.v1+json"],
            &[DOCKER_MANIFEST, OCI_INDEX, OCI_MANIFEST],
            &["*/*"],
            &["application/*"],
            &["text/html, */*;q=0.1"],
            &["application/json", "*/*"],
            &["*/*;q=0, application/*"],
            &["application/*;q=0", OCI_MANIFEST],
            &["application/vnd.oci.image.manifest.v1+json;q=0.0, \
               application/vnd.oci.image.manifest.v1+json"],
        ] {
            assert!(accepts(&headers(accept), OCI_MANIFEST), "{accept:?}");
        }
    }

    #[test]
    fn does_not_serve_a_type_that_the_request_does_not_accept() {
        for accept in [
            &[OCI_INDEX][..],
            &[DOCKER_MANIFEST, DOCKER_LIST, OCI_INDEX],
            &["application/json"],
            &["application/vnd.oci.image.manifest.v1"],
            &["text/*"],
            &["*"],
            &["*/*;q=0"],
            &["*/*; Q=0.000"],
            &["*/*, application/vnd.oci.image.manifest.v1+json;q=0"],
            &["application/*;q=0", "*/*"],
            &["application/vnd.oci.image.manifest.v1+json;q=0, application/*"],
        ] {
            assert!(!accepts(&headers(accept), OCI_MANIFEST), "{accept:?}");
        }
    }

    fn pieces(sizes: &[usize]) -> Body {
        let pieces: Vec<io::Result<Bytes>> = sizes
            .iter()
            .map(|&size| Ok(Bytes::from(vec![b' '; size])))
            .collect();
        Body::from_stream(stream::iter(pieces))
    }

    #[tokio::test]
    async fn takes_a_manifest_of_up_to_the_largest_size() {
        let whole = receive(Body::from(vec![b' '; MAX_SIZE]), IDLE_LIMIT).await;
        assert_eq!(whole.unwrap().len(), MAX_SIZE);
        let streamed = receive(pieces(&[MAX_SIZE - 1000, 1000]), IDLE_LIMIT).await;
        assert_eq!(streamed.unwrap().len(), MAX_SIZE);
        let empty = receive(Body::empty(), IDLE_LIMIT).await;
        assert!(empty.unwrap().is_empty());

        for body in [
            Body::from(vec![b' '; MAX_SIZE + 1]),
            pieces(&[MAX_SIZE - 1000, 1001]),
            pieces(&[MAX_SIZE + 1]),
        ] {
            let error = receive(body, IDLE_LIMIT).await.unwrap_err();
            assert_eq!(
                (error.status(), error.code()),
                (StatusCode::PAYLOAD_TOO_LARGE, Code::ManifestInvalid)
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn gives_up_a_manifest_that_stops_arriving_or_breaks_off() {
        let sent = stream::iter([Ok::<_, io::Error>(Bytes::from_static(b"{"))]);
        let stalled = Body::from_stream(sent.chain(stream::pending()));
        let error = receive(stalled, IDLE_LIMIT).await.unwrap_err();
        assert_eq!(
            (error.status(), error.code()),
            (StatusCode::REQUEST_TIMEOUT, Code::ManifestInvalid)
        );

        let cut_off = stream::iter([Ok(Bytes::from_static(b"{")), Err(io::Error::other("reset"))]);
        let error = receive(Body::from_stream(cut_off), IDLE_LIMIT)
            .await
            .unwrap_err();
        assert_eq!(
            (error.status(), error.code()),
            (StatusCode::BAD_REQUEST, Code::ManifestInvalid)
        );
    }
}

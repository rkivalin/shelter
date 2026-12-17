//! Upload sessions: the rows that say what an upload has taken so far, and
//! the objects that hold it.

use std::time::Duration;

use anyhow::{Context, anyhow};
use axum::body::{Body, BodyDataStream};
use axum::http::StatusCode;
use bytes::{Bytes, BytesMut};
use futures_util::{StreamExt, TryStreamExt};
use sqlx::{PgConnection, PgPool};
use tokio::task::spawn_blocking;
use tokio::time::timeout;
use tracing::warn;
use uuid::Uuid;

use super::claim::unknown;
use crate::api::{Code, Error, create_repo};
use crate::deletions;
use crate::hash::Hasher;
use crate::name::{Algorithm, Digest, RepoName};
use crate::server::AppState;
use crate::storage::{Key, MAX_PARTS, MIN_PART_SIZE, Part, Store};

/// How long a request may send nothing of its body before it is given up.
const IDLE_LIMIT: Duration = Duration::from_secs(60);

/// An upload in progress, as its row in `uploads` has it. Every byte it
/// counts is in the object store: in the parts of a multipart upload, and
/// after them in the rest object, which holds what is too little for a part.
/// So the request that goes on with a session needs nothing but the row,
/// and any instance can serve it.
///
/// A request claims a session before it reads it, but a claim can run out
/// under a request that is still at work. So each change to the row is made
/// only if the row still has the size the request found, and of two
/// requests the one that comes second is refused with `409`.
pub struct Session {
    id: Uuid,
    repo_id: i64,
    size: u64,
    hasher: Hasher,
    multipart: Option<Multipart>,
    parts: u32,
    rest: Option<Key>,
}

/// The multipart upload that a session keeps its parts in.
#[derive(Clone)]
struct Multipart {
    key: Key,
    id: String,
}

/// The bytes of a request that no object holds yet. When the session has a
/// rest object, they come after its bytes, the first `stored` ones here.
#[derive(Default)]
struct Tail {
    data: BytesMut,
    stored: usize,
}

impl Tail {
    /// The number of bytes the request brought.
    fn added(&self) -> usize {
        self.data.len() - self.stored
    }
}

impl Session {
    /// Opens a session in repository `name`, which it creates if the
    /// registry doesn't have it and a namespace takes the name: without
    /// one, the error is `DENIED`. The blob will be hashed with
    /// `algorithm`. Nothing is written to the object store yet.
    pub async fn open(db: &PgPool, name: &RepoName, algorithm: Algorithm) -> Result<Uuid, Error> {
        let state = Hasher::new(algorithm).state();
        loop {
            let id = sqlx::query_scalar!(
                "INSERT INTO uploads (repo_id, algorithm, hash_state)
                 SELECT id, $2, $3 FROM repos WHERE name = $1
                 -- The lock waits for garbage collection to be done with
                 -- the repository, which is not there if it was removed.
                 FOR KEY SHARE
                 RETURNING id",
                name.as_str(),
                algorithm.as_str(),
                state
            )
            .fetch_optional(db)
            .await?;
            if let Some(id) = id {
                return Ok(id);
            }
            create_repo(db, name).await?;
        }
    }

    /// Finds session `id` of repository `name`. Without one, the error is
    /// `BLOB_UPLOAD_UNKNOWN`.
    pub async fn find(db: &PgPool, name: &RepoName, id: Uuid) -> Result<Self, Error> {
        Self::read(db, id, Some(name)).await?.ok_or_else(unknown)
    }

    /// Finds session `id`, whatever repository has it.
    pub async fn get(db: &PgPool, id: Uuid) -> anyhow::Result<Option<Self>> {
        Self::read(db, id, None).await
    }

    async fn read(db: &PgPool, id: Uuid, name: Option<&RepoName>) -> anyhow::Result<Option<Self>> {
        let row = sqlx::query!(
            r#"SELECT uploads.repo_id, uploads.algorithm, uploads.size, uploads.hash_state,
                      uploads.multipart_key, uploads.multipart_id, uploads.rest_key,
                      (SELECT count(*) FROM upload_parts WHERE upload_id = uploads.id) AS "parts!"
               FROM uploads JOIN repos ON repos.id = uploads.repo_id
               WHERE uploads.id = $1 AND ($2::text IS NULL OR repos.name = $2)"#,
            id,
            name.map(RepoName::as_str)
        )
        .fetch_optional(db)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };

        let algorithm = Algorithm::parse(&row.algorithm)
            .with_context(|| format!("upload {id} has the unknown algorithm {}", row.algorithm))?;
        let hasher = Hasher::restore(algorithm, &row.hash_state)
            .with_context(|| format!("reading the hasher state of upload {id}"))?;
        let multipart = match (row.multipart_key, row.multipart_id) {
            (Some(key), Some(id)) => Some(Multipart {
                key: parse_key(&key)?,
                id,
            }),
            _ => None,
        };
        Ok(Some(Self {
            id,
            repo_id: row.repo_id,
            size: u64::try_from(row.size)?,
            hasher,
            multipart,
            parts: u32::try_from(row.parts)?,
            rest: row.rest_key.as_deref().map(parse_key).transpose()?,
        }))
    }

    /// The id of the session, as a client names it.
    pub fn id(&self) -> Uuid {
        self.id
    }

    /// The number of bytes the session has taken: the offset at which the
    /// next chunk starts.
    pub fn size(&self) -> u64 {
        self.size
    }

    /// The algorithm the session hashes its bytes with.
    pub fn algorithm(&self) -> Algorithm {
        self.hasher.algorithm()
    }

    /// Takes the bytes of `body` after those the session has. When this
    /// returns, they are in the object store and the row counts them. After
    /// a failure the row counts those that got there, which may be none.
    pub async fn append(&mut self, state: &AppState, body: Body) -> Result<(), Error> {
        let tail = self.receive(state, body).await?;
        if tail.added() == 0 {
            return Ok(());
        }
        let data = tail.data.freeze();
        if data.len() as u64 >= MIN_PART_SIZE {
            self.add_part(state, data, tail.stored).await
        } else {
            self.replace_rest(state, data, tail.stored).await
        }
    }

    /// Takes the bytes of `body` as the last of the blob, and ends the
    /// session. If the blob has `digest`, the repository has the blob from
    /// here on. If not, the error is `DIGEST_INVALID` and what the session
    /// stored is discarded. After any other failure the session is still
    /// there.
    ///
    /// A session with no bytes yet hashes them with the algorithm of
    /// `digest`. One that has hashed its bytes with the other algorithm
    /// can't tell before the object is made: it reads the object back and
    /// hashes it again.
    pub async fn close(
        mut self,
        state: &AppState,
        body: Body,
        digest: &Digest,
    ) -> Result<(), Error> {
        if self.size == 0 && self.algorithm() != digest.algorithm() {
            self.hasher = Hasher::new(digest.algorithm());
        }
        let tail = self.receive(state, body).await?;
        let added = tail.added();
        let size = self.size + added as u64;
        let data = tail.data.freeze();
        let hashed = self.algorithm() == digest.algorithm();
        if hashed {
            let hasher = hash(self.hasher.clone(), data.slice(tail.stored..)).await?;
            if hasher.finish() != *digest {
                self.discard(state.db.pool(), &state.store).await?;
                return Err(mismatch());
            }
        }

        let key = match (&self.multipart, &self.rest) {
            (Some(multipart), rest) => {
                let last = match rest {
                    Some(rest) if added == 0 => fetch(&state.store, rest).await?.freeze(),
                    _ => data,
                };
                let mut parts = self.recorded_parts(state.db.pool()).await?;
                if !last.is_empty() {
                    let number = self.next_part(state)?;
                    let part = state
                        .store
                        .put_part(&multipart.key, &multipart.id, number, last)
                        .await?;
                    parts.push(part);
                }
                state
                    .store
                    .complete_multipart(&multipart.key, &multipart.id, &parts)
                    .await?;
                multipart.key.clone()
            }
            (None, Some(rest)) if added == 0 => rest.clone(),
            (None, _) => {
                let key = Key::random();
                state.store.put(&key, data).await?;
                key
            }
        };
        let made_here = self.rest.as_ref() != Some(&key);
        let spare_rest = self.rest.as_ref().filter(|_| made_here);
        let matches = hashed || state.store.digest(&key, digest.algorithm()).await? == *digest;

        let mut tx = state.db.pool().begin().await?;
        let ended = sqlx::query!(
            "DELETE FROM uploads WHERE id = $1 AND size = $2",
            self.id,
            self.size as i64
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if ended == 0 {
            if made_here {
                deletions::enqueue(&mut *tx, &key).await?;
                tx.commit().await?;
            }
            return Err(changed());
        }
        if !matches {
            deletions::enqueue(&mut *tx, &key).await?;
            if let Some(rest) = spare_rest {
                deletions::enqueue(&mut *tx, rest).await?;
            }
            tx.commit().await?;
            return Err(mismatch());
        }
        let inserted = sqlx::query!(
            "INSERT INTO blobs (digest, size, storage_key) VALUES ($1, $2, $3)
             -- Nothing is updated: this locks the row of a blob that is
             -- already there, so that it stays until the link below is in.
             ON CONFLICT (digest) DO UPDATE SET size = blobs.size WHERE false",
            digest.as_str(),
            size as i64,
            key.as_str()
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if inserted == 0 {
            deletions::enqueue(&mut *tx, &key).await?;
        }
        sqlx::query!(
            "INSERT INTO repo_blobs (repo_id, digest) VALUES ($1, $2)
             ON CONFLICT (repo_id, digest) DO UPDATE SET orphaned_at = NULL
             WHERE repo_blobs.orphaned_at IS NOT NULL",
            self.repo_id,
            digest.as_str()
        )
        .execute(&mut *tx)
        .await?;
        if let Some(rest) = spare_rest {
            deletions::enqueue(&mut *tx, rest).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Ends the session without a blob: aborts its multipart upload, queues
    /// its rest object for deletion and deletes its rows. A session that
    /// the store didn't abort the upload of is still there.
    pub async fn discard(self, db: &PgPool, store: &Store) -> anyhow::Result<()> {
        if let Some(multipart) = &self.multipart {
            store.abort_multipart(&multipart.key, &multipart.id).await?;
        }
        let mut tx = db.begin().await?;
        sqlx::query!("DELETE FROM uploads WHERE id = $1", self.id)
            .execute(&mut *tx)
            .await?;
        if let Some(rest) = &self.rest {
            deletions::enqueue(&mut *tx, rest).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Reads `body` to its end. Whenever there are `part_size` bytes and
    /// enough after them for a part of their own, the first `part_size`
    /// become a part. Returns the bytes that are left.
    async fn receive(&mut self, state: &AppState, body: Body) -> Result<Tail, Error> {
        let part_size = state.part_size as usize;
        let mut body = body.into_data_stream();
        let mut started = None;
        while let Some(chunk) = next_chunk(&mut body, IDLE_LIMIT).await? {
            if chunk.is_empty() {
                continue;
            }
            state.metrics.blob_bytes_received.add(chunk.len() as u64);
            let tail = match &mut started {
                Some(tail) => tail,
                None => started.insert(self.start_tail(&state.store).await?),
            };
            tail.data.extend_from_slice(&chunk);
            while tail.data.len() >= part_size + MIN_PART_SIZE as usize {
                let part = tail.data.split_to(part_size).freeze();
                self.add_part(state, part, tail.stored).await?;
                tail.stored = 0;
            }
        }
        Ok(started.unwrap_or_default())
    }

    /// What the bytes of a request are added to: the bytes of the rest
    /// object, if there is one.
    async fn start_tail(&self, store: &Store) -> Result<Tail, Error> {
        let data = match &self.rest {
            Some(rest) => fetch(store, rest).await?,
            None => BytesMut::new(),
        };
        Ok(Tail {
            stored: data.len(),
            data,
        })
    }

    /// Uploads `data` as the next part and counts it in the row. The rest
    /// object, whose bytes are the first `stored` of `data`, is no longer
    /// needed after that.
    async fn add_part(
        &mut self,
        state: &AppState,
        data: Bytes,
        stored: usize,
    ) -> Result<(), Error> {
        let number = self.next_part(state)?;
        let size = self.size + (data.len() - stored) as u64;
        let hasher = hash(self.hasher.clone(), data.slice(stored..)).await?;
        let multipart = match &self.multipart {
            Some(multipart) => multipart.clone(),
            None => self.start_multipart(state).await?,
        };
        let part = state
            .store
            .put_part(&multipart.key, &multipart.id, number, data)
            .await?;

        let mut tx = state.db.pool().begin().await?;
        if !self.advance(&mut tx, size, &hasher, None).await? {
            return Err(changed());
        }
        sqlx::query!(
            "INSERT INTO upload_parts (upload_id, number, part_id, size) VALUES ($1, $2, $3, $4)",
            self.id,
            part.number as i32,
            part.id,
            part.size as i64
        )
        .execute(&mut *tx)
        .await?;
        if let Some(rest) = &self.rest {
            deletions::enqueue(&mut *tx, rest).await?;
        }
        tx.commit().await?;

        self.size = size;
        self.hasher = hasher;
        self.parts = number;
        self.rest = None;
        Ok(())
    }

    /// Writes `data` as the new rest object and counts it in the row. Its
    /// first `stored` bytes are those of the rest object before it.
    async fn replace_rest(
        &mut self,
        state: &AppState,
        data: Bytes,
        stored: usize,
    ) -> Result<(), Error> {
        let size = self.size + (data.len() - stored) as u64;
        let hasher = hash(self.hasher.clone(), data.slice(stored..)).await?;
        let key = Key::random();
        state.store.put(&key, data).await?;

        let mut tx = state.db.pool().begin().await?;
        let advanced = self.advance(&mut tx, size, &hasher, Some(&key)).await?;
        let spare = if advanced {
            self.rest.as_ref()
        } else {
            Some(&key)
        };
        if let Some(spare) = spare {
            deletions::enqueue(&mut *tx, spare).await?;
        }
        tx.commit().await?;
        if !advanced {
            return Err(changed());
        }

        self.size = size;
        self.hasher = hasher;
        self.rest = Some(key);
        Ok(())
    }

    /// Starts the multipart upload of the session and notes it in the row.
    async fn start_multipart(&mut self, state: &AppState) -> Result<Multipart, Error> {
        let key = Key::random();
        let id = state.store.create_multipart(&key).await?;
        let noted = sqlx::query!(
            "UPDATE uploads SET multipart_key = $3, multipart_id = $4, updated_at = now()
             WHERE id = $1 AND size = $2 AND multipart_key IS NULL",
            self.id,
            self.size as i64,
            key.as_str(),
            id
        )
        .execute(state.db.pool())
        .await;
        if !matches!(&noted, Ok(done) if done.rows_affected() == 1) {
            if let Err(err) = state.store.abort_multipart(&key, &id).await {
                warn!(
                    cause = format!("{err:#}"),
                    "couldn't abort a multipart upload that no session has"
                );
            }
            noted?;
            return Err(changed());
        }
        let multipart = Multipart { key, id };
        self.multipart = Some(multipart.clone());
        Ok(multipart)
    }

    /// Sets what the row says the session has taken, unless another request
    /// has changed the row. Returns whether it did.
    async fn advance(
        &self,
        tx: &mut PgConnection,
        size: u64,
        hasher: &Hasher,
        rest: Option<&Key>,
    ) -> sqlx::Result<bool> {
        let updated = sqlx::query!(
            "UPDATE uploads
             SET size = $3, algorithm = $4, hash_state = $5, rest_key = $6, updated_at = now()
             WHERE id = $1 AND size = $2",
            self.id,
            self.size as i64,
            size as i64,
            hasher.algorithm().as_str(),
            hasher.state(),
            rest.map(Key::as_str)
        )
        .execute(tx)
        .await?;
        Ok(updated.rows_affected() == 1)
    }

    /// The number of the part that comes after those the session has, if a
    /// multipart upload can have one more.
    fn next_part(&self, state: &AppState) -> Result<u32, Error> {
        if self.parts < MAX_PARTS {
            return Ok(self.parts + 1);
        }
        let message = format!(
            "the blob is too large: an upload has at most {MAX_PARTS} parts of {} bytes",
            state.part_size
        );
        Err(Error::new(Code::BlobUploadInvalid, message).with_status(StatusCode::PAYLOAD_TOO_LARGE))
    }

    /// The parts of the multipart upload, in order.
    async fn recorded_parts(&self, db: &PgPool) -> Result<Vec<Part>, Error> {
        let rows = sqlx::query!(
            "SELECT number, part_id, size FROM upload_parts WHERE upload_id = $1 ORDER BY number",
            self.id
        )
        .fetch_all(db)
        .await?;
        let mut parts = Vec::with_capacity(rows.len());
        for row in rows {
            parts.push(Part {
                number: u32::try_from(row.number)?,
                id: row.part_id,
                size: u64::try_from(row.size)?,
            });
        }
        Ok(parts)
    }
}

fn mismatch() -> Error {
    Error::new(
        Code::DigestInvalid,
        "the digest isn't that of the bytes uploaded",
    )
}

fn changed() -> Error {
    Error::new(
        Code::BlobUploadInvalid,
        "another request has changed the upload",
    )
    .with_status(StatusCode::CONFLICT)
}

fn parse_key(key: &str) -> anyhow::Result<Key> {
    Key::parse(key).ok_or_else(|| anyhow!("{key:?} is not the key of an object"))
}

/// The next bytes of a request body, or nothing at its end. A client that
/// sends nothing for as long as `patience` is not waited for any longer:
/// the error is `408`.
async fn next_chunk(body: &mut BodyDataStream, patience: Duration) -> Result<Option<Bytes>, Error> {
    match timeout(patience, body.next()).await {
        Ok(Some(Ok(chunk))) => Ok(Some(chunk)),
        Ok(Some(Err(_))) => Err(Error::new(
            Code::BlobUploadInvalid,
            "the request body ended early",
        )),
        Ok(None) => Ok(None),
        Err(_) => Err(
            Error::new(Code::BlobUploadInvalid, "the request body stopped arriving")
                .with_status(StatusCode::REQUEST_TIMEOUT),
        ),
    }
}

/// Reads an object into memory.
async fn fetch(store: &Store, key: &Key) -> anyhow::Result<BytesMut> {
    let mut object = store.get(key, None).await?;
    let mut data = BytesMut::new();
    while let Some(piece) = object.try_next().await? {
        data.extend_from_slice(&piece);
    }
    Ok(data)
}

/// Gives `data` to `hasher` on a thread that may block, since a part takes
/// a while to hash.
async fn hash(mut hasher: Hasher, data: Bytes) -> anyhow::Result<Hasher> {
    let hashing = spawn_blocking(move || {
        hasher.update(&data);
        hasher
    });
    hashing.await.context("hashing a chunk")
}

#[cfg(test)]
mod tests {
    use std::io;

    use futures_util::stream;

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn gives_up_a_body_that_stops_arriving() {
        let sent = stream::iter([Ok::<_, io::Error>(Bytes::from_static(b"chunk"))]);
        let mut body = Body::from_stream(sent.chain(stream::pending())).into_data_stream();

        let chunk = next_chunk(&mut body, IDLE_LIMIT).await.unwrap();
        assert_eq!(chunk.as_deref(), Some(&b"chunk"[..]));
        let error = next_chunk(&mut body, IDLE_LIMIT).await.unwrap_err();
        assert_eq!(
            (error.status(), error.code()),
            (StatusCode::REQUEST_TIMEOUT, Code::BlobUploadInvalid)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn tells_the_end_of_a_body_from_one_that_was_cut_off() {
        let whole = stream::iter([Ok::<_, io::Error>(Bytes::from_static(b"chunk"))]);
        let mut body = Body::from_stream(whole).into_data_stream();
        assert!(next_chunk(&mut body, IDLE_LIMIT).await.unwrap().is_some());
        assert!(next_chunk(&mut body, IDLE_LIMIT).await.unwrap().is_none());

        let cut_off = stream::iter([Err::<Bytes, _>(io::Error::other("reset"))]);
        let mut body = Body::from_stream(cut_off).into_data_stream();
        let error = next_chunk(&mut body, IDLE_LIMIT).await.unwrap_err();
        assert_eq!(
            (error.status(), error.code()),
            (StatusCode::BAD_REQUEST, Code::BlobUploadInvalid)
        );
    }
}

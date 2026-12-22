//! The object store: the bucket that holds the bytes of the blobs.

use std::error::Error as StdError;
use std::fmt;
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, ensure};
use bytes::Bytes;
use chrono::{DateTime, Utc};
use futures_util::stream::BoxStream;
use futures_util::{StreamExt, TryStreamExt};
use object_store::aws::AmazonS3Builder;
use object_store::client::{HttpError, HttpErrorKind};
use object_store::multipart::{MultipartStore, PartId};
use object_store::path::Path;
use object_store::{ClientOptions, GetOptions, ObjectStore, ObjectStoreExt};
use tracing::warn;
use uuid::Uuid;

use crate::config;
use crate::hash::Hasher;
use crate::name::{Algorithm, Digest};

/// The smallest part S3 takes in a multipart upload, except as the last one.
pub const MIN_PART_SIZE: u64 = 5 * 1024 * 1024;

/// The most parts S3 takes in a multipart upload.
pub const MAX_PARTS: u32 = 10_000;

/// The bytes of an object, in the pieces the store sends them in.
pub type ByteStream = BoxStream<'static, Result<Bytes>>;

const KEY_PREFIX: &str = "blobs/";

/// The key of an object: `blobs/` and a UUID. Every object gets a key of
/// its own, so an object is written once and never replaced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key(Path);

impl Key {
    /// A key that no object has yet.
    pub fn random() -> Self {
        Self::from_uuid(Uuid::new_v4())
    }

    /// Reads a key back from the text of [`Key::as_str`]. Any other
    /// spelling is not a key.
    pub fn parse(text: &str) -> Option<Self> {
        let uuid = Uuid::try_parse(text.strip_prefix(KEY_PREFIX)?).ok()?;
        let key = Self::from_uuid(uuid);
        (key.as_str() == text).then_some(key)
    }

    /// The key as text, the form it is stored in.
    pub fn as_str(&self) -> &str {
        self.0.as_ref()
    }

    fn from_uuid(uuid: Uuid) -> Self {
        Self(Path::from(format!("{KEY_PREFIX}{uuid}")))
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A write that the object store refused: it answered `403 Forbidden`. That
/// is how some stores refuse a write that would take the bucket over its
/// quota, and how S3 refuses credentials that may not write.
#[derive(Debug)]
struct Refused {
    /// The answer of the store.
    answer: object_store::Error,
    /// The error of the write, if its own answer was lost and `answer` is
    /// the one to [`Store::refusal`].
    lost: Option<anyhow::Error>,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the object store refused it")?;
        match &self.lost {
            Some(err) => write!(f, " and its answer was lost ({err:#})"),
            None => Ok(()),
        }
    }
}

impl StdError for Refused {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        Some(&self.answer)
    }
}

/// Whether `err` is the failure of a write that the object store refused:
/// of an object, a part, or the start or the completion of a multipart
/// upload.
pub fn refused_write(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| cause.is::<Refused>())
}

/// The error of a write that failed, which tells a refusal of the store
/// apart.
fn write_error(err: object_store::Error) -> anyhow::Error {
    match err {
        object_store::Error::PermissionDenied { .. } => anyhow::Error::new(Refused {
            answer: err,
            lost: None,
        }),
        err => anyhow!(err),
    }
}

/// Whether a request failed with `err` because its connection broke, so
/// that an answer of the store, if it gave one, was not read. A store that
/// can't be reached or doesn't answer in time gave none.
fn unanswered(err: &object_store::Error) -> bool {
    let mut cause: Option<&(dyn StdError + 'static)> = Some(err);
    while let Some(err) = cause {
        if let Some(err) = err.downcast_ref::<HttpError>() {
            return matches!(
                err.kind(),
                HttpErrorKind::Request | HttpErrorKind::Interrupted
            );
        }
        cause = err.source();
    }
    false
}

/// An object of the bucket, as a listing has it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    /// The key of the object.
    pub key: Key,
    /// When the object was written. For an object that a multipart upload
    /// made, S3 gives the time the upload was started.
    pub modified: DateTime<Utc>,
}

/// A part of a multipart upload that the store has taken.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    /// The place of the part in its upload, from 1.
    pub number: u32,
    /// What the store calls the part. Completing the upload takes it.
    pub id: String,
    /// The size of the part in bytes.
    pub size: u64,
}

trait Backend: ObjectStore + MultipartStore {}

impl<T: ObjectStore + MultipartStore> Backend for T {}

/// The bucket. An object is written under a [`Key`] of its own, in one
/// piece or as a multipart upload, and is never changed after that.
#[derive(Clone)]
pub struct Store {
    backend: Arc<dyn Backend>,
}

impl Store {
    /// The bucket that `config` names. Nothing is sent to the store until
    /// an object is read or written.
    pub fn new(config: &config::Storage) -> Result<Self> {
        let client = ClientOptions::new()
            .with_allow_http(config.endpoint.scheme() == "http")
            .with_timeout_disabled()
            .with_read_timeout(read_timeout(config.part_size));
        let s3 = AmazonS3Builder::new()
            .with_endpoint(config.endpoint.as_str())
            .with_region(&config.region)
            .with_bucket_name(&config.bucket)
            .with_access_key_id(&config.credentials.access_key_id)
            .with_secret_access_key(config.credentials.secret_access_key.expose())
            .with_disable_bulk_delete(true)
            .with_client_options(client)
            .build()
            .context("setting up the object store")?;
        Ok(Self {
            backend: Arc::new(s3),
        })
    }

    /// Writes `data` as the object at `key`.
    pub async fn put(&self, key: &Key, data: Bytes) -> Result<()> {
        match self.backend.put(&key.0, data.into()).await {
            Ok(_) => Ok(()),
            Err(err) => Err(self
                .body_error(err)
                .await
                .context(format!("writing object {key}"))),
        }
    }

    /// Reads the object at `key` as a stream: all of it, or the bytes in
    /// `range`, which must not be empty.
    pub async fn get(&self, key: &Key, range: Option<Range<u64>>) -> Result<ByteStream> {
        let reading = format!("reading object {key}");
        let object = self
            .backend
            .get_opts(&key.0, GetOptions::new().with_range(range))
            .await
            .with_context(|| reading.clone())?;
        Ok(object
            .into_stream()
            .map_err(move |err| anyhow!(err).context(reading.clone()))
            .boxed())
    }

    /// The digest that `algorithm` gives the object at `key`, which is read
    /// for it from beginning to end.
    pub async fn digest(&self, key: &Key, algorithm: Algorithm) -> Result<Digest> {
        let mut object = self.get(key, None).await?;
        let mut hasher = Hasher::new(algorithm);
        while let Some(piece) = object.try_next().await? {
            hasher.update(&piece);
        }
        Ok(hasher.finish())
    }

    /// Lists the objects of the bucket that have a [`Key`], in the order
    /// the store lists them in: S3 goes by the bytes of the keys. Whatever
    /// else the bucket holds is passed over. A multipart upload is no
    /// object until it is completed.
    pub fn list(&self) -> BoxStream<'static, Result<Listed>> {
        let prefix = Path::from(KEY_PREFIX);
        self.backend
            .list(Some(&prefix))
            .map_err(|err| anyhow!(err).context("listing the objects in the bucket"))
            .try_filter_map(|object| async move {
                Ok(Key::parse(object.location.as_ref()).map(|key| Listed {
                    key,
                    modified: object.last_modified,
                }))
            })
            .boxed()
    }

    /// Deletes the object at `key`. An object that isn't there is as good
    /// as deleted.
    pub async fn delete(&self, key: &Key) -> Result<()> {
        self.backend
            .delete(&key.0)
            .await
            .with_context(|| format!("deleting object {key}"))
    }

    /// Starts a multipart upload of the object at `key`, and returns the id
    /// the store knows the upload by. The object is there once the upload
    /// is completed.
    pub async fn create_multipart(&self, key: &Key) -> Result<String> {
        self.backend
            .create_multipart(&key.0)
            .await
            .map_err(write_error)
            .with_context(|| format!("starting a multipart upload of {key}"))
    }

    /// Uploads `data` as part `number` of an upload. The parts of an upload
    /// are numbered from 1.
    pub async fn put_part(
        &self,
        key: &Key,
        upload: &str,
        number: u32,
        data: Bytes,
    ) -> Result<Part> {
        ensure!(
            (1..=MAX_PARTS).contains(&number),
            "a multipart upload has no part {number}"
        );
        let size = data.len() as u64;
        match self
            .backend
            .put_part(&key.0, &upload.to_owned(), number as usize - 1, data.into())
            .await
        {
            Ok(part) => Ok(Part {
                number,
                id: part.content_id,
                size,
            }),
            Err(err) => Err(self
                .body_error(err)
                .await
                .context(format!("uploading part {number} of {key}"))),
        }
    }

    /// Completes an upload, which makes the object out of `parts`: every
    /// part of the upload, in order. Parts that S3 wouldn't make an object
    /// of are refused, whether or not the store would take them: there has
    /// to be one, and only the last may be smaller than [`MIN_PART_SIZE`].
    pub async fn complete_multipart(&self, key: &Key, upload: &str, parts: &[Part]) -> Result<()> {
        let completing = || format!("completing the multipart upload of {key}");
        check_parts(parts).with_context(completing)?;
        let ids = parts
            .iter()
            .map(|part| PartId {
                content_id: part.id.clone(),
            })
            .collect();
        self.backend
            .complete_multipart(&key.0, &upload.to_owned(), ids)
            .await
            .map_err(write_error)
            .with_context(completing)?;
        Ok(())
    }

    /// Aborts an upload, which discards its parts. An upload the store
    /// doesn't know is as good as aborted.
    pub async fn abort_multipart(&self, key: &Key, upload: &str) -> Result<()> {
        match self
            .backend
            .abort_multipart(&key.0, &upload.to_owned())
            .await
        {
            Ok(()) | Err(object_store::Error::NotFound { .. }) => Ok(()),
            Err(err) => {
                Err(anyhow!(err).context(format!("aborting the multipart upload of {key}")))
            }
        }
    }

    /// The error of a write with a body that failed. A store may refuse one
    /// from its headers and close the connection while the body is still
    /// being sent, and the client then finds the connection broken instead
    /// of reading the answer. So after a write whose connection broke, the
    /// store is asked whether it refuses writes.
    async fn body_error(&self, err: object_store::Error) -> anyhow::Error {
        if !unanswered(&err) {
            return write_error(err);
        }
        match self.refusal().await {
            Some(answer) => anyhow::Error::new(Refused {
                answer,
                lost: Some(anyhow!(err)),
            }),
            None => anyhow!(err),
        }
    }

    /// What the store answers to a write that it refuses, if it refuses
    /// one now. It is asked to start a multipart upload, a write without a
    /// body, which is aborted if the store takes it.
    async fn refusal(&self) -> Option<object_store::Error> {
        let key = Key::random();
        let upload = match self.backend.create_multipart(&key.0).await {
            Ok(upload) => upload,
            Err(err @ object_store::Error::PermissionDenied { .. }) => return Some(err),
            Err(_) => return None,
        };
        if let Err(err) = self.abort_multipart(&key, &upload).await {
            warn!(
                cause = format!("{err:#}"),
                "couldn't abort the multipart upload that asked whether the store refuses writes"
            );
        }
        None
    }
}

/// How long the store gets to answer a request, and to send the next bytes
/// of an object. It stands in for a limit on the whole request, which a
/// blob that takes long to pull would run into. The time a request takes
/// to send counts as well, so the largest part there can be, `part_size`
/// and [`MIN_PART_SIZE`] more, gets the time it takes at 1 MiB/s on top of
/// half a minute.
fn read_timeout(part_size: u64) -> Duration {
    Duration::from_secs(30 + (part_size + MIN_PART_SIZE) / (1024 * 1024))
}

fn check_parts(parts: &[Part]) -> Result<()> {
    ensure!(!parts.is_empty(), "it has no parts");
    ensure!(
        parts.len() <= MAX_PARTS as usize,
        "it has more than {MAX_PARTS} parts"
    );
    for (index, part) in parts.iter().enumerate() {
        let number = index + 1;
        ensure!(
            part.number as usize == number,
            "part {} is in the place of part {number}",
            part.number
        );
        ensure!(
            part.size >= MIN_PART_SIZE || number == parts.len(),
            "part {number} has {} bytes: only the last part may have fewer than 5 MiB",
            part.size
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use object_store::memory::InMemory;
    use object_store::{BackoffConfig, RetryConfig};
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::{TcpListener, TcpStream};

    use super::*;

    const UUID: &str = "01234567-89ab-cdef-0123-456789abcdef";

    fn store() -> Store {
        Store {
            backend: Arc::new(InMemory::new()),
        }
    }

    /// The status and the body that a [`FakeStore`] answers a request with.
    /// Without one it closes the connection once it has read the head of
    /// the request.
    type Answer = Option<(&'static str, &'static str)>;

    const REFUSED: Answer = Some((
        "403 Forbidden",
        "<Error><Code>AccessDenied</Code><Message>no writes today</Message></Error>",
    ));
    const FAILED: Answer = Some(("500 Internal Server Error", ""));
    const STARTED: Answer = Some((
        "200 OK",
        "<InitiateMultipartUploadResult><UploadId>asked</UploadId></InitiateMultipartUploadResult>",
    ));
    const ABORTED: Answer = Some(("204 No Content", ""));

    /// How a [`FakeStore`] answers writes with a body, the start of a
    /// multipart upload and its end.
    #[derive(Clone, Copy)]
    struct Answers {
        put: Answer,
        create: Answer,
        abort: Answer,
    }

    /// An object store that keeps nothing and always answers the same.
    struct FakeStore {
        store: Store,
        requests: Arc<Mutex<Vec<String>>>,
    }

    impl FakeStore {
        async fn start(answers: Answers) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let requests = Arc::new(Mutex::new(Vec::new()));
            let seen = requests.clone();
            tokio::spawn(async move {
                loop {
                    let (connection, _) = listener.accept().await.unwrap();
                    tokio::spawn(serve(connection, answers, seen.clone()));
                }
            });
            let s3 = AmazonS3Builder::new()
                .with_endpoint(endpoint)
                .with_allow_http(true)
                .with_region("test")
                .with_bucket_name("shelter")
                .with_access_key_id("key")
                .with_secret_access_key("secret")
                .with_retry(RetryConfig {
                    backoff: BackoffConfig {
                        init_backoff: Duration::from_millis(1),
                        max_backoff: Duration::from_millis(2),
                        base: 2.0,
                    },
                    max_retries: 1,
                    ..RetryConfig::default()
                })
                .build()
                .unwrap();
            let store = Store {
                backend: Arc::new(s3),
            };
            Self { store, requests }
        }

        /// The method and the target of every request so far.
        fn requests(&self) -> Vec<String> {
            self.requests.lock().unwrap().clone()
        }

        fn count(&self, method: &str) -> usize {
            let requests = self.requests();
            requests.iter().filter(|it| it.starts_with(method)).count()
        }
    }

    async fn serve(connection: TcpStream, answers: Answers, requests: Arc<Mutex<Vec<String>>>) {
        let mut connection = BufReader::new(connection);
        let mut head = String::new();
        while !head.ends_with("\r\n\r\n") {
            if connection.read_line(&mut head).await.unwrap_or(0) == 0 {
                return;
            }
        }
        let request = head.split(" HTTP/").next().unwrap().to_owned();
        let answer = match request.split(' ').next().unwrap() {
            "PUT" => answers.put,
            "POST" => answers.create,
            "DELETE" => answers.abort,
            method => panic!("a write sends no {method}"),
        };
        requests.lock().unwrap().push(request);
        let Some((status, body)) = answer else {
            return;
        };
        let length = head
            .to_lowercase()
            .lines()
            .find_map(|line| line.strip_prefix("content-length:")?.trim().parse().ok())
            .unwrap_or(0);
        tokio::io::copy(&mut (&mut connection).take(length), &mut tokio::io::sink())
            .await
            .unwrap();
        let length = body.len();
        let answer = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}"
        );
        connection.write_all(answer.as_bytes()).await.unwrap();
    }

    async fn read(store: &Store, key: &Key, range: Option<Range<u64>>) -> Result<Vec<u8>> {
        let pieces: Vec<Bytes> = store.get(key, range).await?.try_collect().await?;
        Ok(pieces.concat())
    }

    fn filled(byte: u8, size: u64) -> Bytes {
        Bytes::from(vec![byte; size as usize])
    }

    #[test]
    fn makes_a_new_key_every_time() {
        let key = Key::random();
        assert_ne!(key, Key::random());

        let uuid = key.as_str().strip_prefix("blobs/").unwrap();
        assert_eq!(Uuid::try_parse(uuid).unwrap().get_version_num(), 4);
        assert_eq!(key.to_string(), key.as_str());
        assert_eq!(Key::parse(key.as_str()), Some(key));
    }

    #[test]
    fn takes_only_its_own_spelling_for_a_key() {
        let key = format!("blobs/{UUID}");
        assert_eq!(Key::parse(&key).unwrap().as_str(), key);

        for text in [
            String::new(),
            "blobs/".to_owned(),
            UUID.to_owned(),
            format!("/blobs/{UUID}"),
            format!("blobs/{UUID}/"),
            format!("blobs//{UUID}"),
            format!("uploads/{UUID}"),
            format!("blobs/{}", UUID.to_uppercase()),
            format!("blobs/{}", UUID.replace('-', "")),
            format!("blobs/{{{UUID}}}"),
            format!("blobs/urn:uuid:{UUID}"),
        ] {
            assert_eq!(Key::parse(&text), None, "{text}");
        }
    }

    #[tokio::test]
    async fn reads_back_what_it_wrote() -> Result<()> {
        let store = store();
        let key = Key::random();
        store.put(&key, Bytes::from_static(b"0123456789")).await?;

        assert_eq!(read(&store, &key, None).await?, b"0123456789");
        assert_eq!(read(&store, &key, Some(0..1)).await?, b"0");
        assert_eq!(read(&store, &key, Some(3..7)).await?, b"3456");
        assert_eq!(read(&store, &key, Some(7..10)).await?, b"789");

        let empty = Key::random();
        store.put(&empty, Bytes::new()).await?;
        assert_eq!(read(&store, &empty, None).await?, b"");
        Ok(())
    }

    #[tokio::test]
    async fn fails_to_read_an_object_that_is_not_there() {
        let key = Key::random();
        let error = read(&store(), &key, None).await.unwrap_err();
        assert_eq!(error.to_string(), format!("reading object {key}"));
    }

    #[tokio::test]
    async fn hashes_an_object() -> Result<()> {
        let store = store();
        let key = Key::random();
        store.put(&key, Bytes::from_static(b"abc")).await?;

        let sha256 = store.digest(&key, Algorithm::Sha256).await?;
        assert_eq!(
            sha256.as_str(),
            "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let sha512 = store.digest(&key, Algorithm::Sha512).await?;
        assert_eq!(sha512.algorithm(), Algorithm::Sha512);
        assert!(
            store
                .digest(&Key::random(), Algorithm::Sha256)
                .await
                .is_err()
        );
        Ok(())
    }

    #[tokio::test]
    async fn lists_the_objects_that_have_a_key() -> Result<()> {
        let store = store();
        assert!(store.list().try_next().await?.is_none());

        let before = Utc::now();
        let (key, other) = (Key::random(), Key::random());
        store.put(&key, Bytes::from_static(b"content")).await?;
        store.put(&other, Bytes::new()).await?;
        store.create_multipart(&Key::random()).await?;
        for name in [
            UUID.to_owned(),
            format!("uploads/{UUID}"),
            format!("blobs/{UUID}/part"),
            format!("blobs/{}", UUID.to_uppercase()),
            "blobs/notes.txt".to_owned(),
        ] {
            let data = Bytes::from_static(b"not a blob");
            store.backend.put(&Path::from(name), data.into()).await?;
        }

        let listed: Vec<Listed> = store.list().try_collect().await?;
        let mut keys: Vec<&Key> = listed.iter().map(|object| &object.key).collect();
        keys.sort_by_key(|key| key.as_str());
        let mut expected = [&key, &other];
        expected.sort_by_key(|key| key.as_str());
        assert_eq!(keys, expected);
        assert!(listed.iter().all(|object| object.modified >= before));
        Ok(())
    }

    #[tokio::test]
    async fn deletes_an_object_whether_or_not_it_is_there() -> Result<()> {
        let store = store();
        let key = Key::random();
        store.put(&key, Bytes::from_static(b"content")).await?;

        store.delete(&key).await?;
        assert!(read(&store, &key, None).await.is_err());
        store.delete(&key).await?;
        Ok(())
    }

    #[tokio::test]
    async fn makes_an_object_out_of_the_parts_of_an_upload() -> Result<()> {
        let store = store();
        let key = Key::random();
        let contents = [
            filled(1, MIN_PART_SIZE),
            filled(2, MIN_PART_SIZE + 1),
            Bytes::from_static(b"the end"),
        ];

        let upload = store.create_multipart(&key).await?;
        let mut parts = Vec::new();
        for (number, content) in (1..).zip(&contents) {
            let part = store
                .put_part(&key, &upload, number, content.clone())
                .await?;
            assert_eq!((part.number, part.size), (number, content.len() as u64));
            parts.push(part);
        }
        assert!(read(&store, &key, None).await.is_err());

        store.complete_multipart(&key, &upload, &parts).await?;
        assert!(read(&store, &key, None).await? == contents.concat());
        Ok(())
    }

    #[tokio::test]
    async fn refuses_to_complete_an_upload_that_s3_would_not() -> Result<()> {
        let store = store();
        let key = Key::random();
        let upload = store.create_multipart(&key).await?;
        let short = store.put_part(&key, &upload, 1, filled(1, 1024)).await?;
        let last = store.put_part(&key, &upload, 2, filled(2, 1024)).await?;
        let many = (1..=MAX_PARTS + 1).map(|number| Part {
            number,
            id: String::new(),
            size: MIN_PART_SIZE,
        });

        for (parts, reason) in [
            (vec![], "it has no parts"),
            (many.collect(), "it has more than 10000 parts"),
            (vec![last.clone()], "part 2 is in the place of part 1"),
            (
                vec![short.clone(), last],
                "part 1 has 1024 bytes: only the last part may have fewer than 5 MiB",
            ),
        ] {
            let error = store
                .complete_multipart(&key, &upload, &parts)
                .await
                .unwrap_err();
            assert_eq!(
                format!("{error:#}"),
                format!("completing the multipart upload of {key}: {reason}")
            );
        }
        assert!(read(&store, &key, None).await.is_err());

        store.complete_multipart(&key, &upload, &[short]).await?;
        Ok(())
    }

    #[tokio::test]
    async fn refuses_a_part_number_that_s3_does_not_have() -> Result<()> {
        let store = store();
        let key = Key::random();
        let upload = store.create_multipart(&key).await?;

        for number in [0, MAX_PARTS + 1] {
            let error = store
                .put_part(&key, &upload, number, filled(0, 1))
                .await
                .unwrap_err();
            assert_eq!(
                error.to_string(),
                format!("a multipart upload has no part {number}")
            );
        }
        store
            .put_part(&key, &upload, MAX_PARTS, filled(0, 1))
            .await?;
        Ok(())
    }

    #[tokio::test]
    async fn discards_an_aborted_upload() -> Result<()> {
        let store = store();
        let key = Key::random();
        let upload = store.create_multipart(&key).await?;
        let part = store.put_part(&key, &upload, 1, filled(1, 1024)).await?;

        store.abort_multipart(&key, &upload).await?;
        assert!(
            store
                .complete_multipart(&key, &upload, &[part])
                .await
                .is_err()
        );
        assert!(read(&store, &key, None).await.is_err());
        Ok(())
    }

    #[test]
    fn tells_a_write_that_the_store_refused_apart() {
        let denied = object_store::Error::PermissionDenied {
            path: UUID.to_owned(),
            source: "403 Forbidden".into(),
        };
        let error = write_error(denied).context("writing object");
        assert!(refused_write(&error));
        assert!(format!("{error:#}").starts_with(
            "writing object: the object store refused it: The operation lacked the necessary privileges"
        ));

        let missing = object_store::Error::NotFound {
            path: UUID.to_owned(),
            source: "404 Not Found".into(),
        };
        let error = write_error(missing).context("writing object");
        assert!(!refused_write(&error));
        assert!(!refused_write(&anyhow!("connection refused")));
    }

    #[tokio::test]
    async fn tells_a_refused_write_whose_answer_was_lost() {
        let fake = FakeStore::start(Answers {
            put: None,
            create: REFUSED,
            abort: ABORTED,
        })
        .await;
        let key = Key::random();
        let large = filled(1, 6 * 1024 * 1024);

        let put = fake.store.put(&key, large.clone()).await.unwrap_err();
        let part = fake.store.put_part(&key, "upload", 1, large).await;
        for (error, action) in [
            (put, format!("writing object {key}")),
            (part.unwrap_err(), format!("uploading part 1 of {key}")),
        ] {
            assert!(refused_write(&error), "{error:#}");
            let text = format!("{error:#}");
            let start = format!("{action}: the object store refused it and its answer was lost (");
            assert!(text.starts_with(&start), "{text}");
            assert!(text.contains("Error performing PUT"), "{text}");
            assert!(text.contains("no writes today"), "{text}");
        }
        assert_eq!(fake.count("PUT"), 4);
        assert_eq!(fake.count("POST"), 2);
        assert_eq!(fake.count("DELETE"), 0);
    }

    #[tokio::test]
    async fn keeps_the_error_of_a_write_that_the_store_does_not_refuse() {
        for (create, abort, aborts) in [
            (STARTED, ABORTED, 1),
            (STARTED, FAILED, 2),
            (FAILED, ABORTED, 0),
            (None, ABORTED, 0),
        ] {
            let fake = FakeStore::start(Answers {
                put: None,
                create,
                abort,
            })
            .await;
            let key = Key::random();
            let large = filled(1, 6 * 1024 * 1024);
            let error = fake.store.put(&key, large).await.unwrap_err();

            assert!(!refused_write(&error), "{error:#}");
            let text = format!("{error:#}");
            let start = format!("writing object {key}: Generic S3 error: Error performing PUT");
            assert!(text.starts_with(&start), "{text}");
            assert!(!text.contains("POST"), "{text}");
            assert_eq!(fake.count("PUT"), 2);
            assert_eq!(fake.count("DELETE"), aborts, "{:?}", fake.requests());

            let requests = fake.requests();
            let asked = requests.iter().find_map(|it| it.strip_prefix("POST "));
            let object = asked.unwrap().strip_suffix("?uploads=").unwrap();
            assert!(!object.ends_with(key.as_str()), "{requests:?}");
            for request in requests.iter().filter(|it| it.starts_with("DELETE")) {
                assert_eq!(request, &format!("DELETE {object}?uploadId=asked"));
            }
        }
    }

    #[test]
    fn takes_only_a_broken_connection_for_a_lost_answer() {
        for (kind, lost) in [
            (HttpErrorKind::Request, true),
            (HttpErrorKind::Interrupted, true),
            (HttpErrorKind::Connect, false),
            (HttpErrorKind::Timeout, false),
            (HttpErrorKind::Decode, false),
            (HttpErrorKind::Unknown, false),
        ] {
            let error = object_store::Error::Generic {
                store: "S3",
                source: Box::new(HttpError::new(kind, fmt::Error)),
            };
            assert_eq!(unanswered(&error), lost, "{kind:?}");
        }
        let other = object_store::Error::Generic {
            store: "S3",
            source: Box::new(fmt::Error),
        };
        assert!(!unanswered(&other));
    }

    #[tokio::test]
    async fn asks_nothing_after_a_write_that_the_store_answered() {
        for (put, refused) in [(REFUSED, true), (FAILED, false)] {
            let fake = FakeStore::start(Answers {
                put,
                create: REFUSED,
                abort: ABORTED,
            })
            .await;
            let error = fake.store.put(&Key::random(), filled(1, 1000)).await;
            let error = error.unwrap_err();
            assert_eq!(refused_write(&error), refused, "{error:#}");
            assert_eq!(fake.count("POST"), 0, "{:?}", fake.requests());
        }
    }

    #[test]
    fn gives_a_larger_part_more_time() {
        assert_eq!(read_timeout(16 * 1024 * 1024), Duration::from_secs(51));
        assert_eq!(read_timeout(1024 * 1024 * 1024), Duration::from_secs(1059));
    }
}

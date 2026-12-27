//! The configuration file and the secrets it points to.

use std::borrow::Cow;
use std::fmt;
use std::fs;
use std::net::SocketAddr;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail, ensure};
use schemars::generate::SchemaSettings;
use schemars::transform::RecursiveTransform;
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use serde_json::{Value, json};
use url::Url;

use crate::source::Network;
use crate::storage::MIN_PART_SIZE;

const DEFAULT_PART_SIZE: SpelledSize = SpelledSize(16 * 1024 * 1024);

/// The fewest bytes a secret that tokens are signed with has.
const MIN_SECRET_LEN: usize = 32;

const DEFAULT_MAX_CONCURRENT_UPLOADS: NonZeroU32 = NonZeroU32::new(16).unwrap();

const DEFAULT_ANONYMOUS_REQUESTS_PER_MINUTE: NonZeroU32 = NonZeroU32::new(3000).unwrap();

const DEFAULT_GC_GRACE: SpelledDuration = SpelledDuration(Duration::from_secs(6 * 60 * 60));

const DEFAULT_UPLOAD_TTL: SpelledDuration = SpelledDuration(Duration::from_secs(24 * 60 * 60));

/// The longest time a setting can name: 100 years.
const MAX_DURATION: Duration = Duration::from_secs(36500 * 24 * 60 * 60);

/// The largest `part_size`. S3 takes parts of up to 5 GiB, and the last part
/// of a blob can be almost `MIN_PART_SIZE` larger than `part_size`.
const MAX_PART_SIZE: u64 = 5 * 1024 * 1024 * 1024 - MIN_PART_SIZE;

/// What shelter needs to start: the configuration file, with the secrets it
/// names already read from their files.
#[derive(Debug)]
pub struct Config {
    /// The address the HTTP server listens on.
    pub listen: SocketAddr,
    /// The URL clients reach the registry at. It has no path.
    pub external_url: Url,
    /// The address that `/metrics` is served on, if it is served.
    pub metrics_listen: Option<SocketAddr>,
    /// The proxies in front of the registry, whose word on where a request
    /// comes from is believed.
    pub trusted_proxies: Vec<Network>,
    /// Whether the trusted proxies begin every connection with a PROXY
    /// protocol header.
    pub proxy_protocol: bool,
    /// The most requests that bring the bytes of a blob at a time. Each of
    /// them holds up to a part of the blob in memory.
    pub max_concurrent_uploads: usize,
    /// The most requests without credentials that one source address may
    /// make to an instance in a minute. Each instance counts them on its
    /// own.
    pub anonymous_requests_per_minute: u32,
    /// How long garbage collection leaves a blob in a repository once it
    /// has found that no manifest uses it, and an empty repository after
    /// its last push.
    pub gc_grace: Duration,
    /// How long an upload session may go without taking bytes before it is
    /// ended.
    pub upload_ttl: Duration,
    /// The number of blobs that a scrub reads back from the object store
    /// to hash them again.
    pub scrub_sample: u32,
    /// How long the history keeps an event about content: a push, or a
    /// delete of a tag, a manifest, a blob or a repository. Without it, for
    /// good.
    pub content_events_ttl: Option<Duration>,
    /// How long the history keeps an administrative change: one to a
    /// namespace, a grant, a principal, an access token, the retention
    /// rules of a namespace or the description of a repository. Without it,
    /// for good.
    pub change_events_ttl: Option<Duration>,
    /// The PostgreSQL database.
    pub database: Database,
    /// The object store that holds the blobs.
    pub storage: Storage,
    /// How clients authenticate.
    pub auth: Auth,
    /// What the web UI shows.
    pub ui: Ui,
}

/// The `[database]` section.
#[derive(Debug)]
pub struct Database {
    /// The connection URL, read from `url_file`.
    pub url: Secret,
    /// The connection URL of the database to fall back to while the one of
    /// `url` doesn't answer, read from `fallback_url_file`.
    pub fallback_url: Option<Secret>,
}

/// The `[storage]` section.
#[derive(Debug)]
pub struct Storage {
    /// The URL of the S3 API.
    pub endpoint: Url,
    /// The region requests are signed for.
    pub region: String,
    /// The bucket that holds the blobs.
    pub bucket: String,
    /// The access key, read from `credentials_file`.
    pub credentials: Credentials,
    /// The size in bytes of the parts a large blob is uploaded in.
    pub part_size: u64,
}

/// The `[auth]` section.
#[derive(Debug)]
pub struct Auth {
    /// What the registry signs its tokens with, read from `secret_file`.
    pub secret: Secret,
    /// The secret the registry signed its tokens with before, read from
    /// `previous_secret_file`. Tokens signed with it stay valid, so that
    /// instances can move to a new secret one by one.
    pub previous_secret: Option<Secret>,
    /// The file of managed principals, which the server reads when it
    /// starts and when it is told to reload it.
    pub principals_file: Option<PathBuf>,
    /// The OIDC provider that users sign in with, if there is one.
    pub oidc: Option<Oidc>,
}

/// The `[auth.oidc]` section.
#[derive(Debug)]
pub struct Oidc {
    /// The issuer identifier of the provider, as the provider spells it.
    pub issuer: String,
    /// The id that the provider knows the registry by, read from
    /// `credentials_file`.
    pub client_id: String,
    /// The secret that the registry proves to the provider who it is with,
    /// read from `credentials_file`.
    pub client_secret: Secret,
    /// The email address of the user who becomes a global admin by signing
    /// in.
    pub bootstrap_admin: Option<String>,
}

/// The `[ui]` section.
#[derive(Debug)]
pub struct Ui {
    /// The text that the UI shows at the top of every page, if there is
    /// one: plain text, without white space at its ends, which may have
    /// line breaks.
    pub banner: Option<String>,
}

/// An S3 access key.
#[derive(Debug)]
pub struct Credentials {
    /// The public half, which names the key.
    pub access_key_id: String,
    /// The half requests are signed with.
    pub secret_access_key: Secret,
}

/// A value that must not be logged. Its `Debug` output is a placeholder, so
/// a structure that holds one can be printed.
pub struct Secret(String);

impl Secret {
    /// Wraps `value`.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The value itself.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

impl Config {
    /// Reads the configuration file at `path` and the secret files it names.
    /// A relative path in the file is taken from the file's directory.
    pub fn load(path: &Path) -> Result<Self> {
        let file: ConfigFile =
            toml::from_str(&read(path)?).with_context(|| format!("parsing {}", path.display()))?;
        let dir = path.parent().unwrap_or(Path::new(""));

        let url = |path: &Path| -> Result<Secret> {
            let path = dir.join(path);
            let url = read(&path)?;
            let url = url.trim();
            ensure!(!url.is_empty(), "{} is empty", path.display());
            Ok(Secret::new(url))
        };
        let database = Database {
            url: url(&file.database.url_file)?,
            fallback_url: file
                .database
                .fallback_url_file
                .as_deref()
                .map(url)
                .transpose()?,
        };

        let credentials_file = dir.join(file.storage.credentials_file);
        let credentials = Credentials::parse(&read(&credentials_file)?)
            .with_context(|| format!("parsing {}", credentials_file.display()))?;

        let secret = |path: &Path| -> Result<Secret> {
            let path = dir.join(path);
            let secret = read(&path)?;
            let secret = secret.trim();
            ensure!(
                secret.len() >= MIN_SECRET_LEN,
                "{} has fewer than {MIN_SECRET_LEN} bytes",
                path.display()
            );
            Ok(Secret::new(secret))
        };
        let auth = Auth {
            secret: secret(&file.auth.secret_file)?,
            previous_secret: file
                .auth
                .previous_secret_file
                .as_deref()
                .map(secret)
                .transpose()?,
            principals_file: file.auth.principals_file.map(|path| dir.join(path)),
            oidc: file
                .auth
                .oidc
                .map(|oidc| Oidc::load(oidc, dir))
                .transpose()?,
        };

        ensure!(
            !file.proxy_protocol || !file.trusted_proxies.is_empty(),
            "proxy_protocol needs trusted_proxies, the addresses to expect the header from"
        );

        Ok(Self {
            listen: file.listen,
            external_url: file.external_url,
            metrics_listen: file.metrics_listen,
            trusted_proxies: file.trusted_proxies,
            proxy_protocol: file.proxy_protocol,
            max_concurrent_uploads: file.max_concurrent_uploads.get() as usize,
            anonymous_requests_per_minute: file.anonymous_requests_per_minute.get(),
            gc_grace: file.gc_grace.0,
            upload_ttl: file.upload_ttl.0,
            scrub_sample: file.scrub_sample,
            content_events_ttl: file.content_events_ttl.map(|ttl| ttl.0),
            change_events_ttl: file.change_events_ttl.map(|ttl| ttl.0),
            database,
            storage: Storage {
                endpoint: file.storage.endpoint,
                region: file.storage.region,
                bucket: file.storage.bucket,
                credentials,
                part_size: file.storage.part_size.0,
            },
            auth,
            ui: Ui {
                banner: file.ui.banner,
            },
        })
    }
}

/// The JSON Schema of the configuration file, with a description of each
/// setting. A description is Markdown, with each paragraph on a line.
pub fn schema() -> Schema {
    SchemaSettings::draft2020_12()
        .with_transform(RecursiveTransform(tidy))
        .into_generator()
        .into_root_schema_for::<ConfigFile>()
}

/// Leaves `null` out of a schema, as TOML has none and a setting that is
/// optional is left out instead, and joins the lines of each paragraph of
/// its description, which come from a doc comment.
fn tidy(schema: &mut Schema) {
    let Some(schema) = schema.as_object_mut() else {
        return;
    };
    if schema.get("default").is_some_and(Value::is_null) {
        schema.remove("default");
    }
    if let Some(Value::Array(types)) = schema.get_mut("type") {
        types.retain(|kind| kind != "null");
        if let [kind] = types.as_mut_slice() {
            let kind = kind.take();
            schema.insert("type".to_owned(), kind);
        }
    }
    if let Some(Value::Array(choices)) = schema.get_mut("anyOf") {
        choices.retain(|choice| choice != &json!({"type": "null"}));
        if let [choice] = choices.as_mut_slice() {
            let Value::Object(choice) = choice.take() else {
                return;
            };
            schema.remove("anyOf");
            schema.extend(choice);
        }
    }
    if let Some(Value::String(description)) = schema.get_mut("description") {
        let paragraphs: Vec<String> = description
            .split("\n\n")
            .map(|paragraph| paragraph.split('\n').collect::<Vec<_>>().join(" "))
            .collect();
        *description = paragraphs.join("\n\n");
    }
}

impl Oidc {
    fn load(section: OidcSection, dir: &Path) -> Result<Self> {
        let credentials_file = dir.join(section.credentials_file);
        let credentials: OidcCredentials = serde_json::from_str(&read(&credentials_file)?)
            .map_err(|err| {
                let (line, column) = (err.line(), err.column());
                anyhow!("expected `client_id` and `client_secret` (line {line}, column {column})")
            })
            .with_context(|| format!("parsing {}", credentials_file.display()))?;
        ensure!(
            !credentials.client_id.is_empty() && !credentials.client_secret.is_empty(),
            "{} has an empty client_id or client_secret",
            credentials_file.display()
        );
        Ok(Self {
            issuer: section.issuer,
            client_id: credentials.client_id,
            client_secret: Secret::new(credentials.client_secret),
            bootstrap_admin: section.bootstrap_admin,
        })
    }
}

impl Credentials {
    /// Takes the access key of the `default` profile from the text of an AWS
    /// shared credentials file.
    fn parse(text: &str) -> Result<Self> {
        let mut profile = None;
        let mut access_key_id = None;
        let mut secret_access_key = None;
        for (index, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with(['#', ';']) {
                continue;
            }
            if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                profile = Some(name.trim());
                continue;
            }
            let Some((name, value)) = line.split_once('=') else {
                bail!("line {}: expected `name = value`", index + 1);
            };
            if profile != Some("default") {
                continue;
            }
            match name.trim().to_ascii_lowercase().as_str() {
                "aws_access_key_id" => access_key_id = Some(value.trim()),
                "aws_secret_access_key" => secret_access_key = Some(value.trim()),
                _ => {}
            }
        }
        let setting = |name: &str, value: Option<&str>| {
            value
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .with_context(|| format!("the [default] profile has no {name}"))
        };
        Ok(Self {
            access_key_id: setting("aws_access_key_id", access_key_id)?,
            secret_access_key: Secret::new(setting("aws_secret_access_key", secret_access_key)?),
        })
    }
}

/// The configuration file of shelter, in TOML. A relative path in it is
/// taken from the directory of the file, and a key that shelter doesn't
/// know is an error.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(title = "shelter's configuration")]
struct ConfigFile {
    /// The address and the port that the registry, its APIs and its web UI
    /// are served on, as plain HTTP behind a reverse proxy, as in
    /// `"127.0.0.1:5000"`.
    listen: SocketAddr,
    /// The URL that clients and browsers reach the registry at: `https`,
    /// the host, the port if it isn't the default one, and nothing after
    /// them, as in `"https://registry.example.com"`. shelter takes from it
    /// where clients get their tokens, the host in the commands of the web
    /// UI that pull an image, and the address that the OIDC provider sends a
    /// browser back to.
    #[serde(deserialize_with = "bare_url")]
    external_url: Url,
    /// The address and the port that `/metrics` is served on, as in
    /// `"127.0.0.1:9090"`: plain HTTP without credentials, on an address
    /// that only the monitoring reaches. Without it, there are no metrics.
    metrics_listen: Option<SocketAddr>,
    /// The proxies that may name the address that a request comes from, as
    /// addresses and ranges without host bits, as in
    /// `["127.0.0.1", "10.0.0.0/8", "fd00::/8"]`. Without them, a request
    /// comes from the address of its connection.
    #[serde(default)]
    #[schemars(with = "Vec<String>")]
    trusted_proxies: Vec<Network>,
    /// Whether the trusted proxies name the address in a PROXY protocol
    /// header, of version 1 or 2, at the start of every connection, rather
    /// than in `X-Forwarded-For`. A connection from a trusted proxy that
    /// doesn't begin with the header is closed. It needs `trusted_proxies`.
    #[serde(default)]
    proxy_protocol: bool,
    /// The most requests that bring the bytes of a blob at a time. Each
    /// holds up to a part of the blob and 5 MiB more in memory. A request
    /// beyond the limit waits for a slot, and one that waits for more than
    /// 30 seconds gets `429`.
    #[serde(default = "default_max_concurrent_uploads")]
    max_concurrent_uploads: NonZeroU32,
    /// The most requests without credentials that one address may make to
    /// an instance in a minute. Past the limit, the address gets `429`
    /// until the minute is over. Each instance counts on its own.
    #[serde(default = "default_anonymous_requests_per_minute")]
    anonymous_requests_per_minute: NonZeroU32,
    /// How long garbage collection keeps a blob in a repository after it
    /// finds no manifest that uses it, and an empty repository after its
    /// last push. A client that pushes the blobs of an image and its
    /// manifest further apart than this has to push again.
    #[serde(default = "default_gc_grace")]
    gc_grace: SpelledDuration,
    /// How long an upload may go without taking a byte before it is ended.
    /// Keep the bucket's lifecycle rule for incomplete multipart uploads
    /// longer than this.
    #[serde(default = "default_upload_ttl")]
    upload_ttl: SpelledDuration,
    /// How many blobs each scrub reads back from the bucket, picked at
    /// random, to check that their bytes still have their digest. `0` reads
    /// none.
    #[serde(default)]
    scrub_sample: u32,
    /// How long the history keeps an event about content: a push, or a
    /// delete of a tag, a manifest, a blob or a repository, retention's
    /// included. Without it, the history keeps them for good.
    #[serde(default)]
    content_events_ttl: Option<SpelledDuration>,
    /// How long the history keeps an administrative change: one to a
    /// namespace, a grant, the retention rules of a namespace, a principal,
    /// an access token or the description of a repository. Without it, the
    /// history keeps them for good.
    #[serde(default)]
    change_events_ttl: Option<SpelledDuration>,
    /// The PostgreSQL database.
    database: DatabaseSection,
    /// The S3-compatible object store that holds the blobs.
    storage: StorageSection,
    /// How clients and people authenticate.
    auth: AuthSection,
    /// What the web UI shows.
    #[serde(default)]
    ui: UiSection,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(inline)]
struct DatabaseSection {
    /// A file that holds the URL of the PostgreSQL database, as in
    /// `postgres://shelter:password@db.example.com/shelter`. shelter needs
    /// PostgreSQL 15 or later and a role that owns the database.
    url_file: PathBuf,
    /// A file that holds the URL of a database to fall back to while the
    /// database of `url_file` doesn't answer, such as a hot standby of it.
    /// shelter serves pulls from it then, and answers writes with `503`.
    fallback_url_file: Option<PathBuf>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(inline)]
struct StorageSection {
    /// The URL of the S3 API of the object store, as in
    /// `"https://s3.example.com"`. shelter names the bucket in the path of
    /// its requests.
    #[serde(deserialize_with = "http_url")]
    endpoint: Url,
    /// The region that requests are signed for. A store that has no
    /// regions of its own takes the name that it is configured with, often
    /// `"us-east-1"`.
    #[serde(deserialize_with = "non_empty")]
    #[schemars(length(min = 1))]
    region: String,
    /// The bucket that holds the blobs, which belongs to this registry
    /// alone.
    #[serde(deserialize_with = "non_empty")]
    #[schemars(length(min = 1))]
    bucket: String,
    /// A file in the format of the AWS shared credentials file, whose
    /// `[default]` profile has the `aws_access_key_id` and the
    /// `aws_secret_access_key` of a key that may read, write, list and
    /// delete the objects of the bucket.
    credentials_file: PathBuf,
    /// The size of the parts that shelter uploads a large blob in, from
    /// `"5MiB"` to `"5115MiB"`. An upload takes at most 10 000 parts, so
    /// the largest blob is about 10 000 times the size of a part.
    #[serde(default = "default_part_size", deserialize_with = "part_size")]
    part_size: SpelledSize,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(inline)]
struct AuthSection {
    /// A file that holds at least 32 bytes that tokens are signed with,
    /// such as the output of `openssl rand -base64 48`. Every instance of a
    /// registry has the same secret.
    secret_file: PathBuf,
    /// A file that holds the secret that tokens were signed with before.
    /// Tokens signed with it stay valid, so that instances can move to a
    /// new secret one by one.
    previous_secret_file: Option<PathBuf>,
    /// A file of managed principals: robots with a name, a password hash
    /// and optionally the admin flag. shelter reads it at the start and on
    /// `SIGHUP`. Without it, every managed principal that the database has
    /// is disabled.
    principals_file: Option<PathBuf>,
    /// The OIDC provider that people sign in to the web UI with. Without
    /// the section, there is no single sign-on.
    oidc: Option<OidcSection>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(inline)]
struct OidcSection {
    /// The issuer of the provider, spelled as the provider spells it in its
    /// discovery document, down to a slash at its end, as in
    /// `"https://auth.example.com"`.
    #[serde(deserialize_with = "issuer")]
    #[schemars(url)]
    issuer: String,
    /// A file that holds a JSON object with the `client_id` and the
    /// `client_secret` that the provider knows the registry by.
    credentials_file: PathBuf,
    /// The email address of a user who becomes a global admin by signing
    /// in, if the provider says that the address is verified. It is
    /// compared without regard to case, at every sign-in.
    #[serde(default, deserialize_with = "some_non_empty")]
    #[schemars(length(min = 1))]
    bootstrap_admin: Option<String>,
}

#[derive(Deserialize, Default, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(inline)]
struct UiSection {
    /// A short text that the web UI shows at the top of every page, to
    /// everyone who opens it, such as a notice of maintenance. It is plain
    /// text: an `http` or `https` URL in it becomes a link, and a line
    /// break starts a new line.
    #[serde(default, deserialize_with = "some_text")]
    #[schemars(regex(pattern = r"\S"))]
    banner: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OidcCredentials {
    client_id: String,
    client_secret: String,
}

fn default_part_size() -> SpelledSize {
    DEFAULT_PART_SIZE
}

fn default_max_concurrent_uploads() -> NonZeroU32 {
    DEFAULT_MAX_CONCURRENT_UPLOADS
}

fn default_anonymous_requests_per_minute() -> NonZeroU32 {
    DEFAULT_ANONYMOUS_REQUESTS_PER_MINUTE
}

fn default_gc_grace() -> SpelledDuration {
    DEFAULT_GC_GRACE
}

fn default_upload_ttl() -> SpelledDuration {
    DEFAULT_UPLOAD_TTL
}

fn read(path: &Path) -> Result<String> {
    fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))
}

fn http_url<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Url, D::Error> {
    let url = Url::deserialize(deserializer)?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(de::Error::custom("expected an http or https URL"));
    }
    Ok(url)
}

fn bare_url<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Url, D::Error> {
    let url = http_url(deserializer)?;
    let bare = url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none()
        && url.username().is_empty()
        && url.password().is_none();
    if !bare {
        return Err(de::Error::custom(
            "expected a URL that ends with the host or the port",
        ));
    }
    Ok(url)
}

/// An issuer identifier: an http or https URL without a query or a
/// fragment. It is kept as it is spelled, because that is how the provider
/// has to spell it too.
fn issuer<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let text = String::deserialize(deserializer)?;
    let url = Url::parse(&text).map_err(de::Error::custom)?;
    let valid = matches!(url.scheme(), "http" | "https")
        && url.query().is_none()
        && url.fragment().is_none();
    if !valid {
        return Err(de::Error::custom(
            "expected an http or https URL without a query or a fragment",
        ));
    }
    Ok(text)
}

fn some_non_empty<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    non_empty(deserializer).map(Some)
}

/// Text with more than white space in it, which is left out at its ends.
fn some_text<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    let text = String::deserialize(deserializer)?;
    let text = text.trim();
    if text.is_empty() {
        return Err(de::Error::custom("expected some text"));
    }
    Ok(Some(text.to_owned()))
}

fn non_empty<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let value = String::deserialize(deserializer)?;
    if value.is_empty() {
        return Err(de::Error::custom("expected a value"));
    }
    Ok(value)
}

fn part_size<'de, D: Deserializer<'de>>(deserializer: D) -> Result<SpelledSize, D::Error> {
    let size = SpelledSize::deserialize(deserializer)?;
    if !(MIN_PART_SIZE..=MAX_PART_SIZE).contains(&size.0) {
        return Err(de::Error::custom("expected a size from 5MiB to 5115MiB"));
    }
    Ok(size)
}

/// A size as a setting spells it, as in `"16MiB"`. It is written in the
/// largest unit that it is a whole number of, a binary one first.
#[derive(Clone, Copy, Debug, PartialEq)]
struct SpelledSize(u64);

impl<'de> Deserialize<'de> for SpelledSize {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        parse_size(&text)
            .map(Self)
            .ok_or_else(|| de::Error::custom("expected a size such as \"16MiB\" or \"20MB\""))
    }
}

impl Serialize for SpelledSize {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let (count, unit) = SIZE_UNITS
            .iter()
            .find(|(_, bytes)| self.0.is_multiple_of(*bytes))
            .map_or((self.0, "B"), |(unit, bytes)| (self.0 / bytes, *unit));
        serializer.collect_str(&format_args!("{count}{unit}"))
    }
}

impl JsonSchema for SpelledSize {
    fn schema_name() -> Cow<'static, str> {
        "size".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "pattern": "^[0-9]+\\s*(B|kB|MB|GB|KiB|MiB|GiB)$",
            "description": "A whole number of `B`, `kB`, `MB`, `GB`, `KiB`, `MiB` or `GiB`, as in `\"16MiB\"`: a kilobyte is 1000 bytes, and a kibibyte 1024."
        })
    }
}

/// The units of a size other than `B`, from the largest.
const SIZE_UNITS: [(&str, u64); 6] = [
    ("GiB", 1024 * 1024 * 1024),
    ("MiB", 1024 * 1024),
    ("KiB", 1024),
    ("GB", 1000 * 1000 * 1000),
    ("MB", 1000 * 1000),
    ("kB", 1000),
];

/// Parses a whole number of `B`, `kB`, `MB`, `GB`, `KiB`, `MiB` or `GiB`
/// into bytes.
fn parse_size(text: &str) -> Option<u64> {
    let digits = text.find(|c: char| !c.is_ascii_digit())?;
    let (number, unit) = text.split_at(digits);
    let unit: u64 = match unit.trim_start() {
        "B" => 1,
        "kB" => 1000,
        "MB" => 1000 * 1000,
        "GB" => 1000 * 1000 * 1000,
        "KiB" => 1024,
        "MiB" => 1024 * 1024,
        "GiB" => 1024 * 1024 * 1024,
        _ => return None,
    };
    number.parse::<u64>().ok()?.checked_mul(unit)
}

/// A duration as a setting spells it, as in `"6h"`. It is written in the
/// largest unit that it is a whole number of, but a day in hours.
#[derive(Clone, Copy, Debug, PartialEq)]
struct SpelledDuration(Duration);

impl<'de> Deserialize<'de> for SpelledDuration {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        parse_duration(&text).map(Self).map_err(de::Error::custom)
    }
}

impl Serialize for SpelledDuration {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        const DAY: u64 = 24 * 60 * 60;
        let seconds = self.0.as_secs();
        let (count, unit) = match seconds {
            seconds if seconds > DAY && seconds.is_multiple_of(DAY) => (seconds / DAY, "d"),
            seconds if seconds.is_multiple_of(3600) => (seconds / 3600, "h"),
            seconds if seconds.is_multiple_of(60) => (seconds / 60, "m"),
            seconds => (seconds, "s"),
        };
        serializer.collect_str(&format_args!("{count}{unit}"))
    }
}

impl JsonSchema for SpelledDuration {
    fn schema_name() -> Cow<'static, str> {
        "duration".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "pattern": "^[0-9]+\\s*[smhd]$",
            "description": "A whole number of seconds, minutes, hours or days, as in `\"90s\"`, `\"30m\"`, `\"6h\"` or `\"2d\"`, from `\"1s\"` to `\"36500d\"`."
        })
    }
}

/// Parses a duration as a setting spells it: a whole number of `s`, `m`,
/// `h` or `d`, which are seconds, minutes, hours and days, from `1s` to
/// `36500d`. The error says what is expected instead.
pub fn parse_duration(text: &str) -> Result<Duration, &'static str> {
    let spelled = || {
        let digits = text.find(|c: char| !c.is_ascii_digit())?;
        let (number, unit) = text.split_at(digits);
        let unit: u64 = match unit.trim_start() {
            "s" => 1,
            "m" => 60,
            "h" => 60 * 60,
            "d" => 24 * 60 * 60,
            _ => return None,
        };
        let seconds = number.parse::<u64>().ok()?.checked_mul(unit)?;
        Some(Duration::from_secs(seconds))
    };
    let duration = spelled().ok_or("expected a duration such as \"90m\", \"6h\" or \"2d\"")?;
    if duration.is_zero() || duration > MAX_DURATION {
        return Err("expected a duration from 1s to 36500d");
    }
    Ok(duration)
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    const CONFIG: &str = r#"
        listen = "127.0.0.1:5000"
        external_url = "https://registry.example.com"

        [database]
        url_file = "database-url"

        [storage]
        endpoint = "https://s3.example.com"
        region = "us-east-1"
        bucket = "shelter"
        credentials_file = "s3-credentials"

        [auth]
        secret_file = "secret"
    "#;

    const DATABASE_URL: &str = "postgres://user:db-secret@db.example.com/shelter";

    const FALLBACK_URL: &str = "postgres://user:standby-secret@localhost/shelter";

    const SECRET: &str = "0123456789abcdef0123456789abcdef";

    const CREDENTIALS: &str =
        "[default]\naws_access_key_id = key-id\naws_secret_access_key = s3-secret\n";

    fn dir(config: &str) -> TempDir {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("config.toml"), config).unwrap();
        fs::write(dir.path().join("database-url"), format!("{DATABASE_URL}\n")).unwrap();
        fs::write(dir.path().join("s3-credentials"), CREDENTIALS).unwrap();
        fs::write(dir.path().join("secret"), format!("{SECRET}\n")).unwrap();
        dir
    }

    fn load(dir: &TempDir) -> Result<Config> {
        Config::load(&dir.path().join("config.toml"))
    }

    fn error(config: &str) -> String {
        format!("{:#}", load(&dir(config)).unwrap_err())
    }

    #[test]
    fn loads_the_file_and_its_secrets() {
        let config = load(&dir(CONFIG)).unwrap();
        assert_eq!(config.listen, "127.0.0.1:5000".parse().unwrap());
        assert_eq!(
            config.external_url.as_str(),
            "https://registry.example.com/"
        );
        assert!(config.metrics_listen.is_none());
        assert_eq!(config.database.url.expose(), DATABASE_URL);
        assert!(config.database.fallback_url.is_none());
        assert_eq!(config.storage.endpoint.as_str(), "https://s3.example.com/");
        assert_eq!(config.storage.region, "us-east-1");
        assert_eq!(config.storage.bucket, "shelter");
        let credentials = &config.storage.credentials;
        assert_eq!(credentials.access_key_id, "key-id");
        assert_eq!(credentials.secret_access_key.expose(), "s3-secret");
        assert_eq!(config.storage.part_size, 16 * 1024 * 1024);
        assert_eq!(config.max_concurrent_uploads, 16);
        assert!(config.trusted_proxies.is_empty());
        assert!(!config.proxy_protocol);
        assert_eq!(config.anonymous_requests_per_minute, 3000);
        assert_eq!(config.gc_grace, Duration::from_secs(6 * 60 * 60));
        assert_eq!(config.upload_ttl, Duration::from_secs(24 * 60 * 60));
        assert_eq!(config.scrub_sample, 0);
        assert_eq!(config.content_events_ttl, None);
        assert_eq!(config.change_events_ttl, None);
        assert_eq!(config.auth.secret.expose(), SECRET);
        assert!(config.auth.previous_secret.is_none());
        assert!(config.auth.principals_file.is_none());
        assert!(config.auth.oidc.is_none());
        assert!(config.ui.banner.is_none());
    }

    #[test]
    fn loads_the_development_configuration() {
        Config::load(Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/dev/config.toml"
        )))
        .unwrap();
    }

    #[test]
    fn loads_the_configuration_of_the_compose_example() {
        let example = include_str!("../examples/compose/shelter/config.toml");
        let config = load(&dir(example)).unwrap();
        assert_eq!(config.listen, "0.0.0.0:5000".parse().unwrap());
        assert!(config.auth.principals_file.is_some());
    }

    #[test]
    fn loads_the_example_configuration() {
        let example = include_str!("../examples/config.toml");
        let config = load(&dir(example)).unwrap();
        assert_eq!(config.auth.secret.expose(), SECRET);
        assert!(config.metrics_listen.is_none());
        assert!(config.auth.oidc.is_none());
    }

    #[test]
    fn documents_the_defaults_in_the_example_configuration() {
        let example = include_str!("../examples/config.toml");
        let is_setting = |text: &str| {
            text.starts_with('[')
                || text.split_once(" = ").is_some_and(|(key, _)| {
                    !key.is_empty() && key.chars().all(|c| c.is_ascii_lowercase() || c == '_')
                })
        };
        let every_setting: String = example
            .lines()
            .map(|line| match line.strip_prefix("# ") {
                Some(text) if is_setting(text) => format!("{text}\n"),
                _ => format!("{line}\n"),
            })
            .collect();
        let files = dir(&every_setting);
        fs::write(files.path().join("database-url.fallback"), FALLBACK_URL).unwrap();
        fs::write(files.path().join("secret.previous"), SECRET.repeat(2)).unwrap();
        fs::write(
            files.path().join("oidc-credentials.json"),
            r#"{"client_id": "registry", "client_secret": "oidc-secret"}"#,
        )
        .unwrap();

        let every = load(&files).unwrap();
        assert!(every.metrics_listen.is_some());
        assert!(every.database.fallback_url.is_some());
        assert!(every.content_events_ttl.is_some());
        assert!(every.change_events_ttl.is_some());
        assert!(!every.trusted_proxies.is_empty());
        assert!(every.auth.previous_secret.is_some());
        assert!(every.auth.principals_file.is_some());
        assert!(every.auth.oidc.is_some());
        assert!(every.ui.banner.is_some());

        let defaults = load(&dir(example)).unwrap();
        assert_eq!(every.proxy_protocol, defaults.proxy_protocol);
        assert_eq!(
            every.max_concurrent_uploads,
            defaults.max_concurrent_uploads
        );
        assert_eq!(
            every.anonymous_requests_per_minute,
            defaults.anonymous_requests_per_minute
        );
        assert_eq!(every.gc_grace, defaults.gc_grace);
        assert_eq!(every.upload_ttl, defaults.upload_ttl);
        assert_eq!(every.scrub_sample, defaults.scrub_sample);
        assert_eq!(every.storage.part_size, defaults.storage.part_size);
    }

    #[test]
    fn reads_the_url_of_the_database_to_fall_back_to() {
        let config = CONFIG.replace(
            "url_file = \"database-url\"",
            "url_file = \"database-url\"\nfallback_url_file = \"fallback\"",
        );
        let dir = dir(&config);
        fs::write(dir.path().join("fallback"), format!("{FALLBACK_URL}\n")).unwrap();
        let database = load(&dir).unwrap().database;
        assert_eq!(database.url.expose(), DATABASE_URL);
        assert_eq!(database.fallback_url.unwrap().expose(), FALLBACK_URL);
        assert!(!format!("{:?}", load(&dir).unwrap()).contains("standby-secret"));

        fs::write(dir.path().join("fallback"), "\n").unwrap();
        let error = format!("{:#}", load(&dir).unwrap_err());
        assert!(error.contains("fallback is empty"), "{error}");
        fs::remove_file(dir.path().join("fallback")).unwrap();
        let error = format!("{:#}", load(&dir).unwrap_err());
        assert!(error.contains("fallback"), "{error}");
    }

    #[test]
    fn keeps_secrets_out_of_debug_output() {
        let output = format!("{:?}", load(&dir(CONFIG)).unwrap());
        assert!(output.contains("key-id"), "{output}");
        assert!(!output.contains("db-secret"), "{output}");
        assert!(!output.contains("s3-secret"), "{output}");
        assert!(!output.contains(SECRET), "{output}");
    }

    #[test]
    fn takes_an_absolute_secret_path_as_it_is() {
        let secrets = TempDir::new().unwrap();
        let url_file = secrets.path().join("url");
        fs::write(&url_file, "postgres://elsewhere.example.com/shelter").unwrap();
        let config = CONFIG.replace("database-url", url_file.to_str().unwrap());
        assert_eq!(
            load(&dir(&config)).unwrap().database.url.expose(),
            "postgres://elsewhere.example.com/shelter"
        );
    }

    #[test]
    fn rejects_an_unknown_key() {
        let config = CONFIG.replace("listen =", "listne =");
        assert!(error(&config).contains("unknown field `listne`"));
        let config = format!("{CONFIG}\nsecret_fiel = \"secret\"\n");
        assert!(error(&config).contains("unknown field `secret_fiel`"));
    }

    #[test]
    fn rejects_an_external_url_that_is_not_bare() {
        for url in [
            "https://registry.example.com/registry",
            "https://registry.example.com/?a=b",
            "https://user@registry.example.com",
            "ftp://registry.example.com",
            "registry.example.com",
        ] {
            let config = CONFIG.replace("https://registry.example.com", url);
            assert!(load(&dir(&config)).is_err(), "{url}");
        }
    }

    #[test]
    fn reads_the_address_of_the_metrics() {
        let config = format!("metrics_listen = \"127.0.0.1:9090\"\n{CONFIG}");
        assert_eq!(
            load(&dir(&config)).unwrap().metrics_listen,
            Some("127.0.0.1:9090".parse().unwrap())
        );
        let config = format!("metrics_listen = \"localhost\"\n{CONFIG}");
        assert!(error(&config).contains("invalid socket address"));
    }

    #[test]
    fn reads_the_number_of_uploads_at_a_time() {
        let uploads = |value: &str| {
            let config = format!("max_concurrent_uploads = {value}\n{CONFIG}");
            load(&dir(&config)).map(|config| config.max_concurrent_uploads)
        };
        assert_eq!(uploads("1").unwrap(), 1);
        assert_eq!(uploads("64").unwrap(), 64);
        for value in ["0", "-1", "1.5", "\"16\"", "4294967296"] {
            assert!(uploads(value).is_err(), "{value}");
        }
    }

    #[test]
    fn reads_the_trusted_proxies() {
        let proxies = |value: &str| {
            let config = format!("trusted_proxies = {value}\n{CONFIG}");
            load(&dir(&config)).map(|config| config.trusted_proxies)
        };
        let ranges = proxies(r#"["127.0.0.1", "10.0.0.0/8", "fd00::/8"]"#).unwrap();
        let expected = ["127.0.0.1/32", "10.0.0.0/8", "fd00::/8"];
        assert_eq!(ranges, expected.map(|range| range.parse().unwrap()));
        assert!(proxies("[]").unwrap().is_empty());
        for value in [
            r#"["10.0.0.1/8"]"#,
            r#"["proxy"]"#,
            r#""10.0.0.0/8""#,
            "[10]",
        ] {
            assert!(proxies(value).is_err(), "{value}");
        }
    }

    #[test]
    fn takes_the_proxy_protocol_from_trusted_proxies_only() {
        let config = format!("proxy_protocol = true\n{CONFIG}");
        let error = error(&config);
        assert!(
            error.contains("proxy_protocol needs trusted_proxies"),
            "{error}"
        );
        let config = format!("trusted_proxies = [\"10.0.0.0/8\"]\n{config}");
        assert!(load(&dir(&config)).unwrap().proxy_protocol);
    }

    #[test]
    fn reads_the_limit_on_anonymous_requests() {
        let limit = |value: &str| {
            let config = format!("anonymous_requests_per_minute = {value}\n{CONFIG}");
            load(&dir(&config)).map(|config| config.anonymous_requests_per_minute)
        };
        assert_eq!(limit("1").unwrap(), 1);
        assert_eq!(limit("60000").unwrap(), 60_000);
        for value in ["0", "-1", "1.5", "\"600\""] {
            assert!(limit(value).is_err(), "{value}");
        }
    }

    #[test]
    fn reads_the_grace_period_of_garbage_collection() {
        let grace = |value: &str| {
            let config = format!("gc_grace = {value}\n{CONFIG}");
            load(&dir(&config)).map(|config| config.gc_grace)
        };
        assert_eq!(grace("\"90s\"").unwrap(), Duration::from_secs(90));
        assert_eq!(grace("\"30m\"").unwrap(), Duration::from_secs(30 * 60));
        assert_eq!(grace("\"12 h\"").unwrap(), Duration::from_secs(12 * 3600));
        assert_eq!(grace("\"2d\"").unwrap(), Duration::from_secs(2 * 86400));
        assert_eq!(
            grace("\"36500d\"").unwrap(),
            Duration::from_secs(36500 * 86400)
        );
        for value in [
            "\"0s\"",
            "\"36501d\"",
            "\"6\"",
            "\"6H\"",
            "\"1.5h\"",
            "\"-6h\"",
            "\"1h30m\"",
            "\"\"",
            "6",
        ] {
            assert!(grace(value).is_err(), "{value}");
        }
    }

    #[test]
    fn reads_how_long_an_upload_may_idle() {
        let ttl = |value: &str| {
            let config = format!("upload_ttl = {value}\n{CONFIG}");
            load(&dir(&config)).map(|config| config.upload_ttl)
        };
        assert_eq!(ttl("\"45m\"").unwrap(), Duration::from_secs(45 * 60));
        assert_eq!(ttl("\"7d\"").unwrap(), Duration::from_secs(7 * 86400));
        for value in ["\"0s\"", "\"24\"", "24", "\"1 day\""] {
            assert!(ttl(value).is_err(), "{value}");
        }
    }

    #[test]
    fn reads_how_long_the_history_keeps_events() {
        for setting in ["content_events_ttl", "change_events_ttl"] {
            let ttl = |value: &str| {
                let config = format!("{setting} = {value}\n{CONFIG}");
                load(&dir(&config))
                    .map(|config| (config.content_events_ttl, config.change_events_ttl))
            };
            let (content, changes) = ttl("\"90d\"").unwrap();
            let expected = Some(Duration::from_secs(90 * 86400));
            if setting == "content_events_ttl" {
                assert_eq!((content, changes), (expected, None));
            } else {
                assert_eq!((content, changes), (None, expected));
            }
            for value in ["\"0d\"", "\"90\"", "90", "\"1y\"", "\"\""] {
                assert!(ttl(value).is_err(), "{setting} = {value}");
            }
        }
    }

    #[test]
    fn reads_the_number_of_blobs_a_scrub_hashes_again() {
        let sample = |value: &str| {
            let config = format!("scrub_sample = {value}\n{CONFIG}");
            load(&dir(&config)).map(|config| config.scrub_sample)
        };
        assert_eq!(sample("0").unwrap(), 0);
        assert_eq!(sample("100").unwrap(), 100);
        for value in ["-1", "1.5", "\"100\"", "4294967296"] {
            assert!(sample(value).is_err(), "{value}");
        }
    }

    #[test]
    fn reads_the_part_size() {
        let part_size = |value: &str| {
            let part_size =
                format!("credentials_file = \"s3-credentials\"\npart_size = \"{value}\"");
            let config = CONFIG.replace("credentials_file = \"s3-credentials\"", &part_size);
            load(&dir(&config)).map(|config| config.storage.part_size)
        };
        assert_eq!(part_size("5MiB").unwrap(), 5 * 1024 * 1024);
        assert_eq!(part_size("64 MiB").unwrap(), 64 * 1024 * 1024);
        assert_eq!(part_size("20MB").unwrap(), 20_000_000);
        assert_eq!(part_size("4GiB").unwrap(), 4 * 1024 * 1024 * 1024);
        assert_eq!(part_size("5115MiB").unwrap(), 5115 * 1024 * 1024);
        for value in ["5MB", "5GiB", "16", "16mib", "1.5GiB", "-16MiB", ""] {
            assert!(part_size(value).is_err(), "{value}");
        }
    }

    #[test]
    fn spells_a_duration_and_a_size_as_a_setting_does() {
        let duration =
            |seconds| serde_json::to_value(SpelledDuration(Duration::from_secs(seconds)));
        for (seconds, spelled) in [
            (90, "90s"),
            (5400, "90m"),
            (6 * 3600, "6h"),
            (86400, "24h"),
            (2 * 86400, "2d"),
            (36 * 3600, "36h"),
        ] {
            assert_eq!(duration(seconds).unwrap(), spelled);
            assert_eq!(parse_duration(spelled), Ok(Duration::from_secs(seconds)));
        }
        for (bytes, spelled) in [
            (16 * 1024 * 1024, "16MiB"),
            (4 * 1024 * 1024 * 1024, "4GiB"),
            (20_000_000, "20MB"),
            (3072, "3KiB"),
            (1500, "1500B"),
        ] {
            assert_eq!(serde_json::to_value(SpelledSize(bytes)).unwrap(), spelled);
            assert_eq!(parse_size(spelled), Some(bytes));
        }
    }

    #[test]
    fn reads_the_previous_secret() {
        let dir = dir(&format!("{CONFIG}previous_secret_file = \"previous\"\n"));
        let previous = "fedcba9876543210fedcba9876543210";
        fs::write(dir.path().join("previous"), previous).unwrap();
        let auth = load(&dir).unwrap().auth;
        assert_eq!(auth.secret.expose(), SECRET);
        assert_eq!(auth.previous_secret.unwrap().expose(), previous);
        fs::remove_file(dir.path().join("previous")).unwrap();
        assert!(format!("{:#}", load(&dir).unwrap_err()).contains("previous"));
    }

    #[test]
    fn takes_the_principals_file_from_the_directory_of_the_config() {
        let dir = dir(&format!("{CONFIG}principals_file = \"principals.toml\"\n"));
        let path = load(&dir).unwrap().auth.principals_file.unwrap();
        assert_eq!(path, dir.path().join("principals.toml"));
    }

    const OIDC: &str = "[auth.oidc]\nissuer = \"https://auth.example.com\"\n\
                        credentials_file = \"oidc-credentials.json\"\n";

    const OIDC_CREDENTIALS: &str = r#"{"client_id": "shelter", "client_secret": "oidc-secret"}"#;

    fn oidc(section: &str, credentials: &str) -> Result<Oidc> {
        let dir = dir(&format!("{CONFIG}{section}"));
        fs::write(dir.path().join("oidc-credentials.json"), credentials).unwrap();
        load(&dir).map(|config| config.auth.oidc.unwrap())
    }

    #[test]
    fn reads_the_oidc_provider_and_its_credentials() {
        let provider = oidc(OIDC, OIDC_CREDENTIALS).unwrap();
        assert_eq!(provider.issuer, "https://auth.example.com");
        assert_eq!(provider.client_id, "shelter");
        assert_eq!(provider.client_secret.expose(), "oidc-secret");
        assert_eq!(provider.bootstrap_admin, None);
        assert!(!format!("{provider:?}").contains("oidc-secret"));

        let section = format!("{OIDC}bootstrap_admin = \"admin@example.com\"\n");
        let section = section.replace("auth.example.com\"", "auth.example.com/realms/main/\"");
        let provider = oidc(&section, OIDC_CREDENTIALS).unwrap();
        assert_eq!(provider.issuer, "https://auth.example.com/realms/main/");
        assert_eq!(
            provider.bootstrap_admin.as_deref(),
            Some("admin@example.com")
        );
    }

    #[test]
    fn rejects_an_oidc_section_it_cannot_use() {
        for issuer in [
            "auth.example.com",
            "ftp://auth.example.com",
            "https://auth.example.com?realm=main",
            "https://auth.example.com#main",
            "",
        ] {
            let section = OIDC.replace("https://auth.example.com", issuer);
            assert!(oidc(&section, OIDC_CREDENTIALS).is_err(), "{issuer}");
        }
        for section in [
            format!("{OIDC}bootstrap_admin = \"\"\n"),
            format!("{OIDC}client_id = \"shelter\"\n"),
            "[auth.oidc]\nissuer = \"https://auth.example.com\"\n".to_owned(),
        ] {
            assert!(oidc(&section, OIDC_CREDENTIALS).is_err(), "{section}");
        }
    }

    #[test]
    fn rejects_oidc_credentials_without_quoting_them() {
        for credentials in [
            "",
            "shelter:oidc-secret",
            r#"{"client_id": "shelter"}"#,
            r#"{"client_id": "", "client_secret": "oidc-secret"}"#,
            r#"{"client_id": "shelter", "client_secret": ""}"#,
            r#"{"client_id": "shelter", "client_secret": "oidc-secret", "oidc-secret": 1}"#,
            r#"{"client_id": "shelter", "client_secret": oidc-secret}"#,
        ] {
            let error = format!("{:#}", oidc(OIDC, credentials).unwrap_err());
            assert!(error.contains("oidc-credentials.json"), "{error}");
            assert!(!error.contains("oidc-secret"), "{error}");
        }
    }

    #[test]
    fn reads_the_banner_of_the_ui() {
        let banner = |section: &str| {
            let config = format!("{CONFIG}[ui]\n{section}\n");
            load(&dir(&config)).map(|config| config.ui.banner)
        };
        assert_eq!(banner("").unwrap(), None);
        assert_eq!(
            banner("banner = \"  Read-only until 11:00 UTC. \"").unwrap(),
            Some("Read-only until 11:00 UTC.".to_owned())
        );
        let lines =
            "banner = \"\"\"\nA demo: https://registry.example.com\n\nSign in as demo.\n\"\"\"";
        assert_eq!(
            banner(lines).unwrap(),
            Some("A demo: https://registry.example.com\n\nSign in as demo.".to_owned())
        );
        for section in [
            "banner = \"\"",
            "banner = \" \\n \"",
            "banner = 1",
            "banner = [\"a\"]",
            "title = \"shelter\"",
        ] {
            assert!(banner(section).is_err(), "{section}");
        }
    }

    #[test]
    fn rejects_a_short_secret() {
        let dir = dir(CONFIG);
        fs::write(dir.path().join("secret"), format!("{}\n", &SECRET[1..])).unwrap();
        let error = format!("{:#}", load(&dir).unwrap_err());
        assert!(error.contains("secret has fewer than 32 bytes"), "{error}");
    }

    #[test]
    fn reports_a_missing_or_empty_secret_file() {
        let dir = dir(CONFIG);
        fs::write(dir.path().join("database-url"), "\n").unwrap();
        assert!(format!("{:#}", load(&dir).unwrap_err()).contains("database-url is empty"));
        fs::remove_file(dir.path().join("database-url")).unwrap();
        assert!(format!("{:#}", load(&dir).unwrap_err()).contains("database-url"));
    }

    #[test]
    fn parses_the_default_profile_of_a_credentials_file() {
        let credentials = Credentials::parse(
            "# comment\n\
             [other]\n\
             aws_access_key_id = other-id\n\
             aws_secret_access_key = other-key\n\
             \n\
             [ default ]\n\
             ; comment\n\
             AWS_ACCESS_KEY_ID=id\n\
             aws_secret_access_key = key/with+signs==\n\
             region = us-east-1\n",
        )
        .unwrap();
        assert_eq!(credentials.access_key_id, "id");
        assert_eq!(credentials.secret_access_key.expose(), "key/with+signs==");
    }

    #[test]
    fn rejects_a_credentials_file_without_a_default_key() {
        for text in [
            "",
            "[other]\naws_access_key_id = id\naws_secret_access_key = key\n",
            "[default]\naws_access_key_id = id\n",
            "[default]\naws_access_key_id = id\naws_secret_access_key =\n",
            "aws_access_key_id = id\naws_secret_access_key = key\n",
        ] {
            assert!(Credentials::parse(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn does_not_quote_a_malformed_credentials_line() {
        let error = Credentials::parse("[default]\nsecret-without-a-name\n").unwrap_err();
        assert_eq!(error.to_string(), "line 2: expected `name = value`");
    }
}

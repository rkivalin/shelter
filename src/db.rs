//! The database: its schema and the connections to it, and the database to
//! fall back to while it doesn't answer.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use std::{fmt, io};

use anyhow::{Context, Result, anyhow, bail};
use sqlx::migrate::{Migrate, MigrateError, Migrator};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{ConnectOptions, Connection, PgConnection, PgExecutor, PgPool};
use tokio::time::{sleep, timeout};
use tracing::level_filters::LevelFilter;
use tracing::subscriber::{Interest, with_default};
use tracing::{Dispatch, Event, Metadata, Subscriber, dispatcher, info, span, warn};

use crate::config::{Database, Secret};

/// The migrations in `migrations/`. Applied in order, they create the
/// schema in an empty database and bring an older schema up to date.
pub static MIGRATOR: Migrator = sqlx::migrate!();

/// The oldest major version of PostgreSQL that shelter runs on. CI runs the
/// tests on it.
pub const OLDEST_POSTGRES: i32 = 15;

/// How often a background job that waits for a read-only database looks
/// whether it takes writes again.
pub const RECHECK: Duration = Duration::from_secs(10);

/// How often [`Db::follow`] asks the primary database whether it answers.
pub const PROBE_INTERVAL: Duration = Duration::from_secs(2);

/// How long [`Db::follow`] waits for the primary database to answer before
/// requests go to the fallback.
pub const PROBE_PATIENCE: Duration = Duration::from_secs(5);

/// What a client is told whose request needs a write that the database
/// doesn't take.
pub const READ_ONLY: &str =
    "the registry is read-only for now: it can't change what its database has";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// How long the pool uses a connection. An address that follows the
/// primary can come to lead to another server while the one it led to
/// still answers: the connections to that one are replaced within this
/// time.
const CONNECTION_LIFETIME: Duration = Duration::from_secs(5 * 60);

/// The table that sqlx keeps the applied migrations in.
const MIGRATIONS: &str = "_sqlx_migrations";

/// The target of what sqlx logs about a parameter of a URL that it doesn't
/// know, with its name and its value.
const URL_PARSER: &str = "sqlx_postgres::options::parse";

/// What PostgreSQL answers a write with in a read-only transaction.
const READ_ONLY_SQL_TRANSACTION: &str = "25006";

/// What PostgreSQL answers with about a table that doesn't exist.
const UNDEFINED_TABLE: &str = "42P01";

/// What PostgreSQL answers with when it is shutting down or starting up.
const SHUTTING_DOWN_OR_STARTING: [&str; 3] = ["57P01", "57P02", "57P03"];

/// The class of the codes of connection exceptions.
const CONNECTION_EXCEPTION: &str = "08";

/// The connections to the database of the registry, the primary, and to
/// the one to fall back to while the primary doesn't answer, if there is
/// one.
///
/// Requests and jobs take their connections from [`pool`](Self::pool),
/// which is the primary's unless [`follow`](Self::follow) has turned to the
/// fallback. A clone shares the pools and the turn.
#[derive(Clone)]
pub struct Db(Arc<Databases>);

struct Databases {
    primary: PgPool,
    fallback: Option<Fallback>,
}

struct Fallback {
    pool: PgPool,
    /// Whether requests go to the fallback.
    in_use: AtomicBool,
    /// How many times requests went to the fallback.
    turns: AtomicU64,
}

impl Db {
    /// The pool of the database in use.
    pub fn pool(&self) -> &PgPool {
        match &self.0.fallback {
            Some(fallback) if fallback.in_use.load(Ordering::Relaxed) => &fallback.pool,
            _ => &self.0.primary,
        }
    }

    /// The pool of the fallback database, if there is one.
    pub fn fallback(&self) -> Option<&PgPool> {
        let fallback = self.0.fallback.as_ref();
        fallback.map(|fallback| &fallback.pool)
    }

    /// Whether requests go to the fallback database.
    pub fn on_fallback(&self) -> bool {
        let fallback = self.0.fallback.as_ref();
        fallback.is_some_and(|fallback| fallback.in_use.load(Ordering::Relaxed))
    }

    /// How many times requests have gone to the fallback database since
    /// the start, which counts if it began there.
    pub fn fallbacks(&self) -> u64 {
        let fallback = self.0.fallback.as_ref();
        fallback.map_or(0, |fallback| fallback.turns.load(Ordering::Relaxed))
    }

    /// Sends requests to the fallback database while the primary doesn't
    /// answer, and back to the primary once it does. It asks the primary
    /// every `interval`, on a connection of its own, and gives it
    /// `patience` to answer. A primary that answers but is read-only
    /// counts as one that answers.
    ///
    /// Returns at once without a fallback, and else runs for as long as it
    /// is polled.
    pub async fn follow(&self, interval: Duration, patience: Duration) {
        let Some(fallback) = &self.0.fallback else {
            return;
        };
        let options = self.0.primary.connect_options();
        let mut probe = None;
        loop {
            sleep(interval).await;
            let answer = match timeout(patience, ask(&mut probe, &options)).await {
                Ok(answer) => answer.map_err(|err| err.to_string()),
                Err(_) => Err(format!("no answer within {} ms", patience.as_millis())),
            };
            let on_fallback = fallback.in_use.load(Ordering::Relaxed);
            match answer {
                Ok(()) if on_fallback => {
                    fallback.in_use.store(false, Ordering::Relaxed);
                    info!("the primary database answers again: requests go to it");
                }
                Err(cause) if !on_fallback => {
                    fallback.in_use.store(true, Ordering::Relaxed);
                    fallback.turns.fetch_add(1, Ordering::Relaxed);
                    warn!(
                        cause,
                        "the primary database doesn't answer: requests go to the fallback \
                         database until it does"
                    );
                }
                _ => {}
            }
        }
    }
}

impl fmt::Debug for Db {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Db")
            .field("fallback", &self.0.fallback.is_some())
            .field("on_fallback", &self.on_fallback())
            .finish_non_exhaustive()
    }
}

/// A registry with one database, whose connections `pool` has, and no
/// fallback.
impl From<PgPool> for Db {
    fn from(pool: PgPool) -> Self {
        Self(Arc::new(Databases {
            primary: pool,
            fallback: None,
        }))
    }
}

/// Asks the server that `options` lead to whether it answers, on `probe`:
/// a connection that it opens when there is none, or when the one there
/// is doesn't answer or has been used for [`CONNECTION_LIFETIME`].
async fn ask(
    probe: &mut Option<(PgConnection, Instant)>,
    options: &PgConnectOptions,
) -> sqlx::Result<()> {
    if let Some((mut connection, opened)) = probe.take() {
        if opened.elapsed() >= CONNECTION_LIFETIME {
            connection.close().await.ok();
        } else if connection.ping().await.is_ok() {
            *probe = Some((connection, opened));
            return Ok(());
        }
    }
    let mut connection = options.connect().await?;
    connection.ping().await?;
    *probe = Some((connection, Instant::now()));
    Ok(())
}

/// Connects to the database, brings its schema up to date and returns the
/// connections to it. Instances that start together take turns to
/// migrate. A PostgreSQL older than [`OLDEST_POSTGRES`] and a schema that
/// a newer version of shelter has migrated are errors.
///
/// A read-only database can't be migrated: its schema has to be up to
/// date already, and anything else is an error.
///
/// With a fallback database, a primary that doesn't answer is no error:
/// the fallback is taken in its place as long as it doesn't answer. Any
/// other error of the primary is one all the same.
pub async fn connect(database: &Database) -> Result<Db> {
    let (primary, fallback) = both_options(database)?;
    let Some(fallback) = fallback else {
        prepare(&primary).await?;
        return Ok(Db::from(pool(primary)));
    };
    let in_use = match prepare(&primary).await {
        Ok(()) => false,
        Err(err) if unanswered(&err) => {
            warn!(
                cause = format!("{err:#}"),
                "the primary database doesn't answer: requests go to the fallback database \
                 until it does"
            );
            prepare(&fallback)
                .await
                .context("starting on the fallback database")?;
            true
        }
        Err(err) => return Err(err),
    };
    Ok(Db(Arc::new(Databases {
        primary: pool(primary),
        fallback: Some(Fallback {
            pool: pool(fallback),
            in_use: AtomicBool::new(in_use),
            turns: AtomicU64::new(in_use.into()),
        }),
    })))
}

/// Checks the URLs of `database` as [`connect`] does, without connecting.
pub fn check(database: &Database) -> Result<()> {
    both_options(database).map(drop)
}

/// The options that the URL of the primary and the one of the fallback, if
/// there is one, stand for.
fn both_options(database: &Database) -> Result<(PgConnectOptions, Option<PgConnectOptions>)> {
    let primary = options(&database.url, "the database URL")?;
    let fallback = database.fallback_url.as_ref();
    let fallback = fallback.map(|url| options(url, "the URL of the fallback database"));
    Ok((primary, fallback.transpose()?))
}

/// The options that `url` stands for. `name` is what the log calls it.
fn options(url: &Secret, name: &str) -> Result<PgConnectOptions> {
    let (options, unknown) = parse(url.expose());
    match unknown {
        0 => {}
        1 => warn!("{name} has an unknown parameter, which is ignored"),
        _ => warn!("{name} has {unknown} unknown parameters, which are ignored"),
    }
    options.with_context(|| format!("reading {name}"))
}

/// Parses `url`, and also returns how many of its parameters sqlx doesn't
/// know. What sqlx logs about those has their names and values. Either may
/// be part of a secret, the name where a password in the URL isn't
/// percent-encoded, so none of it gets to the log.
fn parse(url: &str) -> (sqlx::Result<PgConnectOptions>, usize) {
    let unknown = Arc::new(AtomicUsize::new(0));
    let log = ParserLog {
        unknown: unknown.clone(),
        log: dispatcher::get_default(Dispatch::clone),
    };
    let options = with_default(log, || url.parse());
    (options, unknown.load(Ordering::Relaxed))
}

/// Takes the events of sqlx's [`URL_PARSER`] out of the log and counts them
/// in `unknown`. Everything else goes on to `log`.
struct ParserLog {
    unknown: Arc<AtomicUsize>,
    log: Dispatch,
}

fn of_url_parser(metadata: &Metadata<'_>) -> bool {
    metadata.target() == URL_PARSER
}

/// tracing caches for the whole process what the subscribers answer about
/// their interest and their level, also once they are gone, so the answers
/// here are those of `log` wherever they can be.
impl Subscriber for ParserLog {
    fn register_callsite(&self, metadata: &'static Metadata<'static>) -> Interest {
        if of_url_parser(metadata) {
            Interest::always()
        } else {
            self.log.register_callsite(metadata)
        }
    }

    fn max_level_hint(&self) -> Option<LevelFilter> {
        Some(LevelFilter::current().max(LevelFilter::WARN))
    }

    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        of_url_parser(metadata) || self.log.enabled(metadata)
    }

    fn event(&self, event: &Event<'_>) {
        if of_url_parser(event.metadata()) {
            self.unknown.fetch_add(1, Ordering::Relaxed);
        } else {
            self.log.event(event);
        }
    }

    fn new_span(&self, span: &span::Attributes<'_>) -> span::Id {
        self.log.new_span(span)
    }

    fn record(&self, span: &span::Id, values: &span::Record<'_>) {
        self.log.record(span, values);
    }

    fn record_follows_from(&self, span: &span::Id, follows: &span::Id) {
        self.log.record_follows_from(span, follows);
    }

    fn enter(&self, span: &span::Id) {
        self.log.enter(span);
    }

    fn exit(&self, span: &span::Id) {
        self.log.exit(span);
    }

    fn clone_span(&self, span: &span::Id) -> span::Id {
        self.log.clone_span(span)
    }

    fn try_close(&self, span: span::Id) -> bool {
        self.log.try_close(span)
    }
}

fn pool(options: PgConnectOptions) -> PgPool {
    let pool = PgPoolOptions::new().max_lifetime(CONNECTION_LIFETIME);
    pool.connect_lazy_with(options)
}

/// Whether `err` comes of a database that didn't answer: one that couldn't
/// be reached or that was shutting down or starting up.
fn unanswered(err: &anyhow::Error) -> bool {
    let unanswered = |err: &sqlx::Error| match err {
        sqlx::Error::Io(_) | sqlx::Error::PoolTimedOut => true,
        err => code(err).is_some_and(|code| {
            code.starts_with(CONNECTION_EXCEPTION)
                || SHUTTING_DOWN_OR_STARTING.contains(&code.as_str())
        }),
    };
    err.chain()
        .filter_map(|cause| cause.downcast_ref::<sqlx::Error>())
        .any(unanswered)
}

/// Checks the server that `options` lead to and the schema of its
/// database, and brings the schema up to date if the database takes
/// writes.
async fn prepare(options: &PgConnectOptions) -> Result<()> {
    let connection = timeout(CONNECT_TIMEOUT, options.connect()).await;
    let connection = connection.unwrap_or_else(|_| {
        let message = format!("no answer within {} s", CONNECT_TIMEOUT.as_secs());
        Err(sqlx::Error::Io(io::Error::new(
            io::ErrorKind::TimedOut,
            message,
        )))
    });
    let mut connection = connection.context("connecting to the database")?;
    let server = sqlx::query!(
        r#"SELECT current_setting('server_version') AS "version!",
                  current_setting('server_version_num')::int AS "number!""#
    )
    .fetch_one(&mut connection)
    .await
    .context("querying the database")?;
    info!(version = server.version, "connected to PostgreSQL");
    supported(&server.version, server.number)?;
    let read_only = read_only(&mut connection).await;
    if read_only.context("querying the database")? {
        verify(&mut connection).await?;
        warn!("the database is read-only: until it takes writes, so is the registry");
    } else {
        migrate(&mut connection).await?;
    }
    connection.close().await.ok();
    Ok(())
}

/// Whether the database refuses writes: it is a hot standby, or one whose
/// transactions are read-only unless they say otherwise.
pub async fn read_only(db: impl PgExecutor<'_>) -> sqlx::Result<bool> {
    sqlx::query_scalar!(r#"SELECT current_setting('transaction_read_only') = 'on' AS "read_only!""#)
        .fetch_one(db)
        .await
}

/// Whether `err` is what a read-only database answered a write with.
pub fn refused_write(err: &anyhow::Error) -> bool {
    err.chain()
        .filter_map(|cause| cause.downcast_ref::<sqlx::Error>())
        .any(|cause| code(cause).as_deref() == Some(READ_ONLY_SQL_TRANSACTION))
}

/// Returns once the database takes writes: at once unless it is
/// read-only, and then when a look every `recheck` finds that it no
/// longer is. `job` is who waits, for the log.
///
/// A database that doesn't answer isn't waited for, unless it was
/// read-only before: whoever goes on finds out what is wrong with it. The
/// database is the one in use at each look, so a job waits while the
/// fallback is in use if it is read-only.
pub async fn writable(db: &Db, job: &str, recheck: Duration) {
    let mut waiting = false;
    loop {
        match read_only(db.pool()).await {
            Ok(false) => break,
            Err(_) if !waiting => break,
            Ok(true) | Err(_) => {}
        }
        if !waiting {
            info!(job, "the database is read-only: the job waits");
            waiting = true;
        }
        sleep(recheck).await;
    }
    if waiting {
        info!(job, "the database takes writes again: the job goes on");
    }
}

/// Refuses a server whose `server_version_num` is `number` if it is older
/// than [`OLDEST_POSTGRES`]. `version` is its `server_version`, for the
/// message.
fn supported(version: &str, number: i32) -> Result<()> {
    if number / 10000 < OLDEST_POSTGRES {
        bail!(
            "PostgreSQL {version} is too old: shelter needs PostgreSQL {OLDEST_POSTGRES} or later"
        );
    }
    Ok(())
}

fn code(err: &sqlx::Error) -> Option<String> {
    let code = err.as_database_error()?.code()?;
    Some(code.into_owned())
}

async fn migrate(connection: &mut PgConnection) -> Result<()> {
    // sqlx creates its own table with IF NOT EXISTS, which PostgreSQL answers
    // with a notice on every start but the first.
    sqlx::query!("SET client_min_messages = warning")
        .execute(&mut *connection)
        .await
        .context("migrating the database")?;
    MIGRATOR.run(connection).await.map_err(|err| match err {
        MigrateError::VersionMissing(version) => newer(version),
        err => anyhow!(err).context("migrating the database"),
    })?;
    let schema = MIGRATOR.iter().map(|migration| migration.version).max();
    info!(schema, "the database schema is up to date");
    Ok(())
}

/// Checks that a database that can't be migrated has the schema of this
/// version of shelter.
async fn verify(connection: &mut PgConnection) -> Result<()> {
    let applied = match connection.list_applied_migrations(MIGRATIONS).await {
        Ok(applied) => applied,
        Err(MigrateError::Execute(err)) if code(&err).as_deref() == Some(UNDEFINED_TABLE) => {
            Vec::new()
        }
        Err(err) => return Err(anyhow!(err).context("reading the schema of the database")),
    };
    let known = |version| MIGRATOR.iter().any(|known| known.version == version);
    if let Some(unknown) = applied.iter().find(|applied| !known(applied.version)) {
        return Err(newer(unknown.version));
    }
    for migration in MIGRATOR.iter() {
        let version = migration.version;
        match applied.iter().find(|applied| applied.version == version) {
            Some(applied) if applied.checksum == migration.checksum => {}
            Some(_) => {
                return Err(anyhow!(MigrateError::VersionMismatch(version))
                    .context("reading the schema of the database"));
            }
            None => bail!(
                "the database is read-only and its schema is not up to date: \
                 it lacks migration {version}, which shelter can't apply there"
            ),
        }
    }
    let dirty = connection.dirty_version(MIGRATIONS).await;
    if let Some(version) = dirty.context("reading the schema of the database")? {
        return Err(
            anyhow!(MigrateError::Dirty(version)).context("reading the schema of the database")
        );
    }
    let schema = MIGRATOR.iter().map(|migration| migration.version).max();
    info!(schema, "the database schema is up to date");
    Ok(())
}

fn newer(version: i64) -> anyhow::Error {
    anyhow!(
        "the database was migrated by a newer version of shelter: \
         this one doesn't know migration {version}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_a_postgresql_older_than_the_oldest_supported() {
        let err = supported("14.20 (Debian 14.20-1.pgdg13+1)", 140020).unwrap_err();
        assert_eq!(
            err.to_string(),
            "PostgreSQL 14.20 (Debian 14.20-1.pgdg13+1) is too old: \
             shelter needs PostgreSQL 15 or later"
        );
        supported("9.6.24", 90624).unwrap_err();
    }

    #[test]
    fn counts_the_unknown_parameters_of_a_url_without_a_subscriber() {
        let url = "postgres://shelter:secret@db.example.com/shelter\
                   ?passwrd=example-value&sslmode=disable&sslpasword=example-value";
        url.parse::<PgConnectOptions>().unwrap();
        for _ in 0..2 {
            let (options, unknown) = parse(url);
            assert_eq!(options.unwrap().get_host(), "db.example.com");
            assert_eq!(
                unknown, 2,
                "`ParserLog` takes the events of {URL_PARSER}, also after a parse without it, \
                 when tracing has cached that nothing does"
            );
        }
    }

    #[test]
    fn tells_a_database_that_does_not_answer_from_other_failures() {
        let refused = io::Error::new(io::ErrorKind::ConnectionRefused, "connection refused");
        let refused = anyhow!(sqlx::Error::Io(refused)).context("connecting to the database");
        assert!(unanswered(&refused));
        assert!(unanswered(&anyhow!(sqlx::Error::PoolTimedOut)));
        assert!(!unanswered(&anyhow!(sqlx::Error::RowNotFound)));
        assert!(!unanswered(&anyhow!("connection refused")));
    }

    #[test]
    fn takes_the_oldest_supported_postgresql_and_any_later() {
        supported("15.0", 150000).unwrap();
        supported("15.20", 150020).unwrap();
        supported("18.7", 180007).unwrap();
        supported("19devel", 190000).unwrap();
    }
}

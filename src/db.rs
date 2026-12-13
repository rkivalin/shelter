//! The database: its schema and the connections to it.

use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use sqlx::migrate::{Migrate, MigrateError, Migrator};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{ConnectOptions, Connection, PgConnection, PgExecutor, PgPool};
use tokio::time::{sleep, timeout};
use tracing::{info, warn};

use crate::config::Database;

/// The migrations in `migrations/`. Applied in order, they create the
/// schema in an empty database and bring an older schema up to date.
pub static MIGRATOR: Migrator = sqlx::migrate!();

/// The oldest major version of PostgreSQL that shelter runs on. CI runs the
/// tests on it.
pub const OLDEST_POSTGRES: i32 = 15;

/// How often a background job that waits for a read-only database looks
/// whether it takes writes again.
pub const RECHECK: Duration = Duration::from_secs(10);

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

/// What PostgreSQL answers a write with in a read-only transaction.
const READ_ONLY_SQL_TRANSACTION: &str = "25006";

/// What PostgreSQL answers with about a table that doesn't exist.
const UNDEFINED_TABLE: &str = "42P01";

/// Connects to the database, brings its schema up to date and returns a
/// pool of connections to it. Instances that start together take turns to
/// migrate. A PostgreSQL older than [`OLDEST_POSTGRES`] and a schema that
/// a newer version of shelter has migrated are errors.
///
/// A read-only database can't be migrated: its schema has to be up to
/// date already, and anything else is an error.
pub async fn connect(database: &Database) -> Result<PgPool> {
    let options: PgConnectOptions = database
        .url
        .expose()
        .parse()
        .context("reading the database URL")?;
    let mut connection = match timeout(CONNECT_TIMEOUT, options.connect()).await {
        Ok(connection) => connection.context("connecting to the database")?,
        Err(_) => bail!("connecting to the database took too long"),
    };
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

    let pool = PgPoolOptions::new().max_lifetime(CONNECTION_LIFETIME);
    Ok(pool.connect_lazy_with(options))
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
/// read-only before: whoever goes on finds out what is wrong with it.
pub async fn writable(db: &PgPool, job: &str, recheck: Duration) {
    let mut waiting = false;
    loop {
        match read_only(db).await {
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
    fn takes_the_oldest_supported_postgresql_and_any_later() {
        supported("15.0", 150000).unwrap();
        supported("15.20", 150020).unwrap();
        supported("18.7", 180007).unwrap();
        supported("19devel", 190000).unwrap();
    }
}

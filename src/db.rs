//! The database: its schema and the connections to it.

use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use sqlx::migrate::{MigrateError, Migrator};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{ConnectOptions, Connection, PgConnection, PgPool};
use tokio::time::timeout;
use tracing::info;

use crate::config::Database;

/// The migrations in `migrations/`. Applied in order, they create the
/// schema in an empty database and bring an older schema up to date.
pub static MIGRATOR: Migrator = sqlx::migrate!();

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Connects to the database, brings its schema up to date and returns a
/// pool of connections to it. Instances that start together take turns to
/// migrate. A schema that a newer version of shelter has migrated is an
/// error.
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
    let version = sqlx::query_scalar!(r#"SELECT current_setting('server_version') AS "version!""#)
        .fetch_one(&mut connection)
        .await
        .context("querying the database")?;
    info!(version, "connected to PostgreSQL");
    migrate(&mut connection).await?;
    connection.close().await.ok();

    Ok(PgPoolOptions::new().connect_lazy_with(options))
}

async fn migrate(connection: &mut PgConnection) -> Result<()> {
    // sqlx creates its own table with IF NOT EXISTS, which PostgreSQL answers
    // with a notice on every start but the first.
    sqlx::query!("SET client_min_messages = warning")
        .execute(&mut *connection)
        .await
        .context("migrating the database")?;
    MIGRATOR.run(connection).await.map_err(|err| match err {
        MigrateError::VersionMissing(version) => anyhow!(
            "the database was migrated by a newer version of shelter: \
             this one doesn't know migration {version}"
        ),
        err => anyhow!(err).context("migrating the database"),
    })?;
    let schema = MIGRATOR.iter().map(|migration| migration.version).max();
    info!(schema, "the database schema is up to date");
    Ok(())
}

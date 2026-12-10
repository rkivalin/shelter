use shelter::db::{MIGRATOR, connect};
use sqlx::migrate::{Migration, MigrationType, Migrator};
use sqlx::{PgPool, SqlSafeStr};

use crate::common::dev_config;

#[sqlx::test(migrations = false)]
async fn creates_the_schema_in_an_empty_database(db: PgPool) {
    let pool = connect(&dev_config(&db).database).await.unwrap();

    let repos = sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM repos"#)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(repos, 0);
}

#[sqlx::test(migrations = false)]
async fn lets_instances_that_start_together_take_turns(db: PgPool) {
    let database = dev_config(&db).database;

    let pools = tokio::join!(
        connect(&database),
        connect(&database),
        connect(&database),
        connect(&database),
    );

    for pool in [pools.0, pools.1, pools.2, pools.3] {
        pool.unwrap();
    }
}

#[sqlx::test(migrations = false)]
async fn refuses_a_schema_from_a_newer_version(db: PgPool) {
    let mut migrations: Vec<Migration> = MIGRATOR.iter().cloned().collect();
    let next = migrations.iter().map(|m| m.version).max().unwrap() + 1;
    migrations.push(Migration::new(
        next,
        "from a newer version".into(),
        MigrationType::Simple,
        "CREATE TABLE newer ()".into_sql_str(),
        false,
    ));
    Migrator::with_migrations(migrations)
        .run(&db)
        .await
        .unwrap();

    let error = connect(&dev_config(&db).database).await.unwrap_err();
    assert_eq!(
        error.to_string(),
        format!(
            "the database was migrated by a newer version of shelter: \
             this one doesn't know migration {next}"
        )
    );
}

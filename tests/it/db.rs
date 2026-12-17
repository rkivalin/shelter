use shelter::db::{MIGRATOR, connect};
use sqlx::migrate::{Migration, MigrationType, Migrator};
use sqlx::{PgPool, SqlSafeStr};

use crate::common::dev_config;

#[sqlx::test(migrations = false)]
async fn creates_the_schema_in_an_empty_database(db: PgPool) {
    let pool = connect(&dev_config(&db).database).await.unwrap();

    let repos = sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM repos"#)
        .fetch_one(pool.pool())
        .await
        .unwrap();
    assert_eq!(repos, 0);
    let namespaces = sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM namespaces"#)
        .fetch_one(pool.pool())
        .await
        .unwrap();
    assert_eq!(namespaces, 0);
}

#[sqlx::test(migrations = false)]
async fn puts_the_repositories_of_an_older_schema_in_the_root_namespace(db: PgPool) {
    let content: Vec<Migration> = MIGRATOR.iter().take(1).cloned().collect();
    Migrator::with_migrations(content).run(&db).await.unwrap();
    sqlx::raw_sql("INSERT INTO repos (name) VALUES ('library/app'), ('app')")
        .execute(&db)
        .await
        .unwrap();

    let pool = connect(&dev_config(&db).database).await.unwrap();

    let repos = sqlx::query!(
        "SELECT repos.name, namespaces.prefix, namespaces.visibility
         FROM repos JOIN namespaces ON namespaces.id = repos.namespace_id
         ORDER BY repos.name"
    )
    .fetch_all(pool.pool())
    .await
    .unwrap();
    let repos: Vec<_> = repos
        .iter()
        .map(|repo| (&*repo.name, &*repo.prefix, &*repo.visibility))
        .collect();
    assert_eq!(
        repos,
        [("app", "", "private"), ("library/app", "", "private")]
    );
}

#[sqlx::test(migrations = false)]
async fn keeps_the_fewest_permissions_of_the_grants_of_an_older_schema(db: PgPool) {
    let older: Vec<Migration> = MIGRATOR.iter().take(6).cloned().collect();
    Migrator::with_migrations(older).run(&db).await.unwrap();
    let granted = [
        &["pull"][..],
        &["push"],
        &["pull", "push"],
        &["delete"],
        &["delete", "delete"],
        &["delete", "pull"],
        &["pull", "push", "delete"],
        &["admin"],
        &["pull", "admin"],
        &["admin", "delete", "push", "pull"],
    ];
    sqlx::raw_sql("INSERT INTO namespaces (prefix) VALUES ('')")
        .execute(&db)
        .await
        .unwrap();
    for (n, perms) in granted.iter().enumerate() {
        let perms: Vec<String> = perms.iter().map(|&name| name.to_owned()).collect();
        sqlx::query(
            "WITH robot AS (
                 INSERT INTO principals (kind, name) VALUES ('robot', $1) RETURNING id
             )
             INSERT INTO grants (namespace_id, principal_id, perms)
             SELECT namespaces.id, robot.id, $2 FROM namespaces, robot",
        )
        .bind(format!("robot-{n}"))
        .bind(perms)
        .execute(&db)
        .await
        .unwrap();
    }

    let pool = connect(&dev_config(&db).database).await.unwrap();

    let grants = sqlx::query!(
        "SELECT grants.perms FROM grants
         JOIN principals ON principals.id = grants.principal_id
         ORDER BY principals.id"
    )
    .fetch_all(pool.pool())
    .await
    .unwrap();
    let grants: Vec<Vec<String>> = grants.into_iter().map(|grant| grant.perms).collect();
    assert_eq!(
        grants,
        [
            &["pull"][..],
            &["push"],
            &["push"],
            &["delete"],
            &["delete"],
            &["pull", "delete"],
            &["push", "delete"],
            &["admin"],
            &["admin"],
            &["admin"],
        ]
    );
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

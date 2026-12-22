//! Managed principals: robots from the principals file.

use std::fs;
use std::path::PathBuf;
use std::time::SystemTime;

use argon2::{Algorithm, Argon2, Params, PasswordHasher, Version};
use reqwest::StatusCode;
use shelter::access::bearer::{Claims, Signer};
use shelter::config::Config;
use shelter::server::Server;
use sqlx::PgPool;
use tempfile::TempDir;

use crate::common::{TestServer, client, dev_config, grant, robot, root_namespace, token};

const SCOPE: &str = "repository:library/app:pull,push,delete";

fn argon2id(password: &str) -> String {
    let params = Params::new(256, 1, 1, None).unwrap();
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let hash = argon2.hash_password_with_salt(password.as_bytes(), b"0123456789abcdef");
    hash.unwrap().to_string()
}

fn bcrypt(password: &str) -> String {
    bcrypt::hash(password, 4).unwrap()
}

/// A principals file in a directory of its own.
struct File {
    dir: TempDir,
}

impl File {
    fn new(text: &str) -> Self {
        let file = Self {
            dir: TempDir::new().unwrap(),
        };
        file.write(text);
        file
    }

    fn path(&self) -> PathBuf {
        self.dir.path().join("principals.toml")
    }

    fn write(&self, text: &str) {
        fs::write(self.path(), text).unwrap();
    }
}

/// A file entry for robot `name` with password `name-password`.
fn entry(name: &str, hash: fn(&str) -> String, admin: bool) -> String {
    let hash = hash(&format!("{name}-password"));
    format!("[[robot]]\nname = \"{name}\"\npassword_hash = \"{hash}\"\nadmin = {admin}\n")
}

fn config(db: &PgPool, file: Option<&File>) -> Config {
    let mut config = dev_config(db);
    config.auth.principals_file = file.map(File::path);
    config
}

/// The claims of a token for `SCOPE` that `user` gets with `password`, or
/// the status of the refusal.
async fn login(
    server: &TestServer,
    db: &PgPool,
    user: &str,
    password: &str,
) -> Result<Claims, StatusCode> {
    let url = format!("{}/token?scope={SCOPE}", server.url);
    let request = client().get(url).basic_auth(user, Some(password));
    let response = request.send().await.unwrap();
    if response.status() != StatusCode::OK {
        return Err(response.status());
    }
    let body: serde_json::Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    let config = dev_config(db);
    let signer = Signer::new(&config.auth, &config.external_url);
    Ok(signer
        .verify(body["token"].as_str().unwrap(), SystemTime::now())
        .unwrap())
}

/// The actions on `library/app` that `user` gets with its password.
async fn actions(server: &TestServer, db: &PgPool, user: &str) -> Result<Vec<String>, StatusCode> {
    let claims = login(server, db, user, &format!("{user}-password")).await?;
    assert_eq!(claims.sub.as_deref(), Some(user));
    let mut access = claims.access.into_iter();
    Ok(access
        .next()
        .map(|access| access.actions)
        .unwrap_or_default())
}

/// The kind, admin, disabled and managed columns of principal `name`.
async fn row(db: &PgPool, name: &str) -> (String, bool, bool, bool) {
    let row = sqlx::query!(
        "SELECT kind, admin, disabled, managed FROM principals WHERE name = $1",
        name
    )
    .fetch_one(db)
    .await
    .unwrap();
    (row.kind, row.admin, row.disabled, row.managed)
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn logs_in_a_robot_of_the_file(db: PgPool) {
    let file = File::new(&format!(
        "{}{}",
        entry("ci", bcrypt, false),
        entry("deploy", argon2id, true)
    ));
    let server = TestServer::start_with(config(&db, Some(&file))).await;
    assert_eq!(row(&db, "ci").await, ("robot".into(), false, false, true));
    assert_eq!(
        row(&db, "deploy").await,
        ("robot".into(), true, false, true)
    );
    let root = root_namespace(&mut db.acquire().await.unwrap()).await;
    let ci = sqlx::query_as!(
        shelter::access::Principal,
        "SELECT id, name, admin FROM principals WHERE name = 'ci'"
    )
    .fetch_one(&db)
    .await
    .unwrap();
    grant(&db, root, &ci, &["push"]).await;

    assert_eq!(actions(&server, &db, "ci").await.unwrap(), ["pull", "push"]);
    assert_eq!(
        actions(&server, &db, "deploy").await.unwrap(),
        ["pull", "push", "delete"]
    );
    assert_eq!(
        actions(&server, &db, "ci").await.unwrap(),
        ["pull", "push"],
        "a remembered password"
    );

    for (user, password) in [
        ("ci", "deploy-password"),
        ("ci", "ci-password "),
        ("ci", ""),
        ("deploy", "ci-password"),
        ("CI", "ci-password"),
        ("other", "ci-password"),
    ] {
        let claims = login(&server, &db, user, password).await;
        assert_eq!(
            claims.err(),
            Some(StatusCode::UNAUTHORIZED),
            "{user}:{password}"
        );
    }
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn takes_a_password_of_the_form_of_a_token_for_one(db: PgPool) {
    let ci = robot(&db, "ci", false).await;
    let secret = token(&db, &ci, None).await;
    let file = File::new(&format!(
        "[[robot]]\nname = \"deploy\"\npassword_hash = \"{}\"\n",
        bcrypt(secret.expose())
    ));
    let server = TestServer::start_with(config(&db, Some(&file))).await;
    let claims = login(&server, &db, "deploy", secret.expose()).await;
    assert_eq!(claims.err(), Some(StatusCode::UNAUTHORIZED));
    let claims = login(&server, &db, "ci", secret.expose()).await;
    assert_eq!(claims.unwrap().sub.as_deref(), Some("ci"));
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn follows_the_file_when_it_is_reloaded(db: PgPool) {
    let file = File::new(&format!(
        "{}{}",
        entry("ci", bcrypt, false),
        entry("deploy", argon2id, true)
    ));
    let server = TestServer::start_with(config(&db, Some(&file))).await;
    actions(&server, &db, "deploy").await.unwrap();

    file.write(&entry("ci", argon2id, true));
    assert_eq!(server.managed.reload().await.unwrap(), 1);
    assert_eq!(row(&db, "ci").await, ("robot".into(), true, false, true));
    assert_eq!(row(&db, "deploy").await, ("robot".into(), true, true, true));
    assert_eq!(
        actions(&server, &db, "ci").await.unwrap(),
        ["pull", "push", "delete"]
    );
    assert_eq!(
        actions(&server, &db, "deploy").await,
        Err(StatusCode::UNAUTHORIZED)
    );

    file.write(&format!(
        "{}{}",
        entry("ci", argon2id, false),
        entry("deploy", bcrypt, false)
    ));
    assert_eq!(server.managed.reload().await.unwrap(), 2);
    assert_eq!(row(&db, "ci").await, ("robot".into(), false, false, true));
    assert_eq!(
        row(&db, "deploy").await,
        ("robot".into(), false, false, true)
    );
    assert_eq!(actions(&server, &db, "deploy").await.unwrap(), [""; 0]);
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn keeps_the_robots_when_a_reload_fails(db: PgPool) {
    let file = File::new(&entry("ci", bcrypt, true));
    let server = TestServer::start_with(config(&db, Some(&file))).await;
    robot(&db, "taken", false).await;

    for text in [
        "[[robot]]\nname = \"ci\"\n".to_owned(),
        format!("{}{}", entry("ci", bcrypt, true), entry("ci", bcrypt, true)),
        format!(
            "{}{}",
            entry("new", bcrypt, true),
            entry("taken", bcrypt, true)
        ),
    ] {
        file.write(&text);
        assert!(server.managed.reload().await.is_err(), "{text}");
        assert_eq!(row(&db, "ci").await, ("robot".into(), true, false, true));
        actions(&server, &db, "ci").await.unwrap();
    }
    let new = sqlx::query_scalar!("SELECT count(*) FROM principals WHERE name = 'new'");
    assert_eq!(new.fetch_one(&db).await.unwrap(), Some(0));
    assert_eq!(
        row(&db, "taken").await,
        ("robot".into(), false, false, false)
    );

    fs::remove_file(file.path()).unwrap();
    let error = server.managed.reload().await.unwrap_err();
    assert!(
        format!("{error:#}").contains("principals.toml"),
        "{error:#}"
    );
    actions(&server, &db, "ci").await.unwrap();
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn does_not_start_with_a_name_it_does_not_manage(db: PgPool) {
    robot(&db, "ci", false).await;
    let file = File::new(&entry("ci", bcrypt, true));
    let error = Server::start(&config(&db, Some(&file)))
        .await
        .err()
        .unwrap();
    let error = format!("{error:#}");
    assert!(error.contains("principal named ci"), "{error}");
    assert_eq!(row(&db, "ci").await, ("robot".into(), false, false, false));
}

#[sqlx::test(migrations = false)]
async fn does_not_migrate_with_a_file_that_a_check_refuses(db: PgPool) {
    let file = File::new("[[robot]]\nname = \"ci\"\npassword_hash = \"secret\"\n");
    let config = config(&db, Some(&file));
    let refused = format!("{:#}", Server::check(&config).unwrap_err());
    assert!(refused.contains("robot \"ci\""), "{refused}");
    let error = Server::start(&config).await.err().unwrap();
    assert_eq!(format!("{error:#}"), refused);

    let tables = sqlx::query_scalar!(
        r#"SELECT tablename::text AS "name!" FROM pg_tables WHERE schemaname = 'public'"#
    )
    .fetch_all(&db)
    .await
    .unwrap();
    assert!(
        tables.is_empty(),
        "the start migrated the database before it checked the file: {tables:?}"
    );
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn disables_every_managed_principal_without_a_file(db: PgPool) {
    let file = File::new(&entry("ci", bcrypt, true));
    TestServer::start_with(config(&db, Some(&file)))
        .await
        .stop()
        .await;
    robot(&db, "other", false).await;

    let server = TestServer::start_with(config(&db, None)).await;
    assert_eq!(row(&db, "ci").await, ("robot".into(), true, true, true));
    assert_eq!(
        row(&db, "other").await,
        ("robot".into(), false, false, false)
    );
    assert_eq!(
        actions(&server, &db, "ci").await,
        Err(StatusCode::UNAUTHORIZED)
    );
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn has_an_admin_on_the_dev_stack(db: PgPool) {
    let server = TestServer::start(&db).await;
    let claims = login(&server, &db, "dev-admin", "dev-admin-password").await;
    assert!(
        claims
            .unwrap()
            .allows("repository", "library/app", "delete")
    );
}

//! Permissions and access tokens, as the database has them.

use shelter::access::tokens::{self, AccessToken};
use shelter::access::{self, Permission, Permissions, Principal};
use shelter::name::RepoName;
use sqlx::PgPool;

async fn namespace(db: &PgPool, prefix: &str, visibility: &str) -> i64 {
    sqlx::query_scalar!(
        "INSERT INTO namespaces (prefix, visibility) VALUES ($1, $2) RETURNING id",
        prefix,
        visibility
    )
    .fetch_one(db)
    .await
    .unwrap()
}

async fn robot(db: &PgPool, name: &str, admin: bool) -> Principal {
    let id = sqlx::query_scalar!(
        "INSERT INTO principals (kind, name, admin) VALUES ('robot', $1, $2) RETURNING id",
        name,
        admin
    )
    .fetch_one(db)
    .await
    .unwrap();
    Principal {
        id,
        name: name.to_owned(),
        admin,
    }
}

async fn grant(db: &PgPool, namespace: i64, principal: &Principal, perms: &[&str]) {
    let perms: Vec<String> = perms.iter().map(|&name| name.to_owned()).collect();
    sqlx::query!(
        "INSERT INTO grants (namespace_id, principal_id, perms) VALUES ($1, $2, $3)",
        namespace,
        principal.id,
        &perms
    )
    .execute(db)
    .await
    .unwrap();
}

/// The names of the permissions that `principal` has in repository `repo`.
async fn permissions(db: &PgPool, principal: Option<&Principal>, repo: &str) -> Vec<&'static str> {
    let repo = RepoName::parse(repo).unwrap();
    let permissions = access::permissions(db, principal, &repo).await.unwrap();
    permissions.names()
}

/// Stores a token of `principal` that expires after `lifetime`, an
/// interval as PostgreSQL reads it, or never.
async fn token(db: &PgPool, principal: &Principal, lifetime: Option<&str>) -> AccessToken {
    let token = AccessToken::generate().unwrap();
    sqlx::query!(
        "INSERT INTO tokens (principal_id, name, hash, expires_at)
         VALUES ($1, $2, $3, now() + $4::text::interval)",
        principal.id,
        token.expose(),
        &token.hash(),
        lifetime
    )
    .execute(db)
    .await
    .unwrap();
    token
}

const NOTHING: [&str; 0] = [];

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn lets_everyone_pull_from_a_public_namespace(db: PgPool) {
    namespace(&db, "", "private").await;
    let public = namespace(&db, "public/", "public").await;
    let robot = robot(&db, "ci", false).await;
    let deleter = self::robot(&db, "janitor", false).await;
    grant(&db, public, &deleter, &["delete"]).await;

    assert_eq!(permissions(&db, None, "public/app").await, ["pull"]);
    assert_eq!(permissions(&db, Some(&robot), "public/app").await, ["pull"]);
    assert_eq!(
        permissions(&db, Some(&deleter), "public/app").await,
        ["pull", "delete"]
    );
    assert_eq!(permissions(&db, None, "app").await, NOTHING);
    assert_eq!(permissions(&db, Some(&robot), "app").await, NOTHING);
    assert_eq!(permissions(&db, None, "public").await, NOTHING);
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn gives_a_principal_what_its_grant_in_the_namespace_says(db: PgPool) {
    let root = namespace(&db, "", "private").await;
    let team = namespace(&db, "team/", "private").await;
    namespace(&db, "team/sub/", "private").await;
    let tools = namespace(&db, "tools", "private").await;
    let pusher = robot(&db, "ci", false).await;
    let reader = robot(&db, "reader", false).await;
    grant(&db, team, &pusher, &["push"]).await;
    grant(&db, tools, &pusher, &["pull", "delete"]).await;
    grant(&db, root, &reader, &["pull"]).await;
    grant(&db, team, &reader, &["admin"]).await;

    let pusher = Some(&pusher);
    assert_eq!(permissions(&db, pusher, "team/app").await, ["pull", "push"]);
    assert_eq!(permissions(&db, pusher, "team/a/b").await, ["pull", "push"]);
    assert_eq!(permissions(&db, pusher, "tools").await, ["pull", "delete"]);
    assert_eq!(permissions(&db, pusher, "team/sub/app").await, NOTHING);
    assert_eq!(permissions(&db, pusher, "tools/app").await, NOTHING);
    assert_eq!(permissions(&db, pusher, "app").await, NOTHING);

    let reader = Some(&reader);
    assert_eq!(permissions(&db, reader, "app").await, ["pull"]);
    assert_eq!(permissions(&db, reader, "tools/app").await, ["pull"]);
    assert_eq!(
        permissions(&db, reader, "team/app").await,
        ["pull", "push", "delete", "admin"]
    );
    assert_eq!(permissions(&db, reader, "team/sub/app").await, NOTHING);
    assert_eq!(permissions(&db, reader, "tools").await, NOTHING);
    assert_eq!(permissions(&db, None, "team/app").await, NOTHING);
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn gives_a_global_admin_everything_in_every_namespace(db: PgPool) {
    namespace(&db, "team/", "private").await;
    namespace(&db, "tools", "public").await;
    let admin = robot(&db, "admin", true).await;
    let repo = RepoName::parse("team/app").unwrap();

    let permissions = access::permissions(&db, Some(&admin), &repo).await;
    assert_eq!(permissions.unwrap(), Permissions::ALL);
    let all = ["pull", "push", "delete", "admin"];
    assert_eq!(self::permissions(&db, Some(&admin), "tools").await, all);
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn allows_nothing_where_no_namespace_takes_the_name(db: PgPool) {
    let team = namespace(&db, "team/", "public").await;
    let admin = robot(&db, "admin", true).await;
    let robot = robot(&db, "ci", false).await;
    grant(&db, team, &robot, &["admin"]).await;

    for repo in ["app", "team", "teams/app", "other/team/app"] {
        assert_eq!(permissions(&db, None, repo).await, NOTHING, "{repo}");
        assert_eq!(permissions(&db, Some(&robot), repo).await, NOTHING);
        assert_eq!(permissions(&db, Some(&admin), repo).await, NOTHING);
    }
    let repo = RepoName::parse("team/app").unwrap();
    let permissions = access::permissions(&db, Some(&robot), &repo).await;
    assert!(permissions.unwrap().has(Permission::Admin));
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn finds_the_principal_of_a_token_by_its_hash(db: PgPool) {
    let robot = robot(&db, "ci", false).await;
    let admin = self::robot(&db, "admin", true).await;
    let first = token(&db, &robot, None).await;
    let second = token(&db, &robot, Some("1 hour")).await;
    let other = token(&db, &admin, None).await;

    let found = tokens::principal(&db, &first).await.unwrap();
    assert_eq!(found.as_ref(), Some(&robot));
    let found = tokens::principal(&db, &second).await.unwrap();
    assert_eq!(found.as_ref(), Some(&robot));
    let found = tokens::principal(&db, &other).await.unwrap();
    assert_eq!(found.as_ref(), Some(&admin));

    let unknown = AccessToken::generate().unwrap();
    assert_eq!(tokens::principal(&db, &unknown).await.unwrap(), None);
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn finds_no_principal_by_a_token_that_has_expired(db: PgPool) {
    let robot = robot(&db, "ci", false).await;
    let expired = token(&db, &robot, Some("-1 second")).await;
    let valid = token(&db, &robot, Some("1 minute")).await;

    assert_eq!(tokens::principal(&db, &expired).await.unwrap(), None);
    let found = tokens::principal(&db, &valid).await.unwrap();
    assert_eq!(found, Some(robot));
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn finds_no_principal_that_is_disabled(db: PgPool) {
    let robot = robot(&db, "ci", false).await;
    let token = token(&db, &robot, None).await;
    let disable = sqlx::query!(
        "UPDATE principals SET disabled = true WHERE id = $1",
        robot.id
    );
    disable.execute(&db).await.unwrap();
    assert_eq!(tokens::principal(&db, &token).await.unwrap(), None);

    let enable = sqlx::query!(
        "UPDATE principals SET disabled = false WHERE id = $1",
        robot.id
    );
    enable.execute(&db).await.unwrap();
    let found = tokens::principal(&db, &token).await.unwrap();
    assert_eq!(found, Some(robot));
}

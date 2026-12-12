//! Permissions and access tokens, as the database has them.

use chrono::{DateTime, TimeDelta, Utc};
use shelter::access::tokens::{self, AccessToken, Uses};
use shelter::access::{self, Permission, Permissions, Principal};
use shelter::name::RepoName;
use sqlx::PgPool;

use crate::common::{grant, namespace, robot, token};

/// The names of the permissions that `principal` has in repository `repo`.
async fn permissions(db: &PgPool, principal: Option<&Principal>, repo: &str) -> Vec<&'static str> {
    let repo = RepoName::parse(repo).unwrap();
    let permissions = access::permissions(db, principal, &repo).await.unwrap();
    permissions.names()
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

    let (first, found) = tokens::principal(&db, &first).await.unwrap().unwrap();
    assert_eq!(found, robot);
    let (second, found) = tokens::principal(&db, &second).await.unwrap().unwrap();
    assert_eq!(found, robot);
    assert_ne!(first, second);
    let (_, found) = tokens::principal(&db, &other).await.unwrap().unwrap();
    assert_eq!(found, admin);

    let unknown = AccessToken::generate().unwrap();
    assert_eq!(tokens::principal(&db, &unknown).await.unwrap(), None);
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn finds_no_principal_by_a_token_that_has_expired(db: PgPool) {
    let robot = robot(&db, "ci", false).await;
    let expired = token(&db, &robot, Some("-1 second")).await;
    let valid = token(&db, &robot, Some("1 minute")).await;

    assert_eq!(tokens::principal(&db, &expired).await.unwrap(), None);
    let (_, found) = tokens::principal(&db, &valid).await.unwrap().unwrap();
    assert_eq!(found, robot);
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
    let (_, found) = tokens::principal(&db, &token).await.unwrap().unwrap();
    assert_eq!(found, robot);
}

/// When the database says the token with `id` was last used.
async fn last_used(db: &PgPool, id: i64) -> Option<DateTime<Utc>> {
    sqlx::query_scalar!("SELECT last_used_at FROM tokens WHERE id = $1", id)
        .fetch_one(db)
        .await
        .unwrap()
}

/// A token of a robot of its own, by its id.
async fn token_id(db: &PgPool, owner: &str) -> i64 {
    let robot = robot(db, owner, false).await;
    let token = token(db, &robot, None).await;
    let (id, _) = tokens::principal(db, &token).await.unwrap().unwrap();
    id
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn records_one_use_of_a_token_an_hour(db: PgPool) {
    let (ci, deploy) = (token_id(&db, "ci").await, token_id(&db, "deploy").await);
    let start = DateTime::from_timestamp(1_800_000_000, 0).unwrap();
    let after = |minutes: i64| start + TimeDelta::minutes(minutes);
    let uses = Uses::default();
    assert!(!uses.has_unrecorded());
    assert_eq!(uses.record(&db, start).await.unwrap(), 0);

    uses.note(ci, start);
    uses.note(ci, after(1));
    assert!(uses.has_unrecorded());
    assert_eq!(last_used(&db, ci).await, None);
    assert_eq!(uses.record(&db, after(1)).await.unwrap(), 1);
    assert_eq!(last_used(&db, ci).await, Some(start));
    assert_eq!(last_used(&db, deploy).await, None);

    uses.note(ci, after(59));
    assert!(!uses.has_unrecorded());
    assert_eq!(uses.record(&db, after(59)).await.unwrap(), 0);
    uses.note(ci, after(60));
    uses.note(deploy, after(61));
    assert_eq!(uses.record(&db, after(61)).await.unwrap(), 2);
    assert_eq!(last_used(&db, ci).await, Some(after(60)));
    assert_eq!(last_used(&db, deploy).await, Some(after(61)));

    uses.note(ci, after(300));
    assert_eq!(uses.record(&db, after(300)).await.unwrap(), 1);
    assert_eq!(last_used(&db, ci).await, Some(after(300)));
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn never_moves_the_last_use_of_a_token_back(db: PgPool) {
    let ci = token_id(&db, "ci").await;
    let start = DateTime::from_timestamp(1_800_000_000, 0).unwrap();
    let (one, other) = (Uses::default(), Uses::default());

    one.note(ci, start);
    other.note(ci, start - TimeDelta::minutes(5));
    assert_eq!(one.record(&db, start).await.unwrap(), 1);
    assert_eq!(other.record(&db, start).await.unwrap(), 1);
    assert_eq!(last_used(&db, ci).await, Some(start));
    assert!(!other.has_unrecorded());
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn records_the_use_of_a_token_that_is_gone(db: PgPool) {
    let ci = token_id(&db, "ci").await;
    let uses = Uses::default();
    uses.note(ci, Utc::now());
    uses.note(ci + 1, Utc::now());
    sqlx::query!("DELETE FROM tokens WHERE id = $1", ci)
        .execute(&db)
        .await
        .unwrap();

    assert_eq!(uses.record(&db, Utc::now()).await.unwrap(), 2);
    assert!(!uses.has_unrecorded());
}

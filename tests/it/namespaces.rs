//! Namespaces: which one a repository belongs to, and what creating and
//! deleting one does to the repositories.

use reqwest::StatusCode;
use shelter::access::namespaces::{self, DeleteError, Prefix, Visibility};
use shelter::name::RepoName;
use sqlx::PgPool;

use crate::common::{
    OCI_LAYER, TestServer, blob, content, failure, held_up, index, push, put, sha256, sweep,
};

async fn create(db: &PgPool, prefix: &str) -> Option<i64> {
    let mut tx = db.begin().await.unwrap();
    let prefix = Prefix::parse(prefix).unwrap();
    let id = namespaces::create(&mut tx, &prefix, Visibility::Private)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    id
}

/// The id of the namespace of `prefix`, or one that no namespace has.
async fn id_of(db: &PgPool, prefix: &str) -> i64 {
    let id = sqlx::query_scalar!("SELECT id FROM namespaces WHERE prefix = $1", prefix);
    id.fetch_optional(db).await.unwrap().unwrap_or(0)
}

async fn delete(db: &PgPool, prefix: &str) -> Result<(), DeleteError> {
    let id = id_of(db, prefix).await;
    let mut tx = db.begin().await.unwrap();
    let deleted = namespaces::delete(&mut tx, id).await?;
    assert_eq!(deleted.as_str(), prefix);
    tx.commit().await.unwrap();
    Ok(())
}

/// Creates a repository and returns whether a namespace took its name.
async fn create_repo(db: &PgPool, name: &str) -> bool {
    let mut tx = db.begin().await.unwrap();
    let name = RepoName::parse(name).unwrap();
    let created = namespaces::create_repo(&mut tx, &name).await.unwrap();
    tx.commit().await.unwrap();
    created
}

/// The prefix of the namespace that the row of a repository names, if the
/// registry has the repository.
async fn namespace_of(db: &PgPool, repo: &str) -> Option<String> {
    sqlx::query_scalar!(
        "SELECT namespaces.prefix
         FROM repos JOIN namespaces ON namespaces.id = repos.namespace_id
         WHERE repos.name = $1",
        repo
    )
    .fetch_optional(db)
    .await
    .unwrap()
}

/// The prefixes of the namespaces of `repos`, in their order.
async fn namespaces_of(db: &PgPool, repos: &[&str]) -> Vec<String> {
    let mut prefixes = Vec::new();
    for repo in repos {
        prefixes.push(namespace_of(db, repo).await.unwrap());
    }
    prefixes
}

async fn prefixes(db: &PgPool) -> Vec<String> {
    sqlx::query_scalar!("SELECT prefix FROM namespaces ORDER BY prefix")
        .fetch_all(db)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn puts_a_repository_in_the_namespace_with_the_longest_prefix(db: PgPool) {
    for prefix in ["", "team/", "team/app", "team/sub/", "a_b/"] {
        assert!(create(&db, prefix).await.is_some());
    }

    for (repo, prefix) in [
        ("app", ""),
        ("team", ""),
        ("teams/app", ""),
        ("team/web", "team/"),
        ("team/app", "team/app"),
        ("team/app/extra", "team/"),
        ("team/sub", "team/"),
        ("team/sub/x/y", "team/sub/"),
        ("a_b/app", "a_b/"),
        ("axb/app", ""),
    ] {
        assert!(create_repo(&db, repo).await);
        assert_eq!(namespace_of(&db, repo).await.as_deref(), Some(prefix));
    }
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn creates_no_repository_that_no_namespace_takes(db: PgPool) {
    assert!(!create_repo(&db, "team/app").await);

    create(&db, "team/").await.unwrap();
    create(&db, "tools").await.unwrap();
    for repo in ["app", "team", "teams/app", "tools/app", "other/team/app"] {
        assert!(!create_repo(&db, repo).await, "{repo}");
        assert_eq!(namespace_of(&db, repo).await, None);
    }
    assert!(create_repo(&db, "team/app").await);
    assert!(create_repo(&db, "tools").await);
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn keeps_a_repository_that_exists_as_it_is(db: PgPool) {
    create(&db, "").await.unwrap();
    assert!(create_repo(&db, "team/app").await);
    let before = sqlx::query_scalar!("SELECT id FROM repos")
        .fetch_all(&db)
        .await
        .unwrap();

    create(&db, "team/").await.unwrap();
    assert!(create_repo(&db, "team/app").await);
    let after = sqlx::query_scalar!("SELECT id FROM repos")
        .fetch_all(&db)
        .await
        .unwrap();
    assert_eq!(after, before);
    assert_eq!(before.len(), 1);
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn moves_the_repositories_that_a_new_namespace_takes(db: PgPool) {
    let repos = [
        "team/app",
        "team/sub/app",
        "teams/app",
        "tools",
        "tools/app",
        "a_b/app",
        "axb/app",
    ];
    create(&db, "").await.unwrap();
    for repo in repos {
        assert!(create_repo(&db, repo).await);
    }

    create(&db, "team/sub/").await.unwrap();
    assert_eq!(
        namespaces_of(&db, &repos).await,
        ["", "team/sub/", "", "", "", "", ""]
    );

    create(&db, "team/").await.unwrap();
    assert_eq!(
        namespaces_of(&db, &repos).await,
        ["team/", "team/sub/", "", "", "", "", ""]
    );

    create(&db, "tools").await.unwrap();
    create(&db, "a_b/").await.unwrap();
    assert_eq!(
        namespaces_of(&db, &repos).await,
        ["team/", "team/sub/", "", "tools", "", "a_b/", ""]
    );
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn moves_no_repository_into_a_root_namespace_that_comes_late(db: PgPool) {
    create(&db, "team/").await.unwrap();
    assert!(create_repo(&db, "team/app").await);

    create(&db, "").await.unwrap();
    assert!(create_repo(&db, "app").await);
    assert_eq!(
        namespaces_of(&db, &["team/app", "app"]).await,
        ["team/", ""]
    );
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn creates_a_namespace_once(db: PgPool) {
    let mut tx = db.begin().await.unwrap();
    let prefix = Prefix::parse("team/").unwrap();
    let id = namespaces::create(&mut tx, &prefix, Visibility::Public)
        .await
        .unwrap();
    assert!(id.is_some());
    let again = namespaces::create(&mut tx, &prefix, Visibility::Private)
        .await
        .unwrap();
    assert_eq!(again, None);
    tx.commit().await.unwrap();

    assert_eq!(create(&db, "team/").await, None);
    assert!(create(&db, "team").await.is_some());
    let visibility =
        sqlx::query_scalar!("SELECT visibility FROM namespaces WHERE prefix = 'team/'")
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(visibility, "public");
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn moves_the_repositories_of_a_deleted_namespace_to_the_next(db: PgPool) {
    let repos = ["team/app", "team/sub/app", "team/sub/deep/app", "app"];
    for prefix in ["", "team/", "team/sub/", "team/sub/deep/app"] {
        create(&db, prefix).await.unwrap();
    }
    for repo in repos {
        assert!(create_repo(&db, repo).await);
    }
    assert_eq!(
        namespaces_of(&db, &repos).await,
        ["team/", "team/sub/", "team/sub/deep/app", ""]
    );

    delete(&db, "team/").await.unwrap();
    assert_eq!(
        namespaces_of(&db, &repos).await,
        ["", "team/sub/", "team/sub/deep/app", ""]
    );

    delete(&db, "team/sub/deep/app").await.unwrap();
    assert_eq!(
        namespaces_of(&db, &repos).await,
        ["", "team/sub/", "team/sub/", ""]
    );

    delete(&db, "team/sub/").await.unwrap();
    assert_eq!(namespaces_of(&db, &repos).await, ["", "", "", ""]);
    assert_eq!(prefixes(&db).await, [""]);
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn keeps_a_namespace_whose_repositories_have_no_other(db: PgPool) {
    create(&db, "team/").await.unwrap();
    create(&db, "team/sub/").await.unwrap();
    create(&db, "tools").await.unwrap();
    assert!(create_repo(&db, "team/app").await);
    assert!(create_repo(&db, "tools").await);

    let (team, tools) = (id_of(&db, "team/").await, id_of(&db, "tools").await);
    let empty = id_of(&db, "team/sub/").await;
    let mut tx = db.begin().await.unwrap();
    for id in [team, tools] {
        let refused = namespaces::delete(&mut tx, id).await;
        assert!(matches!(refused, Err(DeleteError::HasRepositories)));
    }
    namespaces::delete(&mut tx, empty).await.unwrap();
    tx.commit().await.unwrap();

    assert_eq!(prefixes(&db).await, ["team/", "tools"]);
    assert_eq!(
        namespaces_of(&db, &["team/app", "tools"]).await,
        ["team/", "tools"]
    );

    create(&db, "").await.unwrap();
    delete(&db, "team/").await.unwrap();
    delete(&db, "tools").await.unwrap();
    assert!(matches!(
        delete(&db, "").await,
        Err(DeleteError::HasRepositories)
    ));
    assert_eq!(namespaces_of(&db, &["team/app", "tools"]).await, ["", ""]);
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn deletes_no_namespace_that_the_registry_does_not_have(db: PgPool) {
    create(&db, "team/").await.unwrap();

    for prefix in ["", "team", "team/sub/"] {
        assert!(matches!(
            delete(&db, prefix).await,
            Err(DeleteError::Unknown)
        ));
    }
    assert_eq!(prefixes(&db).await, ["team/"]);
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn makes_a_new_repository_wait_for_a_change_of_the_namespaces(db: PgPool) {
    create(&db, "").await.unwrap();
    let mut tx = db.begin().await.unwrap();
    let prefix = Prefix::parse("team/").unwrap();
    namespaces::create(&mut tx, &prefix, Visibility::Private)
        .await
        .unwrap();

    let pool = db.clone();
    let created = tokio::spawn(async move { create_repo(&pool, "team/app").await });
    held_up(&db).await;
    assert_eq!(namespace_of(&db, "team/app").await, None);
    tx.commit().await.unwrap();

    assert!(created.await.unwrap());
    assert_eq!(
        namespace_of(&db, "team/app").await.as_deref(),
        Some("team/")
    );
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn makes_a_change_of_the_namespaces_wait_for_a_new_repository(db: PgPool) {
    create(&db, "").await.unwrap();
    create(&db, "team/").await.unwrap();
    let mut tx = db.begin().await.unwrap();
    for repo in ["team/app", "team/sub/app"] {
        let repo = RepoName::parse(repo).unwrap();
        assert!(namespaces::create_repo(&mut tx, &repo).await.unwrap());
    }

    let pool = db.clone();
    let changed = tokio::spawn(async move {
        let created = create(&pool, "team/sub/").await;
        (created, delete(&pool, "team/").await)
    });
    held_up(&db).await;
    assert_eq!(prefixes(&db).await, ["", "team/"]);
    tx.commit().await.unwrap();

    let (created, deleted) = changed.await.unwrap();
    assert!(created.is_some());
    deleted.unwrap();
    assert_eq!(
        namespaces_of(&db, &["team/app", "team/sub/app"]).await,
        ["", "team/sub/"]
    );
}

#[sqlx::test(migrations = false)]
async fn refuses_a_push_to_a_name_that_no_namespace_takes(db: PgPool) {
    let server = TestServer::start(&db).await;
    blob(&server, "team/app", OCI_LAYER, 1).await;
    assert!(matches!(
        delete(&db, "").await,
        Err(DeleteError::HasRepositories)
    ));
    create(&db, "team/").await.unwrap();
    delete(&db, "").await.unwrap();
    let data = content(1, 500);
    let digest = sha256(&data);
    let uploads = format!("{}/v2/other/app/blobs/uploads/", server.url);
    let denied = (StatusCode::FORBIDDEN, "DENIED".to_owned());

    let response = server.client().post(&uploads).send().await.unwrap();
    assert_eq!(failure(response).await, denied);

    let single = server.client().post(format!("{uploads}?digest={digest}"));
    let response = single.body(data).send().await.unwrap();
    assert_eq!(failure(response).await, denied);

    let mount = format!("{uploads}?mount={digest}&from=team/app");
    let response = server.client().post(mount).send().await.unwrap();
    assert_eq!(failure(response).await, denied);

    let response = put(&server, "other/app", "latest", &index(&[])).await;
    assert_eq!(failure(response).await, denied);

    assert_eq!(namespace_of(&db, "other/app").await, None);
    let events = sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM events"#);
    assert_eq!(events.fetch_one(&db).await.unwrap(), 0);
    sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn puts_a_pushed_repository_in_its_namespace(db: PgPool) {
    let server = TestServer::start(&db).await;
    create(&db, "team/").await.unwrap();
    let data = content(1, 500);
    let digest = sha256(&data);

    blob(&server, "team/blobs", OCI_LAYER, 1).await;
    push(&server, "team/manifests", "latest", &index(&[])).await;
    push(&server, "manifests", "latest", &index(&[])).await;
    let uploads = format!("{}/v2/mounted/blobs/uploads/", server.url);
    let mount = format!("{uploads}?mount={digest}&from=team/blobs");
    let response = server.client().post(mount).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);

    let repos = ["team/blobs", "team/manifests", "manifests", "mounted"];
    assert_eq!(namespaces_of(&db, &repos).await, ["team/", "team/", "", ""]);
    sweep(&db).await;
}

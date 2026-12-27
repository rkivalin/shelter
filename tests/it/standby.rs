//! A read-only database: what the registry does on the hot standby of the
//! dev stack, and when the address of its database comes to lead to a
//! server that takes writes.

use std::pin::pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use chrono::{TimeDelta, Utc};
use reqwest::header::{CONTENT_TYPE, LOCATION};
use reqwest::{RequestBuilder, Response, StatusCode};
use serde_json::{Value, json};
use shelter::access::managed::Principals;
use shelter::access::tokens::{self, Uses};
use shelter::api::uploads::janitor;
use shelter::db::{self, Db, MIGRATOR, connect};
use shelter::events::Keep;
use shelter::metrics::Metrics;
use shelter::storage::Key;
use shelter::{deletions, events, gc, retention, scrub};
use sqlx::migrate::{Migration, MigrationType, Migrator};
use sqlx::{PgPool, SqlSafeStr};
use tokio::time::{sleep, timeout};

use crate::common::{
    self, ADMIN, OCI_MANIFEST, Switch, TestServer, client, content, dev_config, dev_store,
    eventually, failure, grant, image_in, index, push, push_blob, robot, root_namespace, sample,
    sha256, standby, standby_config, token,
};

const REPO: &str = "library/app";
const ADMIN_PASSWORD: &str = "dev-admin-password";
const READ_ONLY: &str = "the registry is read-only for now: it can't change what its database has";

/// A registry with an image tagged `latest` in [`REPO`], and one on the
/// hot standby of its database.
struct Registries {
    primary: TestServer,
    standby: TestServer,
    manifest: Vec<u8>,
}

impl Registries {
    async fn start(db: &PgPool) -> Self {
        let primary = TestServer::start(db).await;
        let manifest = image_in(&primary, REPO, 1).await;
        push(&primary, REPO, "latest", &manifest).await;
        standby(db).await;
        let standby = TestServer::serve(standby_config(db)).await;
        Self {
            primary,
            standby,
            manifest,
        }
    }

    /// The digest of the image's layer.
    fn layer(&self) -> String {
        let manifest: Value = serde_json::from_slice(&self.manifest).unwrap();
        manifest["layers"][0]["digest"].as_str().unwrap().to_owned()
    }
}

/// The JSON body of a response.
async fn json(response: Response) -> Value {
    serde_json::from_slice(&response.bytes().await.unwrap()).unwrap()
}

/// The status of the answer of the JSON API to `request` with the JSON
/// `body`, if it gets one, and the message of the error in it.
async fn refusal(request: RequestBuilder, body: Option<Value>) -> (StatusCode, String) {
    let request = match body {
        Some(body) => request
            .header(CONTENT_TYPE, "application/json")
            .body(body.to_string()),
        None => request,
    };
    let response = request.send().await.unwrap();
    let status = response.status();
    let body = json(response).await;
    (status, body["error"].as_str().unwrap().to_owned())
}

fn unavailable() -> (StatusCode, String) {
    (StatusCode::SERVICE_UNAVAILABLE, "UNAVAILABLE".to_owned())
}

fn read_only() -> (StatusCode, String) {
    (StatusCode::SERVICE_UNAVAILABLE, READ_ONLY.to_owned())
}

#[sqlx::test(migrations = false)]
async fn serves_pulls_on_a_standby(db: PgPool) {
    let registries = Registries::start(&db).await;
    let (server, manifest) = (&registries.standby, &registries.manifest);
    let client = server.client();
    let digest = sha256(manifest);
    let url = |path: &str| format!("{}/v2/{path}", server.url);

    let response = client.get(url("")).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    for reference in ["latest", &digest] {
        let manifests = url(&format!("{REPO}/manifests/{reference}"));
        let response = client.head(&manifests).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{reference}");
        let response = client.get(&manifests).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{reference}");
        assert_eq!(response.bytes().await.unwrap(), manifest[..]);
    }
    let layer = url(&format!("{REPO}/blobs/{}", registries.layer()));
    let response = client.head(&layer).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let response = client.get(&layer).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.bytes().await.unwrap(), content(1001, 500));

    let response = client.get(url(&format!("{REPO}/tags/list"))).send();
    let tags = json(response.await.unwrap()).await;
    assert_eq!(tags, json!({"name": REPO, "tags": ["latest"]}));
    let response = client.get(url("_catalog")).send().await.unwrap();
    assert_eq!(json(response).await, json!({"repositories": [REPO]}));
    let referrers = url(&format!("{REPO}/referrers/{digest}"));
    let response = client.get(referrers).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let metrics = server.metrics().await;
    assert_eq!(sample(&metrics, "shelter_database_up"), Some(1.0));
    assert_eq!(sample(&metrics, "shelter_database_read_only"), Some(1.0));
    let metrics = registries.primary.metrics().await;
    assert_eq!(sample(&metrics, "shelter_database_read_only"), Some(0.0));
    common::sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn issues_tokens_on_a_standby(db: PgPool) {
    let primary = TestServer::start(&db).await;
    let ci = robot(&db, "ci", false).await;
    let root = root_namespace(&mut db.acquire().await.unwrap()).await;
    grant(&db, root, &ci, &["pull"]).await;
    let secret = token(&db, &ci, None).await;
    standby(&db).await;
    let server = TestServer::serve(standby_config(&db)).await;
    let scope = format!("repository:{REPO}:pull,push");
    let url = format!("{}/token?scope={scope}", server.url);
    let actions = async |response: Response| {
        assert_eq!(response.status(), StatusCode::OK);
        let body = json(response).await;
        let token = body["token"].as_str().unwrap();
        let claims = server.signer.verify(token, SystemTime::now()).unwrap();
        let access = claims.access.first();
        access
            .map(|access| access.actions.clone())
            .unwrap_or_default()
    };

    let request = client().get(&url).basic_auth("ci", Some(secret.expose()));
    assert_eq!(actions(request.send().await.unwrap()).await, ["pull"]);
    let request = client().get(&url).basic_auth(ADMIN, Some(ADMIN_PASSWORD));
    let granted = actions(request.send().await.unwrap()).await;
    assert_eq!(granted, ["pull", "push"]);
    let form = [
        ("grant_type", "refresh_token"),
        ("refresh_token", secret.expose()),
        ("scope", &scope),
    ];
    let form = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(form)
        .finish();
    let request = client().post(format!("{}/token", server.url));
    let request = request.header(CONTENT_TYPE, "application/x-www-form-urlencoded");
    let response = request.body(form).send().await.unwrap();
    assert_eq!(actions(response).await, ["pull"]);
    let response = client().get(&url).send().await.unwrap();
    assert!(actions(response).await.is_empty());

    let request = client()
        .get(&url)
        .basic_auth(ADMIN, Some("another password"));
    let response = request.send().await.unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    drop(primary);
}

#[sqlx::test(migrations = false)]
async fn answers_what_the_api_reads_on_a_standby(db: PgPool) {
    let primary = TestServer::start(&db).await;
    let ci = robot(&db, "ci", false).await;
    let secret = token(&db, &ci, None).await;
    let manifest = image_in(&primary, REPO, 1).await;
    push(&primary, REPO, "latest", &manifest).await;
    standby(&db).await;
    let server = TestServer::serve(standby_config(&db)).await;
    let url = |path: &str| format!("{}/api/v1/{path}", server.url);

    for path in [
        "namespaces",
        "principals",
        "namespaces/1/retention",
        "repositories",
        "repositories/library/app",
        "repositories/library/app/-/tags",
        "repositories/library/app/-/manifests/latest",
    ] {
        let request = client().get(url(path));
        let request = request.basic_auth(ADMIN, Some(ADMIN_PASSWORD));
        let response = request.send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
    }
    let request = client().get(url("principals/self/tokens"));
    let response = request.bearer_auth(secret.expose()).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(json(response).await["tokens"].as_array().unwrap().len(), 1);
    common::sweep(&db).await;
    drop(primary);
}

#[sqlx::test(migrations = false)]
async fn answers_a_push_on_a_standby_with_503(db: PgPool) {
    let registries = Registries::start(&db).await;
    let session = format!("{}/v2/{REPO}/blobs/uploads/", registries.primary.url);
    let response = registries.primary.client().post(session).send();
    let session = response.await.unwrap().headers()[LOCATION].clone();
    let session = session.to_str().unwrap().to_owned();
    standby(&db).await;
    let (server, client) = (&registries.standby, registries.standby.client());
    let url = |path: &str| format!("{}/v2/{path}", server.url);
    let data = content(7, 500);
    let digest = sha256(&data);

    let uploads = url(&format!("{REPO}/blobs/uploads/"));
    let response = client.post(&uploads).send().await.unwrap();
    assert_eq!(failure(response).await, unavailable());
    let request = client.post(format!("{uploads}?digest={digest}"));
    let response = request.body(data.clone()).send().await.unwrap();
    assert_eq!(failure(response).await, unavailable());
    let mount = format!("mount={}&from={REPO}", registries.layer());
    let request = client.post(format!("{}?{mount}", url("library/other/blobs/uploads/")));
    assert_eq!(failure(request.send().await.unwrap()).await, unavailable());

    let session = format!("{}{session}", server.url);
    let response = client.get(&session).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let request = client.patch(&session).body(data.clone());
    assert_eq!(failure(request.send().await.unwrap()).await, unavailable());
    let request = client.put(format!("{session}?digest={digest}"));
    let response = request.body(data).send().await.unwrap();
    assert_eq!(failure(response).await, unavailable());
    let response = client.delete(&session).send().await.unwrap();
    assert_eq!(failure(response).await, unavailable());

    let manifests = url(&format!("{REPO}/manifests/stable"));
    let request = client.put(manifests).header(CONTENT_TYPE, OCI_MANIFEST);
    let request = request.body(registries.manifest.clone());
    assert_eq!(failure(request.send().await.unwrap()).await, unavailable());

    let latest = url(&format!("{REPO}/manifests/latest"));
    let response = client.get(latest).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    common::sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn answers_a_delete_on_a_standby_with_503(db: PgPool) {
    let registries = Registries::start(&db).await;
    let (server, client) = (&registries.standby, registries.standby.client());
    let url = |path: &str| format!("{}/v2/{REPO}/{path}", server.url);

    let digest = sha256(&registries.manifest);
    for reference in ["latest", &digest] {
        let manifests = url(&format!("manifests/{reference}"));
        let response = client.delete(manifests).send().await.unwrap();
        assert_eq!(failure(response).await, unavailable(), "{reference}");
    }
    let layer = url(&format!("blobs/{}", registries.layer()));
    let response = client.delete(&layer).send().await.unwrap();
    assert_eq!(failure(response).await, unavailable());

    let response = client.get(url("manifests/latest")).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let response = client.get(layer).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    common::sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn does_not_tell_a_pusher_that_it_keeps_a_blob_it_cannot_keep(db: PgPool) {
    let primary = TestServer::start(&db).await;
    let data = content(3, 500);
    let digest = sha256(&data);
    push_blob(&primary, REPO, &digest, &data).await;
    sqlx::query!("UPDATE repo_blobs SET orphaned_at = now()")
        .execute(&db)
        .await
        .unwrap();
    standby(&db).await;
    let server = TestServer::serve(standby_config(&db)).await;
    let url = format!("{}/v2/{REPO}/blobs/{digest}", server.url);

    let response = server.client().head(&url).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let response = server.client().get(&url).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(common::marked(&db, REPO, &digest).await, Some(true));
    common::sweep(&db).await;
}

#[sqlx::test(migrations = false)]
async fn answers_a_change_through_the_api_on_a_standby_with_503(db: PgPool) {
    let primary = TestServer::start(&db).await;
    let ci = robot(&db, "ci", false).await;
    let root = root_namespace(&mut db.acquire().await.unwrap()).await;
    common::namespace(&db, "library/", "private").await;
    let image = push(&primary, REPO, "latest", &index(&[])).await;
    standby(&db).await;
    let server = TestServer::serve(standby_config(&db)).await;
    let url = |path: &str| format!("{}/api/v1/{path}", server.url);
    let admin = |request: RequestBuilder| request.basic_auth(ADMIN, Some(ADMIN_PASSWORD));
    let namespace = format!("namespaces/{root}");
    let principal = format!("principals/{}", ci.id);

    let posts = [
        ("namespaces", json!({"prefix": "team/"})),
        ("principals", json!({"name": "deploy"})),
        (&format!("{principal}/tokens"), json!({"name": "laptop"})),
    ];
    for (path, body) in posts {
        let request = admin(client().post(url(path)));
        assert_eq!(refusal(request, Some(body)).await, read_only(), "{path}");
    }
    let puts = [
        (
            format!("{namespace}/grants/{}", ci.id),
            json!({"permissions": ["pull"]}),
        ),
        (
            format!("{namespace}/retention"),
            json!({"delete_untagged_after": "24h"}),
        ),
    ];
    for (path, body) in puts {
        let request = admin(client().put(url(&path)));
        assert_eq!(refusal(request, Some(body)).await, read_only(), "{path}");
    }
    let repository = format!("repositories/{REPO}");
    for (path, body) in [
        (&namespace, json!({"visibility": "public"})),
        (&principal, json!({"disabled": true})),
        (&repository, json!({"description": "The app."})),
    ] {
        let request = admin(client().patch(url(path)));
        assert_eq!(refusal(request, Some(body)).await, read_only(), "{path}");
    }
    let manifests = format!("{repository}/-/manifests");
    let (tag, manifest) = (
        format!("{manifests}/latest"),
        format!("{manifests}/{image}"),
    );
    for path in [&namespace, &principal, &tag, &manifest, &repository] {
        let request = admin(client().delete(url(path)));
        assert_eq!(refusal(request, None).await, read_only(), "{path}");
    }
    drop(primary);
}

#[sqlx::test(migrations = false)]
async fn does_not_start_on_a_standby_without_the_schema(db: PgPool) {
    standby(&db).await;

    let error = connect(&standby_config(&db).database).await.unwrap_err();
    assert_eq!(
        error.to_string(),
        "the database is read-only and its schema is not up to date: \
         it lacks migration 1, which shelter can't apply there"
    );
}

#[sqlx::test(migrations = false)]
async fn does_not_start_on_a_standby_with_an_older_schema(db: PgPool) {
    let content: Vec<Migration> = MIGRATOR.iter().take(1).cloned().collect();
    Migrator::with_migrations(content).run(&db).await.unwrap();
    standby(&db).await;

    let error = connect(&standby_config(&db).database).await.unwrap_err();
    assert_eq!(
        error.to_string(),
        "the database is read-only and its schema is not up to date: \
         it lacks migration 2, which shelter can't apply there"
    );
}

#[sqlx::test(migrations = false)]
async fn does_not_start_on_a_standby_with_a_schema_from_a_newer_version(db: PgPool) {
    let mut migrations: Vec<Migration> = MIGRATOR.iter().cloned().collect();
    let next = migrations.iter().map(|m| m.version).max().unwrap() + 1;
    migrations.push(Migration::new(
        next,
        "from a newer version".into(),
        MigrationType::Simple,
        "CREATE TABLE newer ()".into_sql_str(),
        false,
    ));
    let migrator = Migrator::with_migrations(migrations);
    migrator.run(&db).await.unwrap();
    standby(&db).await;

    let error = connect(&standby_config(&db).database).await.unwrap_err();
    assert_eq!(
        error.to_string(),
        format!(
            "the database was migrated by a newer version of shelter: \
             this one doesn't know migration {next}"
        )
    );
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn starts_on_a_standby_with_the_schema(db: PgPool) {
    standby(&db).await;

    let pool = connect(&standby_config(&db).database).await.unwrap();

    assert!(db::read_only(pool.pool()).await.unwrap());
    assert!(!db::read_only(&db).await.unwrap());
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn knows_a_write_that_a_standby_refused(db: PgPool) {
    let key = Key::parse("blobs/00000000-0000-4000-8000-000000000000").unwrap();
    deletions::enqueue(&db, &key).await.unwrap();
    let replica = standby(&db).await;

    let error = deletions::enqueue(&replica, &key).await.unwrap_err();
    assert!(db::refused_write(&error.into()));
    let error = deletions::drain(&replica, &dev_store()).await.unwrap_err();
    assert!(db::refused_write(&error), "{error:#}");
    let error = gc::collect(&replica, Duration::ZERO).await.unwrap_err();
    assert!(db::refused_write(&error), "{error:#}");

    let error = sqlx::query!("SELECT id FROM repos WHERE name = (1 / $1::int)::text", 0);
    let error = error.fetch_all(&replica).await.unwrap_err();
    assert!(!db::refused_write(&error.into()));
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn lets_the_jobs_wait_on_a_standby(db: PgPool) {
    let key = Key::parse("blobs/00000000-0000-4000-8000-000000000000").unwrap();
    deletions::enqueue(&db, &key).await.unwrap();
    let replica = standby(&db).await;
    let interval = Duration::from_millis(10);
    let metrics = Arc::new(Metrics::new());
    let uses = Arc::new(Uses::default());
    uses.note(1, Utc::now());
    let (pool, store) = (|| Db::from(replica.clone()), dev_store);
    let counts = || Arc::clone(&metrics);
    let jobs = [
        tokio::spawn(retention::run(pool(), counts(), interval)),
        tokio::spawn(gc::run(pool(), counts(), Duration::ZERO, interval)),
        tokio::spawn(janitor::run(
            pool(),
            store(),
            counts(),
            Duration::ZERO,
            interval,
        )),
        tokio::spawn(scrub::run(
            pool(),
            store(),
            counts(),
            0,
            Duration::ZERO,
            interval,
        )),
        tokio::spawn(deletions::run(pool(), store(), counts(), interval)),
        tokio::spawn(events::run(
            pool(),
            counts(),
            Keep {
                content: Some(Duration::from_secs(1)),
                changes: Some(Duration::from_secs(1)),
            },
            interval,
        )),
        tokio::spawn(tokens::record_uses(pool(), Arc::clone(&uses), interval)),
    ];

    sleep(Duration::from_millis(500)).await;

    let metrics = metrics.render();
    for job in ["retention", "gc", "janitor", "scrub", "deletions", "events"] {
        for result in ["ok", "failed"] {
            let passes =
                format!(r#"shelter_job_passes_total{{shelter_job="{job}",result="{result}"}}"#);
            assert_eq!(sample(&metrics, &passes), Some(0.0), "{passes}");
        }
    }
    assert!(uses.has_unrecorded());
    for job in jobs {
        assert!(!job.is_finished());
        job.abort();
    }
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn lets_a_job_go_on_once_the_database_takes_writes(db: PgPool) {
    standby(&db).await;
    let switch = Switch::to_standby(&db).await;
    let pool = Db::from(switch.pool(&db));
    let recheck = Duration::from_millis(10);

    let mut writable = pin!(db::writable(&pool, "test", recheck));
    let waited = timeout(Duration::from_millis(300), &mut writable).await;
    assert!(waited.is_err());

    switch.lead_to_primary();
    let waited = timeout(Duration::from_secs(10), writable).await;
    waited.expect("the job went on waiting");
    timeout(
        Duration::from_secs(10),
        db::writable(&db.into(), "test", recheck),
    )
    .await
    .expect("a job waited for a database that takes writes");
}

#[sqlx::test(migrations = false)]
async fn takes_writes_again_without_a_restart(db: PgPool) {
    let primary = TestServer::start(&db).await;
    let manifest = image_in(&primary, REPO, 1).await;
    push(&primary, REPO, "latest", &manifest).await;
    standby(&db).await;
    let switch = Switch::to_standby(&db).await;
    let server = TestServer::serve(switch.config(&db)).await;
    let latest = format!("{}/v2/{REPO}/manifests/latest", server.url);
    let stable = format!("{}/v2/{REPO}/manifests/stable", server.url);
    let put = || {
        let request = server.client().put(&stable);
        let request = request.header(CONTENT_TYPE, OCI_MANIFEST);
        request.body(manifest.clone()).send()
    };

    let response = server.client().get(&latest).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(failure(put().await.unwrap()).await, unavailable());
    let metrics = server.metrics().await;
    assert_eq!(sample(&metrics, "shelter_database_read_only"), Some(1.0));

    switch.lead_to_primary();

    assert_eq!(put().await.unwrap().status(), StatusCode::CREATED);
    let response = server.client().get(&stable).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let metrics = server.metrics().await;
    assert_eq!(sample(&metrics, "shelter_database_read_only"), Some(0.0));
    common::sweep(&db).await;
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn brings_the_managed_principals_up_to_date_once_it_can(db: PgPool) {
    standby(&db).await;
    let switch = Switch::to_standby(&db).await;
    let file = dev_config(&db).auth.principals_file.unwrap();

    let managed = Principals::load(switch.pool(&db).into(), Some(&file)).await;
    let managed = Arc::new(managed.unwrap());
    assert_eq!(managed.len(), 1);
    let login = async || managed.principal(ADMIN, ADMIN_PASSWORD).await.unwrap();
    assert_eq!(login().await, None);
    let following = tokio::spawn({
        let managed = Arc::clone(&managed);
        async move { managed.follow(Duration::from_millis(10)).await }
    });

    switch.lead_to_primary();

    eventually("the database never got the robot of the file", async || {
        login().await.is_some_and(|admin| admin.admin)
    })
    .await;
    following.abort();
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn leaves_the_managed_principals_that_a_standby_has_as_the_file_does(db: PgPool) {
    let file = dev_config(&db).auth.principals_file.unwrap();
    Principals::load(db.clone().into(), Some(&file))
        .await
        .unwrap();
    standby(&db).await;
    let switch = Switch::to_standby(&db).await;

    let managed = Principals::load(switch.pool(&db).into(), Some(&file)).await;
    let managed = Arc::new(managed.unwrap());
    let login = async || managed.principal(ADMIN, ADMIN_PASSWORD).await.unwrap();
    assert!(login().await.is_some());
    let following = tokio::spawn({
        let managed = Arc::clone(&managed);
        async move { managed.follow(Duration::from_millis(10)).await }
    });

    switch.lead_to_primary();
    sqlx::query!("UPDATE principals SET disabled = true")
        .execute(&db)
        .await
        .unwrap();
    sleep(Duration::from_millis(300)).await;
    assert_eq!(login().await, None);
    following.abort();
}

#[sqlx::test(migrations = false)]
async fn logs_a_token_in_on_a_standby_and_records_its_use_later(db: PgPool) {
    let primary = TestServer::start(&db).await;
    let ci = robot(&db, "ci", false).await;
    let secret = token(&db, &ci, None).await;
    let replica = standby(&db).await;
    let server = TestServer::serve(standby_config(&db)).await;
    let last_used = async || {
        sqlx::query_scalar!(
            "SELECT last_used_at FROM tokens WHERE principal_id = $1",
            ci.id
        )
        .fetch_one(&db)
        .await
        .unwrap()
    };

    let request = client().get(format!("{}/token", server.url));
    let request = request.basic_auth("ci", Some(secret.expose()));
    assert_eq!(request.send().await.unwrap().status(), StatusCode::OK);

    let uses = &server.token_uses;
    assert!(uses.has_unrecorded());
    assert!(uses.record(&replica, Utc::now()).await.is_err());
    assert!(uses.has_unrecorded());
    assert_eq!(last_used().await, None);

    assert_eq!(uses.record(&db, Utc::now()).await.unwrap(), 1);
    assert!(!uses.has_unrecorded());
    let age = Utc::now() - last_used().await.unwrap();
    assert!(age < TimeDelta::minutes(1), "{age}");
    drop(primary);
}

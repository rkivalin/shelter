//! The token service.

use std::time::SystemTime;

use chrono::{TimeDelta, Utc};
use reqwest::header::{CACHE_CONTROL, CONTENT_TYPE, WWW_AUTHENTICATE};
use reqwest::{RequestBuilder, Response, StatusCode};
use serde_json::{Value, json};
use shelter::access::bearer::{Claims, Signer};
use shelter::access::tokens::AccessToken;
use sqlx::PgPool;

use crate::common::{TestServer, client, dev_config, grant, namespace, robot, token};

struct Registry {
    server: TestServer,
    signer: Signer,
}

impl Registry {
    async fn start(db: &PgPool) -> Self {
        let config = dev_config(db);
        let signer = Signer::new(&config.auth, &config.external_url);
        let server = TestServer::start_with(config).await;
        Self { server, signer }
    }

    /// `GET /token` with `scopes`.
    fn get(&self, scopes: &[&str]) -> RequestBuilder {
        let query: Vec<_> = scopes.iter().map(|&scope| ("scope", scope)).collect();
        let query = serde_urlencoded(&query);
        client().get(format!(
            "{}/token?service=127.0.0.1:5000&{query}",
            self.server.url
        ))
    }

    /// `POST /token` with the form `fields`.
    fn post(&self, fields: &[(&str, &str)]) -> RequestBuilder {
        client()
            .post(format!("{}/token", self.server.url))
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(serde_urlencoded(fields))
    }

    /// The claims of the token that `response` carries.
    async fn claims(&self, response: Response) -> Claims {
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
        let body: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
        let token = body["token"].as_str().unwrap();
        assert_eq!(body["access_token"], token);
        assert_eq!(body["expires_in"], 300);
        let issued_at = body["issued_at"].as_str().unwrap();
        let issued_at = humantime::parse_rfc3339(issued_at).unwrap();
        let age = SystemTime::now().duration_since(issued_at).unwrap();
        assert!(age.as_secs() < 60, "{age:?}");
        self.signer.verify(token, SystemTime::now()).unwrap()
    }
}

fn serde_urlencoded(fields: &[(&str, &str)]) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(fields)
        .finish()
}

/// The `access` claims of `claims`, as JSON.
fn access(claims: &Claims) -> Value {
    serde_json::to_value(&claims.access).unwrap()
}

async fn assert_unauthorized(response: Response) {
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        response.headers()[WWW_AUTHENTICATE],
        r#"Basic realm="shelter", charset="UTF-8""#
    );
    let body: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    assert_eq!(body["errors"][0]["code"], "UNAUTHORIZED");
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn gives_an_anonymous_client_what_everyone_may_do(db: PgPool) {
    let registry = Registry::start(&db).await;
    namespace(&db, "public/", "public").await;

    let response = registry.get(&[]).send().await.unwrap();
    let claims = registry.claims(response).await;
    assert_eq!(claims.sub, None);
    assert_eq!(claims.iss, "127.0.0.1:5000");
    assert_eq!(access(&claims), json!([]));

    let scopes = [
        "repository:public/app:pull,push",
        "repository:private/app:pull",
    ];
    let response = registry.get(&scopes).send().await.unwrap();
    let claims = registry.claims(response).await;
    assert_eq!(
        access(&claims),
        json!([{"type": "repository", "name": "public/app", "actions": ["pull"]}])
    );
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn gives_a_principal_what_its_grants_allow(db: PgPool) {
    let registry = Registry::start(&db).await;
    let team = namespace(&db, "team/", "private").await;
    let ci = robot(&db, "ci", false).await;
    grant(&db, team, &ci, &["push"]).await;
    let secret = token(&db, &ci, None).await;

    let scopes = [
        "repository:team/app:pull,push,delete,*",
        "repository:other/app:pull",
        "registry:catalog:*",
    ];
    let response = registry
        .get(&scopes)
        .basic_auth("ci", Some(secret.expose()));
    let claims = registry.claims(response.send().await.unwrap()).await;
    assert_eq!(claims.sub.as_deref(), Some("ci"));
    assert_eq!(
        access(&claims),
        json!([
            {"type": "repository", "name": "team/app", "actions": ["pull", "push"]},
            {"type": "registry", "name": "catalog", "actions": ["*"]},
        ])
    );
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn gives_a_global_admin_everything_in_a_namespace(db: PgPool) {
    let registry = Registry::start(&db).await;
    let admin = robot(&db, "admin", true).await;
    let secret = token(&db, &admin, None).await;

    let scopes = ["repository:library/app:*,delete,pull,push"];
    let response = registry
        .get(&scopes)
        .basic_auth("admin", Some(secret.expose()));
    let claims = registry.claims(response.send().await.unwrap()).await;
    assert_eq!(claims.access[0].actions, ["*", "delete", "pull", "push"]);

    sqlx::query!("DELETE FROM namespaces")
        .execute(&db)
        .await
        .unwrap();
    let response = registry
        .get(&scopes)
        .basic_auth("admin", Some(secret.expose()));
    let claims = registry.claims(response.send().await.unwrap()).await;
    assert_eq!(access(&claims), json!([]));
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn merges_the_scopes_of_one_resource(db: PgPool) {
    let registry = Registry::start(&db).await;
    let admin = robot(&db, "admin", true).await;
    let secret = token(&db, &admin, None).await;

    let scopes = [
        "repository:library/app:pull repository:library/base:pull",
        "repository:library/app:push,pull",
        "repository(plugin):library/app:delete",
    ];
    let response = registry
        .get(&scopes)
        .basic_auth("admin", Some(secret.expose()));
    let claims = registry.claims(response.send().await.unwrap()).await;
    assert_eq!(
        access(&claims),
        json!([
            {"type": "repository", "name": "library/app", "actions": ["pull", "push", "delete"]},
            {"type": "repository", "name": "library/base", "actions": ["pull"]},
        ])
    );
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn leaves_out_what_it_does_not_know(db: PgPool) {
    let registry = Registry::start(&db).await;
    let admin = robot(&db, "admin", true).await;
    let secret = token(&db, &admin, None).await;

    let long = format!("repository:{}:pull", "a".repeat(250));
    let scopes = [
        "repository:Library/App:pull",
        "repository:library/app:read,write",
        "registry:catalog:pull",
        "registry:other:*",
        "plugin:library/app:pull",
        "repository:library/app",
        &long,
    ];
    let response = registry
        .get(&scopes)
        .basic_auth("admin", Some(secret.expose()));
    let claims = registry.claims(response.send().await.unwrap()).await;
    assert_eq!(access(&claims), json!([]));
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn refuses_too_many_scopes(db: PgPool) {
    let registry = Registry::start(&db).await;
    let scopes: Vec<String> = (0..=100)
        .map(|index| format!("repository:app{index}:pull"))
        .collect();
    let scopes: Vec<&str> = scopes.iter().map(String::as_str).collect();
    let response = registry.get(&scopes).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let response = registry.get(&scopes[..100]).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn refuses_bad_credentials(db: PgPool) {
    let registry = Registry::start(&db).await;
    let ci = robot(&db, "ci", false).await;
    let secret = token(&db, &ci, None).await;
    let expired = token(&db, &ci, Some("-1 second")).await;
    let other = AccessToken::generate().unwrap();
    let disabled = robot(&db, "disabled", false).await;
    let disabled_secret = token(&db, &disabled, None).await;
    sqlx::query!("UPDATE principals SET disabled = true WHERE name = 'disabled'")
        .execute(&db)
        .await
        .unwrap();

    for (user, password) in [
        ("other", secret.expose()),
        ("CI", secret.expose()),
        ("", secret.expose()),
        ("ci", expired.expose()),
        ("ci", other.expose()),
        ("ci", "password"),
        ("ci", ""),
        ("disabled", disabled_secret.expose()),
    ] {
        let response = registry.get(&[]).basic_auth(user, Some(password));
        assert_unauthorized(response.send().await.unwrap()).await;
    }
    for authorization in [
        "Basic",
        "Basic !!!",
        "Basic Y2k=",
        &format!("Bearer {}", secret.expose()),
    ] {
        let response = registry.get(&[]).header("authorization", authorization);
        assert_unauthorized(response.send().await.unwrap()).await;
    }

    let response = registry.get(&[]).basic_auth("ci", Some(secret.expose()));
    let response = response.send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn takes_the_oauth_form(db: PgPool) {
    let registry = Registry::start(&db).await;
    let ci = robot(&db, "ci", true).await;
    let secret = token(&db, &ci, None).await;

    let response = registry.post(&[
        ("grant_type", "password"),
        ("service", "127.0.0.1:5000"),
        ("client_id", "containerd-client"),
        ("username", "ci"),
        ("password", secret.expose()),
        (
            "scope",
            "repository:library/app:pull repository:library/base:pull",
        ),
        ("scope", "repository:library/app:push"),
    ]);
    let claims = registry.claims(response.send().await.unwrap()).await;
    assert_eq!(claims.sub.as_deref(), Some("ci"));
    assert_eq!(
        access(&claims),
        json!([
            {"type": "repository", "name": "library/app", "actions": ["pull", "push"]},
            {"type": "repository", "name": "library/base", "actions": ["pull"]},
        ])
    );

    let response = registry.post(&[
        ("grant_type", "refresh_token"),
        ("refresh_token", secret.expose()),
        ("scope", "repository:library/app:pull"),
    ]);
    let claims = registry.claims(response.send().await.unwrap()).await;
    assert_eq!(claims.sub.as_deref(), Some("ci"));
    assert!(claims.allows("repository", "library/app", "pull"));
}

#[sqlx::test(migrator = "shelter::db::MIGRATOR")]
async fn refuses_a_bad_oauth_form(db: PgPool) {
    let registry = Registry::start(&db).await;
    let ci = robot(&db, "ci", false).await;
    let secret = token(&db, &ci, None).await;
    let other = AccessToken::generate().unwrap();

    for fields in [
        &[("grant_type", "password"), ("username", "ci")][..],
        &[("grant_type", "password"), ("password", secret.expose())],
        &[
            ("grant_type", "password"),
            ("username", "other"),
            ("password", secret.expose()),
        ],
        &[("grant_type", "refresh_token")],
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", other.expose()),
        ],
        &[("grant_type", "refresh_token"), ("refresh_token", "token")],
    ] {
        let response = registry.post(fields).send().await.unwrap();
        assert_unauthorized(response).await;
    }

    for fields in [
        &[][..],
        &[
            ("grant_type", "client_credentials"),
            ("username", "ci"),
            ("password", secret.expose()),
        ],
    ] {
        let response = registry.post(fields).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
        assert_eq!(body["errors"][0]["code"], "UNSUPPORTED");
    }
}

#[sqlx::test(migrations = false)]
async fn notes_the_use_of_a_token_and_writes_nothing(db: PgPool) {
    let registry = Registry::start(&db).await;
    let ci = robot(&db, "ci", false).await;
    let secret = token(&db, &ci, None).await;
    let uses = &registry.server.token_uses;
    let last_used = async || {
        let token = sqlx::query_scalar!(
            "SELECT last_used_at FROM tokens WHERE principal_id = $1",
            ci.id
        );
        token.fetch_one(&db).await.unwrap()
    };

    let request = registry
        .get(&[])
        .basic_auth("deploy", Some(secret.expose()));
    let response = request.send().await.unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let other = AccessToken::generate().unwrap();
    let form = [
        ("grant_type", "refresh_token"),
        ("refresh_token", other.expose()),
    ];
    let response = registry.post(&form).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(!uses.has_unrecorded());

    let request = registry.get(&[]).basic_auth("ci", Some(secret.expose()));
    assert_eq!(request.send().await.unwrap().status(), StatusCode::OK);
    assert!(uses.has_unrecorded());
    assert_eq!(last_used().await, None);
    assert_eq!(uses.record(&db, Utc::now()).await.unwrap(), 1);
    let first = last_used().await.unwrap();
    assert!(Utc::now() - first < TimeDelta::minutes(1));

    let form = [
        ("grant_type", "refresh_token"),
        ("refresh_token", secret.expose()),
    ];
    let response = registry.post(&form).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(!uses.has_unrecorded());
    assert_eq!(last_used().await, Some(first));
}

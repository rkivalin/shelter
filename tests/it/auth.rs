//! Signing in to the UI: `/auth`, the sessions it opens, and the cookie
//! that the JSON API knows them by.

use std::collections::HashMap;
use std::fs;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response as Answer};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use reqwest::header::{
    AUTHORIZATION, CACHE_CONTROL, CONTENT_TYPE, COOKIE, LOCATION, RETRY_AFTER, SET_COOKIE,
};
use reqwest::redirect::Policy;
use reqwest::{Method, Response, StatusCode, Url};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use shelter::access::limits::SOURCE_FAILURES;
use shelter::access::sessions;
use shelter::access::tokens::AccessToken;
use shelter::config::{Config, Oidc, Secret};
use sqlx::PgPool;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use url::form_urlencoded;

use crate::common::{
    ADMIN, TestServer, dev_config, held_up, robot, standby, standby_config, token,
};

const PASSWORD: &str = "dev-admin-password";

const SESSION: &str = "shelter-session";
const SIGN_IN: &str = "shelter-sign-in";

const CLIENT_ID: &str = "shelter@registry";
const CLIENT_SECRET: &str = "oidc secret/+:";

/// Where the provider sends a browser back to: the callback at the
/// `external_url` of the dev configuration.
const CALLBACK: &str = "http://127.0.0.1:5000/auth/oidc/callback";

const READ_ONLY: &str = "the registry is read-only for now: it can't change what its database has";

/// A browser at the UI of a server: it keeps the cookies it is given and
/// sends them back, and follows no redirect by itself.
struct Browser {
    client: reqwest::Client,
    url: String,
    cookies: HashMap<String, String>,
}

impl Browser {
    fn at(server: &TestServer) -> Self {
        let client = reqwest::Client::builder().no_proxy();
        Self {
            client: client.redirect(Policy::none()).build().unwrap(),
            url: server.url.clone(),
            cookies: HashMap::new(),
        }
    }

    /// Sends a request to `path`, with the header that a change needs if
    /// `guarded`, and keeps or drops the cookies that the answer says to.
    async fn send(
        &mut self,
        method: Method,
        path: &str,
        guarded: bool,
        body: Option<Value>,
    ) -> Response {
        let mut request = self.client.request(method, format!("{}{path}", self.url));
        if !self.cookies.is_empty() {
            let cookies = self.cookies.iter();
            let cookies: Vec<String> = cookies
                .map(|(name, value)| format!("{name}={value}"))
                .collect();
            request = request.header(COOKIE, cookies.join("; "));
        }
        if guarded {
            request = request.header("X-Shelter-CSRF", "1");
        }
        if let Some(body) = body {
            request = request
                .header(CONTENT_TYPE, "application/json")
                .body(body.to_string());
        }
        let response = request.send().await.unwrap();
        for cookie in response.headers().get_all(SET_COOKIE) {
            let cookie = cookie.to_str().unwrap();
            let (pair, attributes) = cookie.split_once("; ").unwrap();
            let (name, value) = pair.split_once('=').unwrap();
            match attributes.contains("Max-Age=0") {
                true => self.cookies.remove(name),
                false => self.cookies.insert(name.to_owned(), value.to_owned()),
            };
        }
        response
    }

    async fn get(&mut self, path: &str) -> Response {
        self.send(Method::GET, path, false, None).await
    }

    /// Signs in with the credentials that `body` has.
    async fn sign_in(&mut self, body: Value) -> Response {
        let path = "/auth/session";
        self.send(Method::POST, path, true, Some(body)).await
    }

    /// The principal that the API takes the browser for, or the status
    /// of its refusal.
    async fn whoami(&mut self) -> Result<Value, StatusCode> {
        let response = self.get("/api/v1/principals/self").await;
        match response.status() {
            StatusCode::OK => Ok(json_of(response).await),
            status => Err(status),
        }
    }

    /// The name of the principal that the API takes the browser for.
    async fn name(&mut self) -> Option<String> {
        let principal = self.whoami().await.ok()?;
        Some(principal["name"].as_str().unwrap().to_owned())
    }
}

async fn json_of(response: Response) -> Value {
    serde_json::from_slice(&response.bytes().await.unwrap()).unwrap()
}

/// The status of `response` and the message of the error in it, which is
/// a JSON document.
async fn refusal(response: Response) -> (StatusCode, String) {
    let status = response.status();
    assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
    let body = json_of(response).await;
    (status, body["error"].as_str().unwrap().to_owned())
}

/// The code of the failure that `response` sends the browser to the
/// sign-in page of the UI with. The page leads back to `/`.
fn failure(response: &Response) -> String {
    let (code, return_to) = failure_returning(response);
    assert_eq!(return_to, None);
    code
}

/// The code of the failure that `response` sends the browser to the
/// sign-in page of the UI with, and the path that the page leads back to
/// unless that is `/`.
fn failure_returning(response: &Response) -> (String, Option<String>) {
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
    let location = response.headers()[LOCATION].to_str().unwrap();
    let query = location.strip_prefix("/sign-in?");
    let query = query.unwrap_or_else(|| panic!("{location}"));
    let mut query: HashMap<String, String> = form_urlencoded::parse(query.as_bytes())
        .into_owned()
        .collect();
    let code = query.remove("error").unwrap();
    let return_to = query.remove("return_to");
    assert!(query.is_empty(), "{location}");
    (code, return_to)
}

/// The sessions that the database has: the id of the principal of each,
/// whether a token signed it in, and for how many more seconds it lasts.
async fn sessions_in(db: &PgPool) -> Vec<(i64, bool, f64)> {
    let sessions = sqlx::query!(
        r#"SELECT principal_id, token_id IS NOT NULL AS "by_token!",
                  extract(epoch FROM expires_at - now())::float8 AS "left!"
           FROM sessions
           ORDER BY created_at"#
    )
    .fetch_all(db)
    .await
    .unwrap();
    let sessions = sessions.into_iter();
    sessions
        .map(|session| (session.principal_id, session.by_token, session.left))
        .collect()
}

/// The changes to principals in the history, oldest first: the kind, the
/// actor and the detail of each.
async fn changes(db: &PgPool) -> Vec<(String, String, Value)> {
    let events = sqlx::query!(
        r#"SELECT kind, actor AS "actor!", detail FROM events
           WHERE kind LIKE 'principal.%'
           ORDER BY id"#
    )
    .fetch_all(db)
    .await
    .unwrap();
    let events = events.into_iter();
    events
        .map(|event| (event.kind, event.actor, event.detail))
        .collect()
}

fn change(kind: &str, actor: &str, detail: Value) -> (String, String, Value) {
    (kind.to_owned(), actor.to_owned(), detail)
}

#[sqlx::test(migrations = false)]
async fn signs_in_with_an_access_token(db: PgPool) {
    let server = TestServer::start(&db).await;
    let ci = robot(&db, "ci", false).await;
    let secret = token(&db, &ci, None).await;
    let mut browser = Browser::at(&server);
    assert_eq!(browser.whoami().await, Err(StatusCode::UNAUTHORIZED));

    let response = browser.sign_in(json!({"token": secret.expose()})).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
    let cookie = response.headers()[SET_COOKIE].to_str().unwrap();
    let id = &browser.cookies[SESSION].clone();
    assert_eq!(id.len(), 43);
    assert_eq!(
        cookie,
        format!("{SESSION}={id}; Path=/; Max-Age=604800; HttpOnly; SameSite=Lax")
    );

    let principal = browser.whoami().await.unwrap();
    assert_eq!(principal["name"], "ci");
    assert_eq!(principal["id"], ci.id);

    let stored = sqlx::query_scalar!("SELECT hash FROM sessions")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(stored, Sha256::digest(id).to_vec());
    let sessions = sessions_in(&db).await;
    let [(principal, by_token, left)] = sessions[..] else {
        panic!("{sessions:?}");
    };
    assert_eq!((principal, by_token), (ci.id, true));
    let week = sessions::LIFETIME.as_secs_f64();
    assert!((week - 60.0..=week).contains(&left), "{left}");
}

#[sqlx::test(migrations = false)]
async fn signs_in_with_a_name_and_a_password(db: PgPool) {
    let server = TestServer::start(&db).await;
    let ci = robot(&db, "ci", false).await;
    let secret = token(&db, &ci, None).await;

    let mut browser = Browser::at(&server);
    let credentials = json!({"name": ADMIN, "password": PASSWORD});
    let response = browser.sign_in(credentials).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let principal = browser.whoami().await.unwrap();
    assert_eq!(principal["name"], ADMIN);
    assert_eq!(principal["managed"], true);
    let admin = principal["id"].as_i64().unwrap();

    let mut browser = Browser::at(&server);
    let credentials = json!({"name": "ci", "password": secret.expose()});
    let response = browser.sign_in(credentials).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(browser.name().await.as_deref(), Some("ci"));

    let sessions = sessions_in(&db).await;
    let sessions: Vec<(i64, bool)> = sessions.iter().map(|&(id, by, _)| (id, by)).collect();
    assert_eq!(sessions, [(admin, false), (ci.id, true)]);

    let credentials = json!({"name": ADMIN, "password": PASSWORD});
    let response = browser.sign_in(credentials).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(browser.name().await.as_deref(), Some(ADMIN));
    let sessions = sessions_in(&db).await;
    let sessions: Vec<i64> = sessions.iter().map(|&(id, ..)| id).collect();
    assert_eq!(sessions, [admin, admin]);
}

#[sqlx::test(migrations = false)]
async fn refuses_a_sign_in_with_credentials_it_does_not_take(db: PgPool) {
    let server = TestServer::start(&db).await;
    let ci = robot(&db, "ci", false).await;
    let secret = token(&db, &ci, None).await;
    let expired = token(&db, &ci, Some("-1 second")).await;
    let unknown = AccessToken::generate().unwrap();
    let mut browser = Browser::at(&server);

    for credentials in [
        json!({"token": unknown.expose()}),
        json!({"token": expired.expose()}),
        json!({"token": "secret"}),
        json!({"name": ADMIN, "password": "secret"}),
        json!({"name": "deploy", "password": secret.expose()}),
    ] {
        let response = browser.sign_in(credentials.clone()).await;
        assert!(response.headers().get(SET_COOKIE).is_none());
        let (status, _) = refusal(response).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{credentials}");
    }
    for credentials in [
        json!({}),
        json!({"name": ADMIN}),
        json!({"password": PASSWORD}),
        json!({"token": secret.expose(), "name": "ci"}),
        json!({"token": secret.expose(), "remember": true}),
        json!([secret.expose()]),
    ] {
        let (status, _) = refusal(browser.sign_in(credentials.clone()).await).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{credentials}");
    }

    let credentials = json!({"token": secret.expose()});
    let response = browser.send(Method::POST, "/auth/session", false, Some(credentials));
    let (status, message) = refusal(response.await).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(message.contains("X-Shelter-CSRF"), "{message}");

    assert!(browser.cookies.is_empty());
    assert_eq!(sessions_in(&db).await, []);
}

#[sqlx::test(migrations = false)]
async fn limits_the_sign_ins_that_fail(db: PgPool) {
    let server = TestServer::start(&db).await;
    let ci = robot(&db, "ci", false).await;
    let secret = token(&db, &ci, None).await;
    let mut browser = Browser::at(&server);

    for _ in 0..SOURCE_FAILURES {
        let unknown = AccessToken::generate().unwrap();
        let response = browser.sign_in(json!({"token": unknown.expose()})).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
    let response = browser.sign_in(json!({"token": secret.expose()})).await;
    assert!(response.headers().contains_key(RETRY_AFTER));
    let (status, _) = refusal(response).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert!(browser.cookies.is_empty());
}

#[sqlx::test(migrations = false)]
async fn asks_a_browser_for_a_header_with_every_change(db: PgPool) {
    let server = TestServer::start(&db).await;
    let mut browser = Browser::at(&server);
    let credentials = json!({"name": ADMIN, "password": PASSWORD});
    browser.sign_in(credentials).await;
    let path = "/api/v1/principals";

    let robot = Some(json!({"name": "ci"}));
    let response = browser.send(Method::POST, path, false, robot.clone());
    let (status, message) = refusal(response.await).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(message.contains("X-Shelter-CSRF"), "{message}");
    let listed = json_of(browser.get(path).await).await;
    assert_eq!(listed["principals"].as_array().unwrap().len(), 1);

    let response = browser.send(Method::POST, path, true, robot).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let created = json_of(response).await["id"].as_i64().unwrap();
    let path = format!("{path}/{created}");
    let response = browser.send(Method::DELETE, &path, false, None).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let response = browser.send(Method::DELETE, &path, true, None).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);

    let dry_run = "/api/v1/namespaces/1/retention/dry-run";
    let response = browser.send(Method::POST, dry_run, false, Some(json!({})));
    assert_eq!(response.await.status(), StatusCode::FORBIDDEN);
}

#[sqlx::test(migrations = false)]
async fn takes_credentials_before_a_cookie(db: PgPool) {
    let server = TestServer::start(&db).await;
    let ci = robot(&db, "ci", false).await;
    let secret = token(&db, &ci, None).await;
    let mut browser = Browser::at(&server);
    browser
        .sign_in(json!({"name": ADMIN, "password": PASSWORD}))
        .await;
    let cookie = format!("{SESSION}={}", browser.cookies[SESSION]);
    let url = format!("{}/api/v1/principals/self", server.url);

    let request = browser.client.get(&url).header(COOKIE, &cookie);
    let response = request.bearer_auth(secret.expose()).send().await.unwrap();
    assert_eq!(json_of(response).await["name"], "ci");

    let unknown = AccessToken::generate().unwrap();
    let request = browser.client.get(&url).header(COOKIE, &cookie);
    let response = request.bearer_auth(unknown.expose()).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(response.headers().get(SET_COOKIE).is_none());

    let tokens = format!("{}/api/v1/principals/self/tokens", server.url);
    let request = browser.client.post(tokens).bearer_auth(secret.expose());
    let request = request.header(COOKIE, &cookie);
    let request = request.header(CONTENT_TYPE, "application/json");
    let response = request.body(r#"{"name": "laptop"}"#).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
}

#[sqlx::test(migrations = false)]
async fn says_who_signed_in(db: PgPool) {
    let server = TestServer::start(&db).await;
    let mut browser = Browser::at(&server);
    let response = browser.get("/auth/session").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
    assert_eq!(json_of(response).await, json!({"principal": null}));

    browser
        .sign_in(json!({"name": ADMIN, "password": PASSWORD}))
        .await;
    let response = browser.get("/auth/session").await;
    let session = json_of(response).await;
    assert_eq!(session["principal"], browser.whoami().await.unwrap());
    assert_eq!(session["principal"]["name"], ADMIN);

    sqlx::query!("DELETE FROM sessions")
        .execute(&db)
        .await
        .unwrap();
    let (status, message) = refusal(browser.get("/auth/session").await).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(message, "the session is over: sign in again");
    assert!(browser.cookies.is_empty());
    let response = browser.get("/auth/session").await;
    assert_eq!(json_of(response).await, json!({"principal": null}));
}

#[sqlx::test(migrations = false)]
async fn signs_out(db: PgPool) {
    let server = TestServer::start(&db).await;
    let mut browser = Browser::at(&server);
    let credentials = json!({"name": ADMIN, "password": PASSWORD});
    browser.sign_in(credentials.clone()).await;
    let mut other = Browser::at(&server);
    other.sign_in(credentials).await;
    let id = browser.cookies[SESSION].clone();

    let response = browser.send(Method::DELETE, "/auth/session", false, None);
    let (status, _) = refusal(response.await).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(browser.name().await.as_deref(), Some(ADMIN));

    let response = browser.send(Method::DELETE, "/auth/session", true, None);
    let response = response.await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        response.headers()[SET_COOKIE],
        format!("{SESSION}=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax")
    );
    assert!(browser.cookies.is_empty());
    assert_eq!(browser.whoami().await, Err(StatusCode::UNAUTHORIZED));
    assert_eq!(sessions_in(&db).await.len(), 1);
    assert_eq!(other.name().await.as_deref(), Some(ADMIN));

    browser.cookies.insert(SESSION.to_owned(), id);
    let response = browser.get("/api/v1/principals/self").await;
    assert_eq!(
        response.headers()[SET_COOKIE],
        format!("{SESSION}=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax")
    );
    let (status, message) = refusal(response).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(message, "the session is over: sign in again");
    assert!(browser.cookies.is_empty());

    let response = browser.send(Method::DELETE, "/auth/session", true, None);
    assert_eq!(response.await.status(), StatusCode::NO_CONTENT);
}

#[sqlx::test(migrations = false)]
async fn ends_a_session_with_its_principal(db: PgPool) {
    let server = TestServer::start(&db).await;
    let ci = robot(&db, "ci", false).await;
    let secret = token(&db, &ci, None).await;
    let mut browser = Browser::at(&server);
    browser.sign_in(json!({"token": secret.expose()})).await;
    let mut admin = Browser::at(&server);
    admin
        .sign_in(json!({"name": ADMIN, "password": PASSWORD}))
        .await;
    assert_eq!(sessions_in(&db).await.len(), 2);

    let path = format!("/api/v1/principals/{}", ci.id);
    let disabled = |disabled: bool| Some(json!({"disabled": disabled}));
    let response = admin.send(Method::PATCH, &path, true, disabled(true));
    assert_eq!(response.await.status(), StatusCode::OK);
    assert_eq!(browser.whoami().await, Err(StatusCode::UNAUTHORIZED));
    assert_eq!(sessions_in(&db).await.len(), 1);

    let response = browser.sign_in(json!({"token": secret.expose()})).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let response = admin.send(Method::PATCH, &path, true, disabled(false));
    assert_eq!(response.await.status(), StatusCode::OK);
    assert_eq!(browser.whoami().await, Err(StatusCode::UNAUTHORIZED));

    browser.sign_in(json!({"token": secret.expose()})).await;
    assert_eq!(browser.name().await.as_deref(), Some("ci"));
    sqlx::query!("UPDATE principals SET disabled = true WHERE id = $1", ci.id)
        .execute(&db)
        .await
        .unwrap();
    assert_eq!(browser.whoami().await, Err(StatusCode::UNAUTHORIZED));

    browser
        .sign_in(json!({"name": ADMIN, "password": PASSWORD}))
        .await;
    let response = admin.send(Method::DELETE, &path, true, None).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(sessions_in(&db).await.len(), 2);
}

#[sqlx::test(migrations = false)]
async fn ends_a_session_with_the_token_that_signed_it_in(db: PgPool) {
    let server = TestServer::start(&db).await;
    let ci = robot(&db, "ci", false).await;
    let kept = token(&db, &ci, None).await;
    let deleted = token(&db, &ci, None).await;
    let short = token(&db, &ci, Some("1 hour")).await;

    let mut browser = Browser::at(&server);
    browser.sign_in(json!({"token": kept.expose()})).await;
    let mut other = Browser::at(&server);
    other.sign_in(json!({"token": deleted.expose()})).await;
    let mut brief = Browser::at(&server);
    brief.sign_in(json!({"token": short.expose()})).await;
    let sessions = sessions_in(&db).await;
    let left = sessions[2].2;
    assert!((3540.0..=3600.0).contains(&left), "{left}");

    let tokens = json_of(browser.get("/api/v1/principals/self/tokens").await).await;
    let tokens = tokens["tokens"].as_array().unwrap();
    let named = |token: &AccessToken| {
        let found = tokens.iter().find(|known| known["name"] == token.expose());
        found.unwrap()["id"].as_i64().unwrap()
    };
    let path = format!("/api/v1/principals/self/tokens/{}", named(&deleted));
    let response = browser.send(Method::DELETE, &path, true, None).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(other.whoami().await, Err(StatusCode::UNAUTHORIZED));
    assert_eq!(browser.name().await.as_deref(), Some("ci"));
    assert_eq!(brief.name().await.as_deref(), Some("ci"));

    sqlx::query!(
        "UPDATE sessions SET expires_at = now() WHERE token_id = $1",
        named(&short)
    )
    .execute(&db)
    .await
    .unwrap();
    assert_eq!(brief.whoami().await, Err(StatusCode::UNAUTHORIZED));
    assert_eq!(browser.name().await.as_deref(), Some("ci"));
    assert_eq!(sessions::expire(&db).await.unwrap(), 1);
    assert_eq!(sessions::expire(&db).await.unwrap(), 0);
    assert_eq!(sessions_in(&db).await.len(), 1);
}

#[sqlx::test(migrations = false)]
async fn ends_the_sessions_of_a_robot_that_left_the_principals_file(db: PgPool) {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("principals.toml");
    let mut config = dev_config(&db);
    fs::copy(config.auth.principals_file.unwrap(), &file).unwrap();
    config.auth.principals_file = Some(file.clone());
    let server = TestServer::start_with(config).await;
    let mut browser = Browser::at(&server);
    let credentials = json!({"name": ADMIN, "password": PASSWORD});
    browser.sign_in(credentials.clone()).await;
    assert_eq!(browser.name().await.as_deref(), Some(ADMIN));

    let robots = fs::read_to_string(&file).unwrap();
    fs::write(&file, "").unwrap();
    server.managed.reload().await.unwrap();
    assert_eq!(browser.whoami().await, Err(StatusCode::UNAUTHORIZED));
    assert_eq!(sessions_in(&db).await, []);

    fs::write(&file, robots).unwrap();
    server.managed.reload().await.unwrap();
    assert_eq!(browser.whoami().await, Err(StatusCode::UNAUTHORIZED));
    browser.sign_in(credentials).await;
    assert_eq!(browser.name().await.as_deref(), Some(ADMIN));
}

#[sqlx::test(migrations = false)]
async fn refuses_a_sign_in_with_a_token_whose_principal_is_deleted_meanwhile(db: PgPool) {
    let server = TestServer::start(&db).await;
    let ci = robot(&db, "ci", false).await;
    let secret = token(&db, &ci, None).await;
    let mut browser = Browser::at(&server);

    let mut deleting = db.begin().await.unwrap();
    sqlx::query!("DELETE FROM principals WHERE id = $1", ci.id)
        .execute(&mut *deleting)
        .await
        .unwrap();
    let delete = async {
        held_up(&db).await;
        deleting.commit().await.unwrap();
    };
    let credentials = json!({"token": secret.expose()});
    let (response, ()) = tokio::join!(browser.sign_in(credentials), delete);
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(browser.cookies.is_empty());
    assert_eq!(sessions_in(&db).await, []);
}

#[sqlx::test(migrations = false)]
async fn refuses_a_sign_in_with_a_token_that_is_deleted_meanwhile(db: PgPool) {
    let server = TestServer::start(&db).await;
    let ci = robot(&db, "ci", false).await;
    let secret = token(&db, &ci, None).await;
    let mut browser = Browser::at(&server);

    let mut deleting = db.begin().await.unwrap();
    sqlx::query!("DELETE FROM tokens WHERE principal_id = $1", ci.id)
        .execute(&mut *deleting)
        .await
        .unwrap();
    let delete = async {
        held_up(&db).await;
        deleting.commit().await.unwrap();
    };
    let credentials = json!({"token": secret.expose()});
    let (response, ()) = tokio::join!(browser.sign_in(credentials), delete);
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(browser.cookies.is_empty());
    assert_eq!(sessions_in(&db).await, []);
}

#[sqlx::test(migrations = false)]
async fn refuses_a_sign_in_with_a_password_whose_principal_is_deleted_meanwhile(db: PgPool) {
    let server = TestServer::start(&db).await;
    let mut browser = Browser::at(&server);

    let mut deleting = db.begin().await.unwrap();
    sqlx::query!("DELETE FROM principals WHERE name = $1", ADMIN)
        .execute(&mut *deleting)
        .await
        .unwrap();
    let delete = async {
        held_up(&db).await;
        deleting.commit().await.unwrap();
    };
    let credentials = json!({"name": ADMIN, "password": PASSWORD});
    let (response, ()) = tokio::join!(browser.sign_in(credentials), delete);
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(browser.cookies.is_empty());
    assert_eq!(sessions_in(&db).await, []);
}

#[sqlx::test(migrations = false)]
async fn refuses_a_sign_in_whose_principal_is_locked_and_then_deleted(db: PgPool) {
    let server = TestServer::start(&db).await;
    let ci = robot(&db, "ci", false).await;
    let secret = token(&db, &ci, None).await;
    let mut browser = Browser::at(&server);

    let mut deleting = db.begin().await.unwrap();
    sqlx::query!("SELECT id FROM principals WHERE id = $1 FOR UPDATE", ci.id)
        .fetch_one(&mut *deleting)
        .await
        .unwrap();
    let delete = async {
        held_up(&db).await;
        sqlx::query!("DELETE FROM principals WHERE id = $1", ci.id)
            .execute(&mut *deleting)
            .await
            .unwrap();
        deleting.commit().await.unwrap();
    };
    let credentials = json!({"token": secret.expose()});
    let (response, ()) = tokio::join!(browser.sign_in(credentials), delete);
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(browser.cookies.is_empty());
    assert_eq!(sessions_in(&db).await, []);
}

#[sqlx::test(migrations = false)]
async fn does_not_count_a_session_that_is_over_as_a_failed_login(db: PgPool) {
    let server = TestServer::start(&db).await;
    let mut browser = Browser::at(&server);
    for id in ["a".repeat(43), "not an id".to_owned(), String::new()] {
        for _ in 0..=SOURCE_FAILURES {
            browser.cookies.insert(SESSION.to_owned(), id.clone());
            assert_eq!(browser.whoami().await, Err(StatusCode::UNAUTHORIZED));
            assert!(browser.cookies.is_empty());
        }
    }
    let credentials = json!({"name": ADMIN, "password": PASSWORD});
    let response = browser.sign_in(credentials).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
}

#[sqlx::test(migrations = false)]
async fn knows_a_session_on_a_standby_and_opens_none_there(db: PgPool) {
    let primary = TestServer::start(&db).await;
    let mut browser = Browser::at(&primary);
    let credentials = json!({"name": ADMIN, "password": PASSWORD});
    browser.sign_in(credentials.clone()).await;
    standby(&db).await;
    let server = TestServer::serve(standby_config(&db)).await;
    browser.url = server.url.clone();

    assert_eq!(browser.name().await.as_deref(), Some(ADMIN));
    let namespaces = browser.get("/api/v1/namespaces").await;
    assert_eq!(namespaces.status(), StatusCode::OK);

    let read_only = (StatusCode::SERVICE_UNAVAILABLE, READ_ONLY.to_owned());
    let response = browser.send(Method::DELETE, "/auth/session", true, None);
    assert_eq!(refusal(response.await).await, read_only);
    assert_eq!(browser.name().await.as_deref(), Some(ADMIN));
    let mut other = Browser::at(&server);
    let response = other.sign_in(credentials).await;
    assert_eq!(refusal(response).await, read_only);
    assert!(other.cookies.is_empty());
    drop(primary);
}

/// A stand-in for an OIDC provider. It issues an ID token for each code
/// that a test has it [grant](Self::grant), to the client with
/// [`CLIENT_ID`] and [`CLIENT_SECRET`] that brings the code back from
/// [`CALLBACK`] with the verifier of its challenge. It signs the token
/// with a key that it publishes, `key-1`, unless a test has it
/// [sign with](Self::sign_with) another.
struct Idp {
    issuer: String,
    shared: Arc<Shared>,
    serving: JoinHandle<()>,
}

#[derive(Default)]
struct Shared {
    /// The issuer that the discovery document names.
    issuer: Mutex<String>,
    /// Whether the token endpoint takes the secret in the form only.
    secret_in_form: Mutex<bool>,
    codes: AtomicU32,
    grants: Mutex<HashMap<String, Grant>>,
    /// What the userinfo endpoint says, by access token.
    users: Mutex<HashMap<String, Value>>,
    /// The key that ID tokens are signed with, if they are signed.
    signer: Mutex<Option<SigningKey>>,
    /// The keys that the provider publishes.
    published: Mutex<Vec<SigningKey>>,
    /// How many times the keys were read.
    key_reads: AtomicU32,
}

/// A key that the provider signs ID tokens with, with ES256.
#[derive(Clone)]
struct SigningKey {
    id: String,
    pair: Arc<EcdsaKeyPair>,
}

impl SigningKey {
    /// A new key named `id`.
    fn new(id: &str) -> Self {
        let pair = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING).unwrap();
        Self {
            id: id.to_owned(),
            pair: Arc::new(pair),
        }
    }

    /// The public part of the key, as a JWK.
    fn jwk(&self) -> Value {
        let point = self.pair.public_key().as_ref();
        json!({
            "kty": "EC",
            "crv": "P-256",
            "kid": self.id,
            "use": "sig",
            "alg": "ES256",
            "x": URL_SAFE_NO_PAD.encode(&point[1..33]),
            "y": URL_SAFE_NO_PAD.encode(&point[33..]),
        })
    }

    /// `claims` as a JWT that the key signed.
    fn sign(&self, claims: &Value) -> String {
        let header = json!({"alg": "ES256", "typ": "JWT", "kid": self.id});
        let part = |value: &Value| URL_SAFE_NO_PAD.encode(value.to_string());
        let signed = format!("{}.{}", part(&header), part(claims));
        let signature = self.pair.sign(&SystemRandom::new(), signed.as_bytes());
        let signature = URL_SAFE_NO_PAD.encode(signature.unwrap());
        format!("{signed}.{signature}")
    }
}

struct Grant {
    challenge: String,
    claims: Value,
    userinfo: Option<Value>,
}

impl Idp {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let issuer = format!("http://{}", listener.local_addr().unwrap());
        let shared = Arc::new(Shared::default());
        *shared.issuer.lock().unwrap() = issuer.clone();
        let key = SigningKey::new("key-1");
        *shared.published.lock().unwrap() = vec![key.clone()];
        *shared.signer.lock().unwrap() = Some(key);
        let router = Router::new()
            .route("/.well-known/openid-configuration", get(discovery))
            .route("/token", post(tokens))
            .route("/userinfo", get(userinfo))
            .route("/keys", get(keys))
            .with_state(Arc::clone(&shared));
        let serving = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        Self {
            issuer,
            shared,
            serving,
        }
    }

    /// The configuration of a server that signs users in with the
    /// provider.
    fn config(&self, db: &PgPool, bootstrap_admin: Option<&str>) -> Config {
        let mut config = dev_config(db);
        config.auth.oidc = Some(Oidc {
            issuer: self.issuer.clone(),
            client_id: CLIENT_ID.to_owned(),
            client_secret: Secret::new(CLIENT_SECRET),
            bootstrap_admin: bootstrap_admin.map(str::to_owned),
        });
        config
    }

    /// Returns a code for an ID token with `claims`, which is issued to
    /// whoever brings the verifier of the challenge that `asked`, the
    /// parameters of an authorization request, has. The token names the
    /// provider, the client and the nonce of the request, and expires
    /// in five minutes, unless `claims` say otherwise. With `userinfo`,
    /// the userinfo endpoint answers the access token of the code with
    /// it.
    fn grant(
        &self,
        asked: &HashMap<String, String>,
        claims: Value,
        userinfo: Option<Value>,
    ) -> String {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let mut token = json!({
            "iss": self.issuer,
            "aud": CLIENT_ID,
            "exp": now.as_secs() + 300,
            "iat": now.as_secs(),
            "nonce": asked["nonce"],
        });
        for (name, claim) in claims.as_object().unwrap() {
            token[name] = claim.clone();
        }
        let code = format!("code-{}", self.shared.codes.fetch_add(1, Ordering::Relaxed));
        let grant = Grant {
            challenge: asked["code_challenge"].clone(),
            claims: token,
            userinfo,
        };
        self.shared
            .grants
            .lock()
            .unwrap()
            .insert(code.clone(), grant);
        code
    }

    /// The key that the provider signs ID tokens with.
    fn signer(&self) -> SigningKey {
        self.shared.signer.lock().unwrap().clone().unwrap()
    }

    /// Has the provider sign ID tokens with `key`, or leave them unsigned.
    fn sign_with(&self, key: Option<&SigningKey>) {
        *self.shared.signer.lock().unwrap() = key.cloned();
    }

    /// Has the provider publish `keys`, and no others.
    fn publish(&self, keys: &[&SigningKey]) {
        let keys = keys.iter().map(|&key| key.clone()).collect();
        *self.shared.published.lock().unwrap() = keys;
    }

    /// How many times the keys of the provider were read.
    fn key_reads(&self) -> u32 {
        self.shared.key_reads.load(Ordering::Relaxed)
    }
}

impl Drop for Idp {
    fn drop(&mut self) {
        self.serving.abort();
    }
}

async fn discovery(State(shared): State<Arc<Shared>>, headers: HeaderMap) -> Json<Value> {
    let issuer = shared.issuer.lock().unwrap().clone();
    let host = headers["host"].to_str().unwrap();
    let mut document = json!({
        "issuer": issuer,
        "authorization_endpoint": format!("http://{host}/authorize?tenant=main"),
        "token_endpoint": format!("http://{host}/token"),
        "userinfo_endpoint": format!("http://{host}/userinfo"),
        "jwks_uri": format!("http://{host}/keys"),
    });
    if *shared.secret_in_form.lock().unwrap() {
        document["token_endpoint_auth_methods_supported"] = json!(["client_secret_post"]);
    }
    Json(document)
}

fn invalid(error: &str) -> Answer {
    let body = json!({"error": error, "error_description": "the test provider refuses"});
    (StatusCode::BAD_REQUEST, Json(body)).into_response()
}

async fn tokens(State(shared): State<Arc<Shared>>, headers: HeaderMap, body: String) -> Answer {
    let form: HashMap<String, String> = form_urlencoded::parse(body.as_bytes())
        .into_owned()
        .collect();
    let encoded = |text: &str| form_urlencoded::byte_serialize(text.as_bytes()).collect::<String>();
    let known = match *shared.secret_in_form.lock().unwrap() {
        true => {
            !headers.contains_key(AUTHORIZATION)
                && form.get("client_id").map(String::as_str) == Some(CLIENT_ID)
                && form.get("client_secret").map(String::as_str) == Some(CLIENT_SECRET)
        }
        false => {
            let credentials = format!("{}:{}", encoded(CLIENT_ID), encoded(CLIENT_SECRET));
            let credentials = format!("Basic {}", STANDARD.encode(credentials));
            let sent = headers
                .get(AUTHORIZATION)
                .map(|sent| sent.to_str().unwrap());
            sent == Some(credentials.as_str()) && !form.contains_key("client_secret")
        }
    };
    if !known {
        return invalid("invalid_client");
    }
    let code = form.get("code").cloned().unwrap_or_default();
    let Some(grant) = shared.grants.lock().unwrap().remove(&code) else {
        return invalid("invalid_grant");
    };
    let verifier = form.get("code_verifier").cloned().unwrap_or_default();
    let granted = form.get("grant_type").map(String::as_str) == Some("authorization_code")
        && form.get("redirect_uri").map(String::as_str) == Some(CALLBACK)
        && URL_SAFE_NO_PAD.encode(Sha256::digest(verifier)) == grant.challenge;
    if !granted {
        return invalid("invalid_grant");
    }
    let signer = shared.signer.lock().unwrap().clone();
    let id_token = match signer {
        Some(key) => key.sign(&grant.claims),
        None => {
            let part = |text: String| URL_SAFE_NO_PAD.encode(text);
            let header = part(r#"{"alg":"none"}"#.to_owned());
            format!("{header}.{}.", part(grant.claims.to_string()))
        }
    };
    let access_token = format!("access-{code}");
    if let Some(userinfo) = grant.userinfo {
        let mut users = shared.users.lock().unwrap();
        users.insert(access_token.clone(), userinfo);
    }
    let body = json!({
        "access_token": access_token,
        "token_type": "Bearer",
        "expires_in": 300,
        "id_token": id_token,
    });
    Json(body).into_response()
}

async fn keys(State(shared): State<Arc<Shared>>) -> Json<Value> {
    shared.key_reads.fetch_add(1, Ordering::Relaxed);
    let published = shared.published.lock().unwrap();
    let mut keys: Vec<Value> = published.iter().map(SigningKey::jwk).collect();
    keys.push(json!({"kty": "oct", "kid": "key-1", "use": "enc", "k": "c2VjcmV0"}));
    Json(json!({"keys": keys}))
}

async fn userinfo(State(shared): State<Arc<Shared>>, headers: HeaderMap) -> Answer {
    let sent = headers
        .get(AUTHORIZATION)
        .map(|sent| sent.to_str().unwrap());
    let token = sent.and_then(|sent| sent.strip_prefix("Bearer "));
    let users = shared.users.lock().unwrap();
    match token.and_then(|token| users.get(token)) {
        Some(user) => Json(user.clone()).into_response(),
        None => StatusCode::UNAUTHORIZED.into_response(),
    }
}

/// Has `browser` ask to sign in through the provider, and returns the
/// parameters of the authorization request that it is sent to the
/// provider with.
async fn asked(browser: &mut Browser, path: &str) -> HashMap<String, String> {
    let response = browser.get(path).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let location = response.headers()[LOCATION].to_str().unwrap();
    let location = Url::parse(location).unwrap();
    location.query_pairs().into_owned().collect()
}

/// Brings `browser` back from the provider with `code`, as the answer to
/// the authorization request with the parameters `asked`.
async fn back(browser: &mut Browser, asked: &HashMap<String, String>, code: &str) -> Response {
    let path = format!("/auth/oidc/callback?code={code}&state={}", asked["state"]);
    browser.get(&path).await
}

/// Signs `browser` in through `idp` as the user that `claims` describe.
async fn sign_in(browser: &mut Browser, idp: &Idp, claims: Value) -> Response {
    let asked = asked(browser, "/auth/oidc").await;
    let code = idp.grant(&asked, claims, None);
    back(browser, &asked, &code).await
}

fn user(subject: &str, email: &str, verified: bool) -> Value {
    json!({"sub": subject, "email": email, "email_verified": verified})
}

#[sqlx::test(migrations = false)]
async fn says_whether_users_sign_in_with_a_provider(db: PgPool) {
    let server = TestServer::start(&db).await;
    let mut browser = Browser::at(&server);
    let response = browser.get("/auth/methods").await;
    assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
    assert_eq!(json_of(response).await, json!({"oidc": false}));
    for path in ["/auth/oidc", "/auth/oidc/callback?code=c&state=s"] {
        let response = browser.get(path).await;
        assert_eq!(failure(&response), "no-provider", "{path}");
    }
    let (status, _) = refusal(browser.get("/auth/sessions").await).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let response = browser.send(Method::PUT, "/auth/session", true, None);
    let (status, _) = refusal(response.await).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    drop(server);

    let idp = Idp::start().await;
    let server = TestServer::start_with(idp.config(&db, None)).await;
    let mut browser = Browser::at(&server);
    let response = browser.get("/auth/methods").await;
    assert_eq!(json_of(response).await, json!({"oidc": true}));
}

#[sqlx::test(migrations = false)]
async fn sends_a_browser_to_the_provider(db: PgPool) {
    let idp = Idp::start().await;
    let server = TestServer::start_with(idp.config(&db, None)).await;
    let mut browser = Browser::at(&server);

    let response = browser.get("/auth/oidc").await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
    let location = response.headers()[LOCATION].to_str().unwrap();
    assert!(
        location.starts_with(&format!("{}/authorize?tenant=main&", idp.issuer)),
        "{location}"
    );
    let asked: HashMap<String, String> = Url::parse(location)
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect();
    assert_eq!(asked["response_type"], "code");
    assert_eq!(asked["client_id"], CLIENT_ID);
    assert_eq!(asked["redirect_uri"], CALLBACK);
    assert_eq!(asked["scope"], "openid email");
    assert_eq!(asked["code_challenge_method"], "S256");
    for value in ["state", "nonce", "code_challenge"] {
        assert_eq!(asked[value].len(), 43, "{value}");
    }
    let cookie = response.headers()[SET_COOKIE].to_str().unwrap();
    let kept = &browser.cookies[SIGN_IN];
    assert_eq!(
        cookie,
        format!("{SIGN_IN}={kept}; Path=/; Max-Age=600; HttpOnly; SameSite=Lax")
    );

    let again = self::asked(&mut browser, "/auth/oidc").await;
    for value in ["state", "nonce", "code_challenge"] {
        assert_ne!(again[value], asked[value], "{value}");
    }
}

#[sqlx::test(migrations = false)]
async fn creates_a_user_at_its_first_sign_in(db: PgPool) {
    let idp = Idp::start().await;
    let server = TestServer::start_with(idp.config(&db, None)).await;
    let mut browser = Browser::at(&server);

    let asked = asked(&mut browser, "/auth/oidc?return_to=%2Ftokens%3Fnew%3D1").await;
    let code = idp.grant(&asked, user("user-1", "ada@example.com", true), None);
    let response = back(&mut browser, &asked, &code).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()[LOCATION], "/tokens?new=1");
    assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
    assert!(!browser.cookies.contains_key(SIGN_IN));
    assert_eq!(browser.cookies[SESSION].len(), 43);

    let principal = browser.whoami().await.unwrap();
    assert_eq!(principal["name"], "ada@example.com");
    assert_eq!(principal["kind"], "user");
    assert_eq!(principal["admin"], false);
    assert_eq!(principal["managed"], false);
    let subject = sqlx::query_scalar!("SELECT oidc_sub FROM principals WHERE kind = 'user'");
    let subject = subject.fetch_one(&db).await.unwrap();
    assert_eq!(subject.as_deref(), Some("user-1"));
    let sessions = sessions_in(&db).await;
    let sessions: Vec<(i64, bool)> = sessions.iter().map(|&(id, by, _)| (id, by)).collect();
    assert_eq!(sessions, [(principal["id"].as_i64().unwrap(), false)]);
    let created = change(
        "principal.create",
        "ada@example.com",
        json!({"principal": "ada@example.com", "kind": "user", "admin": false}),
    );
    assert_eq!(changes(&db).await, std::slice::from_ref(&created));

    let response = back(&mut browser, &asked, &code).await;
    assert_eq!(failure(&response), "expired");

    let mut other = Browser::at(&server);
    let response = sign_in(&mut other, &idp, user("user-1", "ada@example.com", false)).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()[LOCATION], "/");
    assert_eq!(other.whoami().await.unwrap(), principal);
    assert_eq!(changes(&db).await, [created]);
    assert_eq!(sessions_in(&db).await.len(), 2);

    let token = Some(json!({"name": "laptop"}));
    let path = "/api/v1/principals/self/tokens";
    let response = other.send(Method::POST, path, true, token).await;
    assert_eq!(response.status(), StatusCode::CREATED);
}

#[sqlx::test(migrations = false)]
async fn makes_the_bootstrap_admin_a_global_admin(db: PgPool) {
    let idp = Idp::start().await;
    let config = idp.config(&db, Some("Admin@example.com"));
    let server = TestServer::start_with(config).await;
    let mut browser = Browser::at(&server);

    sign_in(&mut browser, &idp, user("user-1", "ada@example.com", true)).await;
    assert_eq!(browser.whoami().await.unwrap()["admin"], false);
    sign_in(
        &mut browser,
        &idp,
        user("user-2", "admin@example.com", false),
    )
    .await;
    let principal = browser.whoami().await.unwrap();
    assert_eq!(principal["name"], "admin@example.com");
    assert_eq!(principal["admin"], false);
    let unverified = json!({"sub": "user-3", "email": "admin@example.com"});
    let response = sign_in(&mut browser, &idp, unverified).await;
    assert_eq!(failure(&response), "name-taken");

    sign_in(
        &mut browser,
        &idp,
        user("user-2", "admin@example.com", true),
    )
    .await;
    let principal = browser.whoami().await.unwrap();
    assert_eq!(principal["admin"], true);
    let promoted = change(
        "principal.update",
        "admin@example.com",
        json!({"principal": "admin@example.com", "admin": true}),
    );
    assert_eq!(changes(&db).await[2..], [promoted]);
    sign_in(
        &mut browser,
        &idp,
        user("user-2", "admin@example.com", true),
    )
    .await;
    assert_eq!(changes(&db).await.len(), 3);
    drop(server);

    let config = idp.config(&db, Some("grace@example.com"));
    let server = TestServer::start_with(config).await;
    let mut browser = Browser::at(&server);
    let verified = json!({"sub": "user-4", "email": "grace@example.com", "email_verified": "true"});
    sign_in(&mut browser, &idp, verified).await;
    assert_eq!(browser.whoami().await.unwrap()["admin"], true);
    let created = change(
        "principal.create",
        "grace@example.com",
        json!({"principal": "grace@example.com", "kind": "user", "admin": true}),
    );
    assert_eq!(changes(&db).await[3..], [created]);
    sign_in(
        &mut browser,
        &idp,
        user("user-2", "admin@example.com", true),
    )
    .await;
    assert_eq!(browser.whoami().await.unwrap()["admin"], true);
}

#[sqlx::test(migrations = false)]
async fn lets_the_name_of_a_user_follow_its_address(db: PgPool) {
    let idp = Idp::start().await;
    let server = TestServer::start_with(idp.config(&db, None)).await;
    let mut browser = Browser::at(&server);
    sign_in(&mut browser, &idp, user("user-1", "ada@example.com", true)).await;
    let id = browser.whoami().await.unwrap()["id"].clone();
    robot(&db, "ci@example.com", false).await;

    let mut other = Browser::at(&server);
    let response = sign_in(&mut other, &idp, user("user-1", "ci@example.com", true)).await;
    assert_eq!(failure(&response), "name-taken");
    assert!(other.cookies.is_empty());
    assert_eq!(browser.name().await.as_deref(), Some("ada@example.com"));

    let response = sign_in(
        &mut other,
        &idp,
        user("user-1", "lovelace@example.com", true),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let principal = other.whoami().await.unwrap();
    assert_eq!(principal["id"], id);
    assert_eq!(principal["name"], "lovelace@example.com");
    assert_eq!(
        browser.name().await.as_deref(),
        Some("lovelace@example.com")
    );
    let renamed = change(
        "principal.update",
        "lovelace@example.com",
        json!({"principal": "ada@example.com", "name": "lovelace@example.com"}),
    );
    assert_eq!(changes(&db).await[1..], [renamed]);
}

#[sqlx::test(migrations = false)]
async fn refuses_a_user_that_it_cannot_make_a_principal_of(db: PgPool) {
    let idp = Idp::start().await;
    let server = TestServer::start_with(idp.config(&db, None)).await;
    let mut browser = Browser::at(&server);
    robot(&db, "ci@example.com", false).await;
    let long = format!("{}@example.com", "a".repeat(250));

    for (claims, code) in [
        (user("user-1", "ci@example.com", true), "name-taken"),
        (user("user-1", &long, true), "not-a-name"),
        (user("user-1", "a:b@example.com", true), "not-a-name"),
    ] {
        let response = sign_in(&mut browser, &idp, claims.clone()).await;
        assert_eq!(failure(&response), code, "{claims}");
        assert!(browser.cookies.is_empty(), "{claims}");
    }
    assert_eq!(changes(&db).await, []);
    assert_eq!(sessions_in(&db).await, []);

    sign_in(&mut browser, &idp, user("user-1", "ada@example.com", true)).await;
    assert_eq!(browser.name().await.as_deref(), Some("ada@example.com"));
    sqlx::query!("UPDATE principals SET disabled = true WHERE kind = 'user'")
        .execute(&db)
        .await
        .unwrap();
    let mut other = Browser::at(&server);
    let response = sign_in(&mut other, &idp, user("user-1", "ada@example.com", true)).await;
    assert_eq!(failure(&response), "disabled");
    assert!(other.cookies.is_empty());
}

#[sqlx::test(migrations = false)]
async fn asks_the_provider_for_an_address_that_the_token_lacks(db: PgPool) {
    let idp = Idp::start().await;
    let config = idp.config(&db, Some("ada@example.com"));
    let server = TestServer::start_with(config).await;
    let mut browser = Browser::at(&server);

    let asked = asked(&mut browser, "/auth/oidc").await;
    let info = user("user-1", "ada@example.com", true);
    let code = idp.grant(&asked, json!({"sub": "user-1"}), Some(info));
    let response = back(&mut browser, &asked, &code).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let principal = browser.whoami().await.unwrap();
    assert_eq!(principal["name"], "ada@example.com");
    assert_eq!(principal["admin"], true);

    let mut other = Browser::at(&server);
    let asked = self::asked(&mut other, "/auth/oidc").await;
    let info = user("user-3", "grace@example.com", true);
    let code = idp.grant(&asked, json!({"sub": "user-2"}), Some(info));
    let response = back(&mut other, &asked, &code).await;
    assert_eq!(failure(&response), "provider");
    assert!(other.cookies.is_empty());

    let asked = self::asked(&mut other, "/auth/oidc").await;
    let info = json!({"sub": "user-2"});
    let code = idp.grant(&asked, json!({"sub": "user-2"}), Some(info));
    let response = back(&mut other, &asked, &code).await;
    assert_eq!(failure(&response), "no-email");
}

#[sqlx::test(migrations = false)]
async fn refuses_an_answer_that_is_not_to_its_sign_in(db: PgPool) {
    let idp = Idp::start().await;
    let server = TestServer::start_with(idp.config(&db, None)).await;
    let ada = || user("user-1", "ada@example.com", true);

    let mut browser = Browser::at(&server);
    let asked = asked(&mut browser, "/auth/oidc").await;
    let code = idp.grant(&asked, ada(), None);
    let mut other = Browser::at(&server);
    let response = back(&mut other, &asked, &code).await;
    assert_eq!(failure(&response), "expired");

    self::asked(&mut other, "/auth/oidc").await;
    let response = back(&mut other, &asked, &code).await;
    assert_eq!(
        response.headers()[SET_COOKIE],
        format!("{SIGN_IN}=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax")
    );
    assert_eq!(failure(&response), "mismatch");
    assert!(other.cookies.is_empty());

    let state = &asked["state"];
    let kept = browser.cookies.clone();
    for (query, code) in [
        (
            format!("error=access_denied&error_description=not%20today%0A&state={state}"),
            "refused",
        ),
        (
            format!("error=temporarily_unavailable&state={state}"),
            "provider",
        ),
        (format!("state={state}"), "provider"),
        ("code=code-0".to_owned(), "mismatch"),
    ] {
        browser.cookies = kept.clone();
        let response = browser.get(&format!("/auth/oidc/callback?{query}")).await;
        assert_eq!(failure(&response), code, "{query}");
        assert!(browser.cookies.is_empty(), "{query}");
    }
    assert_eq!(changes(&db).await, []);

    browser.cookies = kept;
    let response = back(&mut browser, &asked, &code).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(browser.name().await.as_deref(), Some("ada@example.com"));
}

#[sqlx::test(migrations = false)]
async fn refuses_what_the_provider_should_not_answer(db: PgPool) {
    let idp = Idp::start().await;
    let server = TestServer::start_with(idp.config(&db, None)).await;
    let mut browser = Browser::at(&server);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let ada = || user("user-1", "ada@example.com", true);
    let with = |claim: &str, value: Value| {
        let mut claims = ada();
        claims[claim] = value;
        claims
    };

    for claims in [
        with("iss", json!("https://auth.example.com")),
        with("aud", json!("another client")),
        with("aud", json!([CLIENT_ID, "another client"])),
        with("exp", json!(now - 300)),
        with("nonce", json!("another nonce")),
        with("sub", json!("")),
        with("sub", json!(1)),
    ] {
        let response = sign_in(&mut browser, &idp, claims.clone()).await;
        assert_eq!(failure(&response), "provider", "{claims}");
        assert!(browser.cookies.is_empty(), "{claims}");
    }

    let asked = asked(&mut browser, "/auth/oidc").await;
    let response = back(&mut browser, &asked, "code-unknown").await;
    assert_eq!(failure(&response), "provider");

    let mut altered = self::asked(&mut browser, "/auth/oidc").await;
    altered.insert("code_challenge".to_owned(), "a".repeat(43));
    let code = idp.grant(&altered, ada(), None);
    let response = back(&mut browser, &altered, &code).await;
    assert_eq!(failure(&response), "provider");
    assert_eq!(changes(&db).await, []);
    assert_eq!(sessions_in(&db).await, []);

    let response = sign_in(&mut browser, &idp, ada()).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

#[sqlx::test(migrations = false)]
async fn takes_an_id_token_that_a_key_of_the_provider_signed(db: PgPool) {
    let idp = Idp::start().await;
    let server = TestServer::start_with(idp.config(&db, None)).await;
    let ada = || user("user-1", "ada@example.com", true);
    let mut browser = Browser::at(&server);
    let response = sign_in(&mut browser, &idp, ada()).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(idp.key_reads(), 1);

    let published = idp.signer();
    for (signer, key_reads) in [
        (Some(SigningKey::new("key-1")), 1),
        (None, 1),
        (Some(SigningKey::new("key-2")), 2),
    ] {
        idp.sign_with(signer.as_ref());
        let mut other = Browser::at(&server);
        let response = sign_in(&mut other, &idp, user("user-2", "eve@example.com", true)).await;
        assert_eq!(failure(&response), "provider");
        assert!(other.cookies.is_empty());
        assert_eq!(idp.key_reads(), key_reads);
    }
    assert_eq!(changes(&db).await.len(), 1);

    idp.sign_with(Some(&published));
    let response = sign_in(&mut browser, &idp, ada()).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(browser.name().await.as_deref(), Some("ada@example.com"));
    assert_eq!(idp.key_reads(), 2);
}

#[sqlx::test(migrations = false)]
async fn reads_the_keys_again_after_the_provider_rotated_them(db: PgPool) {
    let idp = Idp::start().await;
    let server = TestServer::start_with(idp.config(&db, None)).await;
    let mut browser = Browser::at(&server);
    let ada = || user("user-1", "ada@example.com", true);
    sign_in(&mut browser, &idp, ada()).await;
    assert_eq!(idp.key_reads(), 1);

    let rotated = SigningKey::new("key-2");
    let old = idp.signer();
    idp.publish(&[&rotated]);
    idp.sign_with(Some(&rotated));
    for _ in 0..2 {
        let response = sign_in(&mut browser, &idp, ada()).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(idp.key_reads(), 2);
    }

    idp.publish(&[&old, &rotated]);
    idp.sign_with(Some(&old));
    let response = sign_in(&mut browser, &idp, ada()).await;
    assert_eq!(failure(&response), "provider");
    assert_eq!(idp.key_reads(), 2);
}

#[sqlx::test(migrations = false)]
async fn does_not_sign_in_with_a_provider_that_is_another_or_away(db: PgPool) {
    let idp = Idp::start().await;
    let server = TestServer::start_with(idp.config(&db, None)).await;
    let mut browser = Browser::at(&server);

    *idp.shared.issuer.lock().unwrap() = format!("{}/", idp.issuer);
    let response = browser.get("/auth/oidc?return_to=%2Ftokens").await;
    let failed = failure_returning(&response);
    assert_eq!(failed, ("provider".to_owned(), Some("/tokens".to_owned())));
    assert!(browser.cookies.is_empty());

    *idp.shared.issuer.lock().unwrap() = idp.issuer.clone();
    let response = sign_in(&mut browser, &idp, user("user-1", "ada@example.com", true)).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    drop(server);

    let mut config = idp.config(&db, None);
    drop(idp);
    let unused = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let issuer = format!("http://{}", unused.local_addr().unwrap());
    drop(unused);
    config.auth.oidc.as_mut().unwrap().issuer = issuer;
    let server = TestServer::start_with(config).await;
    let mut browser = Browser::at(&server);
    let response = browser.get("/auth/oidc").await;
    assert_eq!(failure(&response), "provider");
    let response = browser.sign_in(json!({"name": ADMIN, "password": PASSWORD}));
    assert_eq!(response.await.status(), StatusCode::NO_CONTENT);
}

#[sqlx::test(migrations = false)]
async fn sends_its_secret_the_way_the_provider_takes_it(db: PgPool) {
    let idp = Idp::start().await;
    *idp.shared.secret_in_form.lock().unwrap() = true;
    let server = TestServer::start_with(idp.config(&db, None)).await;
    let mut browser = Browser::at(&server);
    let response = sign_in(&mut browser, &idp, user("user-1", "ada@example.com", true)).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(browser.name().await.as_deref(), Some("ada@example.com"));
}

#[sqlx::test(migrations = false)]
async fn returns_a_browser_to_the_registry_and_nowhere_else(db: PgPool) {
    let idp = Idp::start().await;
    let server = TestServer::start_with(idp.config(&db, None)).await;
    for (return_to, location) in [
        ("%2Fnamespaces%2F1", "/namespaces/1"),
        ("%2F%2Fexample.com", "/"),
        ("https%3A%2F%2Fexample.com%2F", "/"),
        ("%2F%5Cexample.com", "/"),
        ("namespaces", "/"),
    ] {
        let mut browser = Browser::at(&server);
        let path = format!("/auth/oidc?return_to={return_to}");
        let asked = asked(&mut browser, &path).await;
        let code = idp.grant(&asked, user("user-1", "ada@example.com", true), None);
        let response = back(&mut browser, &asked, &code).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER, "{return_to}");
        assert_eq!(response.headers()[LOCATION], location, "{return_to}");
    }

    let mut browser = Browser::at(&server);
    let asked = asked(
        &mut browser,
        "/auth/oidc?return_to=%2Fnamespaces%2F1%3Fa%3Db",
    )
    .await;
    let refused = format!(
        "/auth/oidc/callback?error=access_denied&state={}",
        asked["state"]
    );
    let response = browser.get(&refused).await;
    let failed = failure_returning(&response);
    let back = Some("/namespaces/1?a=b".to_owned());
    assert_eq!(failed, ("refused".to_owned(), back));
}

#[sqlx::test(migrations = false)]
async fn signs_no_user_in_on_a_standby(db: PgPool) {
    let idp = Idp::start().await;
    let primary = TestServer::start_with(idp.config(&db, None)).await;
    let mut browser = Browser::at(&primary);
    sign_in(&mut browser, &idp, user("user-1", "ada@example.com", true)).await;
    assert_eq!(browser.name().await.as_deref(), Some("ada@example.com"));
    standby(&db).await;
    let mut config = standby_config(&db);
    config.auth.oidc = idp.config(&db, None).auth.oidc;
    let server = TestServer::serve(config).await;

    for claims in [
        user("user-1", "ada@example.com", true),
        user("user-2", "grace@example.com", true),
    ] {
        let mut browser = Browser::at(&server);
        let response = sign_in(&mut browser, &idp, claims.clone()).await;
        assert_eq!(failure(&response), "read-only", "{claims}");
        assert!(browser.cookies.is_empty(), "{claims}");
    }
    drop(primary);
}

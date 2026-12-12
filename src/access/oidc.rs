//! The OIDC provider that users sign in with.
//!
//! The registry is a client of the provider and runs the authorization
//! code flow with PKCE: it sends the browser to the provider, gets a code
//! back with it, and trades the code for an ID token at the provider's
//! token endpoint. The token comes straight from the provider, over a
//! connection that the registry opened to it, so who sent it is known
//! from the connection and its signature isn't checked (OpenID Connect
//! Core 1.0, section 3.1.3.7). Its claims are.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail, ensure};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE};
use reqwest::redirect::Policy;
use reqwest::{RequestBuilder, StatusCode};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use tokio::sync::Mutex;
use url::{Position, Url, form_urlencoded};

use crate::config::{Oidc, Secret};

/// The path that the provider sends the browser back to.
pub const CALLBACK_PATH: &str = "/auth/oidc/callback";

/// How long the provider gets to answer a request.
const TIMEOUT: Duration = Duration::from_secs(10);

/// How long what the provider says about its endpoints is taken for
/// granted.
const ENDPOINTS_STAND_FOR: Duration = Duration::from_secs(60 * 60);

/// The most bytes of an answer of the provider that are read: 1 MiB.
const MAX_ANSWER: usize = 1024 * 1024;

/// How far the clock of the provider may be behind the registry's, in
/// seconds.
const LEEWAY: f64 = 60.0;

/// The most characters a subject identifier has, which is what the
/// specification allows.
const MAX_SUBJECT_LEN: usize = 255;

/// The OIDC provider of the registry, and the registry as its client.
pub struct Provider {
    http: reqwest::Client,
    issuer: String,
    client_id: String,
    client_secret: Secret,
    redirect_uri: String,
    bootstrap_admin: Option<String>,
    endpoints: Mutex<Option<(Instant, Endpoints)>>,
}

/// Where the provider takes requests, as its discovery document says.
#[derive(Clone, Debug)]
struct Endpoints {
    authorization: Url,
    token: Url,
    userinfo: Option<Url>,
    secret_in_form: bool,
}

/// A sign-in that the browser has been sent to the provider for: what
/// has to come back with it, and what the provider is yet to be shown.
/// The browser keeps it meanwhile.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
    /// What the provider sends back with the browser, to tell that the
    /// answer belongs to this sign-in.
    pub state: String,
    /// What the ID token names, to tell that it was issued for this
    /// sign-in.
    pub nonce: String,
    /// The PKCE code verifier, whose hash the provider was given.
    pub verifier: String,
}

/// Who the provider says has signed in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    /// The subject identifier, which names the user at the provider for
    /// good.
    pub subject: String,
    /// The email address of the user, if the provider tells it.
    pub email: Option<String>,
    /// Whether the provider says that the address is the user's.
    pub email_verified: bool,
}

impl Provider {
    /// The provider that `oidc` configures, for the registry that
    /// browsers reach at `external_url`. Nothing is asked of it yet, so
    /// the registry starts without it.
    pub fn new(oidc: &Oidc, external_url: &Url) -> Result<Self> {
        let http = reqwest::Client::builder()
            .timeout(TIMEOUT)
            .redirect(Policy::none())
            .build()
            .context("setting up the client of the OIDC provider")?;
        let origin = &external_url[..Position::AfterPort];
        Ok(Self {
            http,
            issuer: oidc.issuer.clone(),
            client_id: oidc.client_id.clone(),
            client_secret: Secret::new(oidc.client_secret.expose()),
            redirect_uri: format!("{origin}{CALLBACK_PATH}"),
            bootstrap_admin: oidc.bootstrap_admin.clone(),
            endpoints: Mutex::new(None),
        })
    }

    /// The email address of the user who becomes a global admin by
    /// signing in, if the configuration names one.
    pub fn bootstrap_admin(&self) -> Option<&str> {
        self.bootstrap_admin.as_deref()
    }

    /// Begins a sign-in: returns the URL to send the browser to, and what
    /// to keep for when it comes back.
    pub async fn authorization(&self) -> Result<(Url, Pending)> {
        let endpoints = self.endpoints().await?;
        let pending = Pending {
            state: random()?,
            nonce: random()?,
            verifier: random()?,
        };
        let mut url = endpoints.authorization;
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", &self.client_id)
            .append_pair("redirect_uri", &self.redirect_uri)
            .append_pair("scope", "openid email")
            .append_pair("state", &pending.state)
            .append_pair("nonce", &pending.nonce)
            .append_pair("code_challenge", &challenge(&pending.verifier))
            .append_pair("code_challenge_method", "S256");
        Ok((url, pending))
    }

    /// Ends the sign-in `pending` with the `code` that the provider sent
    /// the browser back with: trades it for an ID token, checks at `now`
    /// that the token is the provider's answer to this sign-in, and asks
    /// the provider for the email address if the token doesn't have it.
    pub async fn identity(
        &self,
        pending: &Pending,
        code: &str,
        now: SystemTime,
    ) -> Result<Identity> {
        let endpoints = self.endpoints().await?;
        let request = self.http.post(endpoints.token);
        let request = match endpoints.secret_in_form {
            true => request,
            false => {
                let credentials = basic(&self.client_id, self.client_secret.expose());
                request.header(AUTHORIZATION, credentials)
            }
        };
        let request = request
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(self.grant(code, &pending.verifier, endpoints.secret_in_form));
        let tokens: Tokens = answer(request, "the token endpoint").await?;

        let claims = claims(&tokens.id_token)?;
        self.check(&claims, &pending.nonce, now)?;
        let mut identity = Identity {
            subject: claims.sub,
            email: claims.email,
            email_verified: claims.email_verified.is_some_and(Flag::is_set),
        };
        if identity.email.is_none()
            && let (Some(userinfo), Some(access_token)) = (endpoints.userinfo, tokens.access_token)
        {
            let request = self.http.get(userinfo).bearer_auth(access_token);
            let user: UserInfo = answer(request, "the userinfo endpoint").await?;
            ensure!(
                user.sub == identity.subject,
                "the userinfo endpoint answered about another subject than the ID token names"
            );
            identity.email = user.email;
            identity.email_verified = user.email_verified.is_some_and(Flag::is_set);
        }
        Ok(identity)
    }

    /// The form that asks the token endpoint for the tokens that `code`
    /// stands for, with the secret of the client if `with_secret`.
    fn grant(&self, code: &str, verifier: &str, with_secret: bool) -> String {
        let mut form = form_urlencoded::Serializer::new(String::new());
        form.append_pair("grant_type", "authorization_code")
            .append_pair("code", code)
            .append_pair("redirect_uri", &self.redirect_uri)
            .append_pair("code_verifier", verifier);
        if with_secret {
            form.append_pair("client_id", &self.client_id)
                .append_pair("client_secret", self.client_secret.expose());
        }
        form.finish()
    }

    /// The endpoints of the provider: from its discovery document, which
    /// is read again once it is older than [`ENDPOINTS_STAND_FOR`] and
    /// after every failure to read it.
    async fn endpoints(&self) -> Result<Endpoints> {
        let mut known = self.endpoints.lock().await;
        if let Some((read, endpoints)) = &*known
            && read.elapsed() < ENDPOINTS_STAND_FOR
        {
            return Ok(endpoints.clone());
        }
        let url = format!(
            "{}/.well-known/openid-configuration",
            self.issuer.trim_end_matches('/')
        );
        let document: Discovery = answer(self.http.get(url), "the discovery document").await?;
        let endpoints = document.endpoints(&self.issuer)?;
        *known = Some((Instant::now(), endpoints.clone()));
        Ok(endpoints)
    }

    /// Checks that `claims` are those of a token that the provider issued
    /// to the registry for the sign-in with `nonce`, and that hasn't
    /// expired at `now`.
    fn check(&self, claims: &Claims, nonce: &str, now: SystemTime) -> Result<()> {
        ensure!(
            claims.iss == self.issuer,
            "the ID token is from the issuer {:?}",
            claims.iss
        );
        let for_client = match &claims.aud {
            Audience::One(audience) => *audience == self.client_id,
            Audience::Many(audiences) => {
                audiences.contains(&self.client_id)
                    && (audiences.len() == 1 || claims.azp.as_deref() == Some(&self.client_id))
            }
        };
        ensure!(for_client, "the ID token is for another client");
        if let Some(party) = &claims.azp {
            ensure!(
                *party == self.client_id,
                "the ID token was issued to another client"
            );
        }
        let now = now.duration_since(UNIX_EPOCH).unwrap_or_default();
        ensure!(
            claims.exp + LEEWAY > now.as_secs_f64(),
            "the ID token has expired"
        );
        ensure!(
            claims.nonce.as_deref() == Some(nonce),
            "the ID token is not for this sign-in"
        );
        let subject = &claims.sub;
        ensure!(
            !subject.is_empty() && subject.chars().count() <= MAX_SUBJECT_LEN,
            "the ID token has no subject, or one that is too long"
        );
        Ok(())
    }
}

#[derive(Deserialize)]
struct Discovery {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    userinfo_endpoint: Option<String>,
    token_endpoint_auth_methods_supported: Option<Vec<String>>,
}

impl Discovery {
    /// The endpoints that the document names, if it is the document of
    /// `issuer`. The registry sends its secret as Basic credentials, the
    /// way every provider has to take it, unless the document names the
    /// ways it takes and that isn't one of them.
    fn endpoints(self, issuer: &str) -> Result<Endpoints> {
        ensure!(
            self.issuer == issuer,
            "the discovery document is that of the issuer {:?}, not of {issuer:?}",
            self.issuer
        );
        let endpoint = |text: &str, what: &str| {
            let url = Url::parse(text).ok();
            url.filter(|url| matches!(url.scheme(), "http" | "https"))
                .with_context(|| format!("the {what} endpoint of the provider is no http URL"))
        };
        let userinfo = self.userinfo_endpoint.as_deref();
        let methods = self.token_endpoint_auth_methods_supported;
        let takes = |methods: &[String], method: &str| methods.iter().any(|known| known == method);
        Ok(Endpoints {
            authorization: endpoint(&self.authorization_endpoint, "authorization")?,
            token: endpoint(&self.token_endpoint, "token")?,
            userinfo: userinfo
                .map(|text| endpoint(text, "userinfo"))
                .transpose()?,
            secret_in_form: methods.is_some_and(|methods| {
                !takes(&methods, "client_secret_basic") && takes(&methods, "client_secret_post")
            }),
        })
    }
}

#[derive(Deserialize)]
struct Tokens {
    id_token: String,
    access_token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Claims {
    iss: String,
    sub: String,
    aud: Audience,
    exp: f64,
    nonce: Option<String>,
    azp: Option<String>,
    email: Option<String>,
    email_verified: Option<Flag>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Audience {
    One(String),
    Many(Vec<String>),
}

/// A claim that is true or false. Some providers spell it as a string.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(untagged)]
enum Flag {
    Bool(bool),
    Text(TextFlag),
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
enum TextFlag {
    True,
    False,
}

impl Flag {
    fn is_set(self) -> bool {
        matches!(self, Self::Bool(true) | Self::Text(TextFlag::True))
    }
}

#[derive(Deserialize)]
struct UserInfo {
    sub: String,
    email: Option<String>,
    email_verified: Option<Flag>,
}

/// What an endpoint answers a failed request with (RFC 6749, section
/// 5.2).
#[derive(Deserialize)]
struct Refusal {
    error: String,
    error_description: Option<String>,
}

/// The claims of `id_token`, a JWT.
fn claims(id_token: &str) -> Result<Claims> {
    let mut parts = id_token.split('.');
    let (Some(_), Some(payload), Some(_), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        bail!("the ID token is no signed JWT");
    };
    let payload = URL_SAFE_NO_PAD
        .decode(payload)
        .map_err(|_| anyhow!("the ID token is no signed JWT"))?;
    serde_json::from_slice(&payload)
        .map_err(|err| anyhow!("the ID token lacks a claim or has one of another type: {err}"))
}

/// Sends `request` to `what` of the provider and reads its answer, a
/// JSON document, as a `T`.
async fn answer<T: for<'de> Deserialize<'de>>(request: RequestBuilder, what: &str) -> Result<T> {
    let request = request.header(ACCEPT, "application/json");
    let mut response = request
        .send()
        .await
        .with_context(|| format!("asking for {what}"))?;
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .with_context(|| format!("reading {what}"))?
    {
        ensure!(
            body.len() + chunk.len() <= MAX_ANSWER,
            "{what} answered with more than 1 MiB"
        );
        body.extend_from_slice(&chunk);
    }
    let status = response.status();
    if status != StatusCode::OK {
        match serde_json::from_slice::<Refusal>(&body) {
            Ok(refusal) => bail!(
                "{what} answered {status}: {}: {}",
                refusal.error,
                refusal.error_description.unwrap_or_default()
            ),
            Err(_) => bail!("{what} answered {status}"),
        }
    }
    serde_json::from_slice(&body).map_err(|err| {
        anyhow!(
            "{what} is no JSON document of the expected form (line {}, column {})",
            err.line(),
            err.column()
        )
    })
}

/// 32 random bytes in base64url: a value that nobody can guess, and that
/// is a PKCE code verifier too.
fn random() -> Result<String, getrandom::Error> {
    let mut random = [0; 32];
    getrandom::fill(&mut random)?;
    Ok(URL_SAFE_NO_PAD.encode(random))
}

/// The PKCE code challenge of `verifier`, by the method `S256`.
fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier))
}

/// The Basic credentials of a client, which are form-encoded before they
/// are joined (RFC 6749, section 2.3.1).
fn basic(client_id: &str, client_secret: &str) -> String {
    let encoded = |text: &str| form_urlencoded::byte_serialize(text.as_bytes()).collect::<String>();
    let credentials = format!("{}:{}", encoded(client_id), encoded(client_secret));
    format!("Basic {}", STANDARD.encode(credentials))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    const ISSUER: &str = "https://auth.example.com";

    fn provider() -> Provider {
        let oidc = Oidc {
            issuer: ISSUER.to_owned(),
            client_id: "shelter".to_owned(),
            client_secret: Secret::new("oidc-secret"),
            bootstrap_admin: None,
        };
        let external_url = Url::parse("https://registry.example.com").unwrap();
        Provider::new(&oidc, &external_url).unwrap()
    }

    fn at(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(seconds)
    }

    fn token(claims: &Value) -> String {
        let encoded = |text: &str| URL_SAFE_NO_PAD.encode(text);
        let header = encoded(r#"{"alg":"RS256"}"#);
        format!("{header}.{}.c2lnbmF0dXJl", encoded(&claims.to_string()))
    }

    fn valid() -> Value {
        json!({"iss": ISSUER, "sub": "user-1", "aud": "shelter", "exp": 2000, "nonce": "n-1"})
    }

    fn with(key: &str, value: Value) -> Value {
        let mut claims = valid();
        claims[key] = value;
        claims
    }

    fn checked(claims: &Value) -> Result<()> {
        let claims = super::claims(&token(claims))?;
        provider().check(&claims, "n-1", at(1000))
    }

    #[test]
    fn sends_the_browser_back_to_the_external_url() {
        assert_eq!(
            provider().redirect_uri,
            "https://registry.example.com/auth/oidc/callback"
        );
    }

    #[test]
    fn takes_the_claims_of_a_token_issued_for_the_sign_in() {
        checked(&valid()).unwrap();
        checked(&with("aud", json!(["shelter"]))).unwrap();
        let mut several = with("aud", json!(["other", "shelter"]));
        several["azp"] = json!("shelter");
        checked(&several).unwrap();
        checked(&with("exp", json!(1000.5))).unwrap();
        checked(&with("exp", json!(941))).unwrap();
        checked(&with("email_verified", json!("true"))).unwrap();
    }

    #[test]
    fn refuses_a_token_that_is_not_the_answer_to_the_sign_in() {
        for (claims, expected) in [
            (
                with("iss", json!("https://auth.example.com/")),
                "from the issuer",
            ),
            (with("aud", json!("other")), "for another client"),
            (with("aud", json!(["other"])), "for another client"),
            (with("aud", json!(["other", "shelter"])), "another client"),
            (with("azp", json!("other")), "issued to another client"),
            (with("exp", json!(940)), "has expired"),
            (with("nonce", json!("n-2")), "not for this sign-in"),
            (with("nonce", Value::Null), "not for this sign-in"),
            (with("sub", json!("")), "no subject"),
            (with("sub", json!("a".repeat(256))), "no subject"),
            (with("sub", Value::Null), "lacks a claim"),
            (with("exp", json!("2000")), "lacks a claim"),
            (with("email_verified", json!("yes")), "lacks a claim"),
        ] {
            let error = checked(&claims).unwrap_err().to_string();
            assert!(error.contains(expected), "{claims}: {error}");
        }
    }

    #[test]
    fn refuses_a_token_that_is_no_jwt() {
        let token = token(&valid());
        let (unsigned, _) = token.rsplit_once('.').unwrap();
        for text in ["", "a.b", unsigned, &format!("{token}.c2ln"), "a.b!.c"] {
            let error = claims(text).unwrap_err().to_string();
            assert!(error.contains("no signed JWT"), "{text}: {error}");
        }
    }

    #[test]
    fn reads_a_flag_as_a_boolean_or_as_a_string() {
        let set = |value: Value| serde_json::from_value::<Flag>(value).map(Flag::is_set);
        assert!(set(json!(true)).unwrap());
        assert!(set(json!("true")).unwrap());
        assert!(!set(json!(false)).unwrap());
        assert!(!set(json!("false")).unwrap());
        assert!(set(json!(1)).is_err());
        assert!(set(json!("True")).is_err());
    }

    fn discovery(methods: Option<&[&str]>) -> Discovery {
        Discovery {
            issuer: ISSUER.to_owned(),
            authorization_endpoint: format!("{ISSUER}/authorize"),
            token_endpoint: format!("{ISSUER}/token"),
            userinfo_endpoint: None,
            token_endpoint_auth_methods_supported: methods
                .map(|methods| methods.iter().map(|&method| method.to_owned()).collect()),
        }
    }

    #[test]
    fn takes_the_endpoints_of_its_own_issuer_only() {
        let endpoints = discovery(None).endpoints(ISSUER).unwrap();
        assert_eq!(
            endpoints.authorization.as_str(),
            "https://auth.example.com/authorize"
        );
        assert_eq!(endpoints.token.as_str(), "https://auth.example.com/token");
        assert!(endpoints.userinfo.is_none());

        let error = discovery(None)
            .endpoints("https://auth.example.com/")
            .unwrap_err();
        assert!(error.to_string().contains("not of"), "{error}");

        let mut relative = discovery(None);
        relative.token_endpoint = "/token".to_owned();
        assert!(relative.endpoints(ISSUER).is_err());
        let mut other = discovery(None);
        other.userinfo_endpoint = Some("file:///etc/passwd".to_owned());
        assert!(other.endpoints(ISSUER).is_err());
    }

    #[test]
    fn sends_the_secret_in_the_form_only_where_basic_is_not_taken() {
        let in_form = |methods: Option<&[&str]>| {
            let endpoints = discovery(methods).endpoints(ISSUER).unwrap();
            endpoints.secret_in_form
        };
        assert!(!in_form(None));
        assert!(!in_form(Some(&[
            "client_secret_post",
            "client_secret_basic"
        ])));
        assert!(!in_form(Some(&["private_key_jwt"])));
        assert!(in_form(Some(&["client_secret_post", "private_key_jwt"])));
    }

    #[test]
    fn asks_for_tokens_with_the_code_and_its_verifier() {
        let provider = provider();
        let callback = "https%3A%2F%2Fregistry.example.com%2Fauth%2Foidc%2Fcallback";
        let grant = format!(
            "grant_type=authorization_code&code=c%2F1&redirect_uri={callback}&code_verifier=v-1"
        );
        assert_eq!(provider.grant("c/1", "v-1", false), grant);
        assert_eq!(
            provider.grant("c/1", "v-1", true),
            format!("{grant}&client_id=shelter&client_secret=oidc-secret")
        );
    }

    #[test]
    fn derives_the_challenge_of_the_specification() {
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        let verifier = random().unwrap();
        assert_eq!(verifier.len(), 43);
        assert_ne!(verifier, random().unwrap());
    }

    #[test]
    fn form_encodes_the_credentials_of_the_client() {
        let decoded = |credentials: String| {
            let encoded = credentials.strip_prefix("Basic ").unwrap();
            String::from_utf8(STANDARD.decode(encoded).unwrap()).unwrap()
        };
        assert_eq!(decoded(basic("shelter", "secret")), "shelter:secret");
        assert_eq!(
            decoded(basic("123@project", "a:b c+d/é")),
            "123%40project:a%3Ab+c%2Bd%2F%C3%A9"
        );
    }
}

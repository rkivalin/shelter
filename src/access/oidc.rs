//! The OIDC provider that users sign in with.
//!
//! The registry is a client of the provider and runs the authorization
//! code flow with PKCE: it sends the browser to the provider, gets a code
//! back with it, and trades the code for an ID token at the provider's
//! token endpoint. The token is taken once it is signed with a key that
//! the provider publishes at the `jwks_uri` of its discovery document,
//! and its claims say that it was issued to the registry for this
//! sign-in. Where the keys come from is the provider's to say, never the
//! token's, and the type of the key decides which algorithms may have
//! signed with it.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail, ensure};
use aws_lc_rs::signature::{
    ECDSA_P256_SHA256_FIXED, ECDSA_P384_SHA384_FIXED, ECDSA_P521_SHA512_FIXED, ED25519,
    EcdsaVerificationAlgorithm, RSA_PKCS1_2048_8192_SHA256, RSA_PKCS1_2048_8192_SHA384,
    RSA_PKCS1_2048_8192_SHA512, RSA_PSS_2048_8192_SHA256, RSA_PSS_2048_8192_SHA384,
    RSA_PSS_2048_8192_SHA512, RsaParameters, RsaPublicKeyComponents, UnparsedPublicKey,
};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE};
use reqwest::redirect::Policy;
use reqwest::{RequestBuilder, StatusCode};
use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use tokio::sync::Mutex;
use url::{Position, Url, form_urlencoded};

use crate::config::{Oidc, Secret};

/// The path that the provider sends the browser back to.
pub const CALLBACK_PATH: &str = "/auth/oidc/callback";

/// How long the provider gets to answer a request.
const TIMEOUT: Duration = Duration::from_secs(10);

/// How long what the provider says about its endpoints and its keys is
/// taken for granted.
const KNOWN_FOR: Duration = Duration::from_secs(60 * 60);

/// The least time between two readings of the keys of the provider for
/// ID tokens signed with a key that they lack.
const LOOKUP_PAUSE: Duration = Duration::from_secs(30);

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
    keys: Mutex<KeyCache>,
}

/// Where the provider takes requests, as its discovery document says.
#[derive(Clone, Debug)]
struct Endpoints {
    authorization: Url,
    token: Url,
    userinfo: Option<Url>,
    /// Where the provider publishes the keys that it signs with.
    keys: Url,
    secret_in_form: bool,
}

/// What the registry knows of the keys that the provider signs with.
#[derive(Default)]
struct KeyCache {
    keys: Option<Keys>,
    /// When the keys were last read for an ID token signed with a key
    /// that they lacked.
    looked_up: Option<Instant>,
}

/// The keys that the provider published at `uri` when they were `read`.
struct Keys {
    uri: Url,
    read: Instant,
    keys: Vec<Key>,
}

/// A key that the provider signs with.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Key {
    /// The name of the key, its `kid`.
    id: Option<String>,
    /// The algorithm that the key is for, if the provider names one.
    algorithm: Option<String>,
    public: Public,
}

/// The public part of a key, of one of the types that the registry
/// verifies signatures with.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Public {
    /// An RSA key: its modulus and its exponent, big-endian and without
    /// leading zeros.
    Rsa { n: Vec<u8>, e: Vec<u8> },
    /// A point on an elliptic curve, uncompressed (SEC 1, section 2.3.3).
    Ec { curve: Curve, point: Vec<u8> },
    /// An Ed25519 key.
    Ed25519(Vec<u8>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Curve {
    P256,
    P384,
    P521,
}

/// An algorithm that ID tokens are signed with and that the registry
/// verifies: those of RFC 7518 with RSA and ECDSA, and EdDSA with Ed25519
/// (RFC 8037). An RSA key has 2048 bits at least.
#[derive(Clone, Copy)]
enum Algorithm {
    Rsa(&'static RsaParameters),
    Ecdsa(Curve, &'static EcdsaVerificationAlgorithm),
    Ed25519,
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
            keys: Mutex::new(KeyCache::default()),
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
    /// the browser back with: trades it for an ID token, checks that the
    /// provider signed the token and, at `now`, that it is the provider's
    /// answer to this sign-in, and asks the provider for the email
    /// address if the token doesn't have it.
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

        let token = IdToken::parse(&tokens.id_token)?;
        self.verify(&endpoints.keys, &token).await?;
        let claims = token.claims()?;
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
    /// is read again once it is older than [`KNOWN_FOR`] and after every
    /// failure to read it.
    async fn endpoints(&self) -> Result<Endpoints> {
        let mut known = self.endpoints.lock().await;
        if let Some((read, endpoints)) = &*known
            && read.elapsed() < KNOWN_FOR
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

    /// Checks that `token` is signed with one of the keys that the
    /// provider publishes at `uri`. The keys are read again once they are
    /// older than [`KNOWN_FOR`], and for a token signed with a key that
    /// they lack, as after the provider rotated its keys, unless they
    /// were read for one less than [`LOOKUP_PAUSE`] ago.
    async fn verify(&self, uri: &Url, token: &IdToken<'_>) -> Result<()> {
        let algorithm = token.algorithm()?;
        let mut cache = self.keys.lock().await;
        let now = Instant::now();
        let stale = !cache.fresh(uri, now);
        let missing = !stale && !cache.has_key_for(token, algorithm) && cache.may_look_up(now);
        if missing {
            cache.looked_up = Some(now);
        }
        if stale || missing {
            let set: KeySet =
                answer(self.http.get(uri.clone()), "the keys of the provider").await?;
            cache.keys = Some(Keys {
                uri: uri.clone(),
                read: Instant::now(),
                keys: set.keys(),
            });
        }
        let keys = cache.keys.as_ref().map_or(&[][..], |keys| &keys.keys);
        token.signed_by(algorithm, keys)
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
    jwks_uri: String,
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
                .with_context(|| format!("the {what} of the provider is no http URL"))
        };
        let userinfo = self.userinfo_endpoint.as_deref();
        let methods = self.token_endpoint_auth_methods_supported;
        let takes = |methods: &[String], method: &str| methods.iter().any(|known| known == method);
        Ok(Endpoints {
            authorization: endpoint(&self.authorization_endpoint, "authorization endpoint")?,
            token: endpoint(&self.token_endpoint, "token endpoint")?,
            userinfo: userinfo
                .map(|text| endpoint(text, "userinfo endpoint"))
                .transpose()?,
            keys: endpoint(&self.jwks_uri, "key set")?,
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

/// An ID token: a JWT that the provider signed, in the compact
/// serialization of a JWS (RFC 7515, section 7.1).
struct IdToken<'a> {
    header: Header,
    /// What the signature is of: the header and the payload as the token
    /// spells them.
    signed: &'a str,
    payload: Vec<u8>,
    signature: Vec<u8>,
}

#[derive(Deserialize)]
struct Header {
    alg: String,
    kid: Option<String>,
    crit: Option<IgnoredAny>,
}

impl<'a> IdToken<'a> {
    /// The token that `text` is, with its claims yet to be read.
    fn parse(text: &'a str) -> Result<Self> {
        let mut parts = text.split('.');
        let (Some(header), Some(payload), Some(signature), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            bail!("the ID token is no signed JWT");
        };
        let no_jwt = || anyhow!("the ID token is no signed JWT");
        let decoded = |part: &str| URL_SAFE_NO_PAD.decode(part).map_err(|_| no_jwt());
        Ok(Self {
            header: serde_json::from_slice(&decoded(header)?).map_err(|_| no_jwt())?,
            signed: &text[..header.len() + 1 + payload.len()],
            payload: decoded(payload)?,
            signature: decoded(signature)?,
        })
    }

    /// The algorithm that the token is signed with, if it is one that the
    /// registry verifies.
    fn algorithm(&self) -> Result<Algorithm> {
        let name = &self.header.alg;
        ensure!(name != "none", "the ID token is not signed");
        ensure!(
            self.header.crit.is_none(),
            "the ID token names extensions of its header that must be understood"
        );
        Algorithm::named(name).with_context(|| {
            format!("the ID token is signed with {name:?}, which the registry doesn't verify")
        })
    }

    /// Whether the token can be signed by `key` with `algorithm`: whether
    /// the key is of the type of the algorithm, and has the name and the
    /// algorithm that the token names, where they are named.
    fn may_be_signed_by(&self, key: &Key, algorithm: Algorithm) -> bool {
        let header = &self.header;
        algorithm.fits(&key.public)
            && (key.algorithm.is_none() || key.algorithm.as_ref() == Some(&header.alg))
            && (header.kid.is_none() || key.id == header.kid)
    }

    /// Checks that the token is signed with `algorithm` by one of `keys`.
    fn signed_by(&self, algorithm: Algorithm, keys: &[Key]) -> Result<()> {
        let mut fitting = keys
            .iter()
            .filter(|key| self.may_be_signed_by(key, algorithm))
            .peekable();
        if fitting.peek().is_none() {
            let alg = &self.header.alg;
            match &self.header.kid {
                Some(kid) => bail!(
                    "the ID token is signed with {alg} by the key {kid:?}, and the provider \
                     publishes no such key"
                ),
                None => bail!(
                    "the ID token is signed with {alg}, and the provider publishes no key for it"
                ),
            }
        }
        let message = self.signed.as_bytes();
        ensure!(
            fitting.any(|key| algorithm.verifies(&key.public, message, &self.signature)),
            "the signature of the ID token is not that of a key that the provider publishes"
        );
        Ok(())
    }

    /// The claims of the token.
    fn claims(&self) -> Result<Claims> {
        serde_json::from_slice(&self.payload)
            .map_err(|err| anyhow!("the ID token lacks a claim or has one of another type: {err}"))
    }
}

impl Algorithm {
    /// The algorithm with the name `name` (RFC 7518, section 3.1, and RFC
    /// 9864), if it is one that the registry verifies.
    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "RS256" => Self::Rsa(&RSA_PKCS1_2048_8192_SHA256),
            "RS384" => Self::Rsa(&RSA_PKCS1_2048_8192_SHA384),
            "RS512" => Self::Rsa(&RSA_PKCS1_2048_8192_SHA512),
            "PS256" => Self::Rsa(&RSA_PSS_2048_8192_SHA256),
            "PS384" => Self::Rsa(&RSA_PSS_2048_8192_SHA384),
            "PS512" => Self::Rsa(&RSA_PSS_2048_8192_SHA512),
            "ES256" => Self::Ecdsa(Curve::P256, &ECDSA_P256_SHA256_FIXED),
            "ES384" => Self::Ecdsa(Curve::P384, &ECDSA_P384_SHA384_FIXED),
            "ES512" => Self::Ecdsa(Curve::P521, &ECDSA_P521_SHA512_FIXED),
            "EdDSA" | "Ed25519" => Self::Ed25519,
            _ => return None,
        })
    }

    /// Whether `key` is of the type that the algorithm signs with.
    fn fits(self, key: &Public) -> bool {
        match (self, key) {
            (Self::Rsa(_), Public::Rsa { .. }) | (Self::Ed25519, Public::Ed25519(_)) => true,
            (Self::Ecdsa(curve, _), Public::Ec { curve: of_key, .. }) => curve == *of_key,
            _ => false,
        }
    }

    /// Whether `signature` is a signature of `message` by `key` with the
    /// algorithm.
    fn verifies(self, key: &Public, message: &[u8], signature: &[u8]) -> bool {
        if !self.fits(key) {
            return false;
        }
        let verified = match (self, key) {
            (Self::Rsa(parameters), Public::Rsa { n, e }) => {
                RsaPublicKeyComponents { n, e }.verify(parameters, message, signature)
            }
            (Self::Ecdsa(_, algorithm), Public::Ec { point, .. }) => {
                UnparsedPublicKey::new(algorithm, point).verify(message, signature)
            }
            (Self::Ed25519, Public::Ed25519(x)) => {
                UnparsedPublicKey::new(&ED25519, x).verify(message, signature)
            }
            _ => return false,
        };
        verified.is_ok()
    }
}

impl KeyCache {
    /// Whether the cache has the keys that the provider publishes at
    /// `uri`, read less than [`KNOWN_FOR`] before `now`.
    fn fresh(&self, uri: &Url, now: Instant) -> bool {
        self.keys.as_ref().is_some_and(|keys| {
            keys.uri == *uri && now.saturating_duration_since(keys.read) < KNOWN_FOR
        })
    }

    /// Whether the cache has a key that can have signed `token` with
    /// `algorithm`.
    fn has_key_for(&self, token: &IdToken<'_>, algorithm: Algorithm) -> bool {
        let keys = self.keys.as_ref().map_or(&[][..], |keys| &keys.keys);
        keys.iter()
            .any(|key| token.may_be_signed_by(key, algorithm))
    }

    /// Whether the keys may be read at `now` for a token signed with a key
    /// that they lack.
    fn may_look_up(&self, now: Instant) -> bool {
        self.looked_up
            .is_none_or(|then| now.saturating_duration_since(then) >= LOOKUP_PAUSE)
    }
}

/// A JWK Set (RFC 7517, section 5).
#[derive(Deserialize)]
struct KeySet {
    keys: Vec<Value>,
}

impl KeySet {
    /// The keys of the set that are for signatures, of a type that the
    /// registry verifies them with. Others, such as keys to encrypt with,
    /// are left out.
    fn keys(self) -> Vec<Key> {
        let key = |value| serde_json::from_value::<Jwk>(value).ok()?.key();
        self.keys.into_iter().filter_map(key).collect()
    }
}

/// A JWK (RFC 7517, section 4), with the members that tell the public
/// part of a key of the types of RFC 7518, section 6, and RFC 8037.
#[derive(Deserialize)]
struct Jwk {
    kty: String,
    kid: Option<String>,
    #[serde(rename = "use")]
    usage: Option<String>,
    key_ops: Option<Vec<String>>,
    alg: Option<String>,
    crv: Option<String>,
    n: Option<String>,
    e: Option<String>,
    x: Option<String>,
    y: Option<String>,
}

impl Jwk {
    /// The key, if it is one to verify signatures with, of a type that
    /// the registry verifies them with.
    fn key(self) -> Option<Key> {
        let to_verify = |ops: Vec<String>| ops.iter().any(|op| op == "verify");
        if self.usage.is_some_and(|usage| usage != "sig") || !self.key_ops.is_none_or(to_verify) {
            return None;
        }
        let decoded = |member: Option<String>| URL_SAFE_NO_PAD.decode(member?).ok();
        let public = match (self.kty.as_str(), self.crv.as_deref()) {
            ("RSA", _) => Public::Rsa {
                n: unpadded(decoded(self.n)?)?,
                e: unpadded(decoded(self.e)?)?,
            },
            ("EC", Some(crv)) => {
                let (curve, size) = match crv {
                    "P-256" => (Curve::P256, 32),
                    "P-384" => (Curve::P384, 48),
                    "P-521" => (Curve::P521, 66),
                    _ => return None,
                };
                let (x, y) = (decoded(self.x)?, decoded(self.y)?);
                if x.len() != size || y.len() != size {
                    return None;
                }
                let point = [&[4][..], &x, &y].concat();
                Public::Ec { curve, point }
            }
            ("OKP", Some("Ed25519")) => Public::Ed25519(decoded(self.x)?),
            _ => return None,
        };
        Some(Key {
            id: self.kid,
            algorithm: self.alg,
            public,
        })
    }
}

/// A big-endian unsigned integer without the zeros that `bytes` may start
/// with, if it isn't zero. Some providers have an RSA modulus begin with
/// a zero byte, which RFC 7518 doesn't allow.
fn unpadded(bytes: Vec<u8>) -> Option<Vec<u8>> {
    let start = bytes.iter().position(|&byte| byte != 0)?;
    Some(bytes[start..].to_vec())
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
    use aws_lc_rs::rand::SystemRandom;
    use aws_lc_rs::rsa::{KeyPair as RsaKeyPair, KeyPairComponents};
    use aws_lc_rs::signature::{
        ECDSA_P256_SHA256_FIXED_SIGNING, ECDSA_P384_SHA384_FIXED_SIGNING,
        ECDSA_P521_SHA512_FIXED_SIGNING, EcdsaKeyPair, EcdsaSigningAlgorithm, Ed25519KeyPair,
        KeyPair, RSA_PKCS1_SHA256, RSA_PKCS1_SHA384, RSA_PKCS1_SHA512, RSA_PSS_SHA256,
        RSA_PSS_SHA384, RSA_PSS_SHA512, RsaEncoding,
    };
    use serde_json::json;

    use super::*;

    const ISSUER: &str = "https://auth.example.com";

    /// The JWS of RFC 7515, appendix A.2, signed with RS256 by the key of
    /// [`rsa`].
    const RS256: &str = concat!(
        "eyJhbGciOiJSUzI1NiJ9.",
        "eyJpc3MiOiJqb2UiLA0KICJleHAiOjEzMDA4MTkzODAsDQogImh0dHA6Ly9leGFt",
        "cGxlLmNvbS9pc19yb290Ijp0cnVlfQ.",
        "cC4hiUPoj9Eetdgtv3hF80EGrhuB__dzERat0XF9g2VtQgr9PJbu3XOiZj5RZmh7",
        "AAuHIm4Bh-0Qc_lF5YKt_O8W2Fp5jujGbds9uJdbF9CUAr7t1dnZcAcQjbKBYNX4",
        "BAynRFdiuB--f_nZLgrnbyTyWzO75vRK5h6xBArLIARNPvkSjtQBMHlb1L07Qe7K",
        "0GarZRmB_eSN9383LcOLn6_dO--xi12jzDwusC-eOkHWEsqtFZESc6BfI7noOPqv",
        "hJ1phCnvWh6IeYI2w9QOYEUipUTI8np6LbgGY9Fs98rqVt5AXLIhWkWywlVmtVrB",
        "p0igcN_IoypGlUPQGe77Rw",
    );

    /// The JWS of RFC 7515, appendix A.3, signed with ES256 by the key of
    /// [`p256`].
    const ES256: &str = concat!(
        "eyJhbGciOiJFUzI1NiJ9.",
        "eyJpc3MiOiJqb2UiLA0KICJleHAiOjEzMDA4MTkzODAsDQogImh0dHA6Ly9leGFt",
        "cGxlLmNvbS9pc19yb290Ijp0cnVlfQ.",
        "DtEhU3ljbEg8L38VWAfUAqOyKAM6-Xx-F4GawxaepmXFCgfTjDxw5djxLa8ISlSA",
        "pmWQxfKTUJqPP3-Kg6NU1Q",
    );

    /// The JWS of RFC 7515, appendix A.4, signed with ES512 by the key of
    /// [`p521`].
    const ES512: &str = concat!(
        "eyJhbGciOiJFUzUxMiJ9.",
        "UGF5bG9hZA.",
        "AdwMgeerwtHoh-l192l60hp9wAHZFVJbLfD_UxMi70cwnZOYaRI1bKPWROc-mZZq",
        "wqT2SI-KGDKB34XO0aw_7XdtAG8GaSwFKdCAPZgoXD2YBJZCPEX3xKpRwcdOO8Kp",
        "EHwJjyqOgzDO7iKvU8vcnwNrmxYbSW9ERBXukOXolLzeO_Jn",
    );

    /// The JWS of RFC 8037, appendix A.5, signed with EdDSA by the key of
    /// [`ed25519`].
    const EDDSA: &str = concat!(
        "eyJhbGciOiJFZERTQSJ9.",
        "RXhhbXBsZSBvZiBFZDI1NTE5IHNpZ25pbmc.",
        "hgyY0il_MGCjP0JzlnLWG1PPOt7-09PGcvMg3AIbQR6dWbhijcNR4ki4iylGjg5B",
        "hVsPt9g7sVvpAr_MuM0KAg",
    );

    /// The RSA key of RFC 7515, appendix A.2.
    const RSA_N: &str = concat!(
        "ofgWCuLjybRlzo0tZWJjNiuSfb4p4fAkd_wWJcyQoTbji9k0l8W26mPddxHmfHQp",
        "-Vaw-4qPCJrcS2mJPMEzP1Pt0Bm4d4QlL-yRT-SFd2lZS-pCgNMsD1W_YpRPEwOW",
        "vG6b32690r2jZ47soMZo9wGzjb_7OMg0LOL-bSf63kpaSHSXndS5z5rexMdbBYUs",
        "LA9e-KXBdQOS-UTo7WTBEMa2R2CapHg665xsmtdVMTBQY4uDZlxvb3qCo5ZwKh9k",
        "G4LT6_I5IhlJH7aGhyxXFvUK-DWNmoudF8NAco9_h9iaGNj8q2ethFkMLs91kzk2",
        "PAcDTW9gb54h4FRWyuXpoQ",
    );
    const RSA_D: &str = concat!(
        "Eq5xpGnNCivDflJsRQBXHx1hdR1k6Ulwe2JZD50LpXyWPEAeP88vLNO97IjlA7_G",
        "Q5sLKMgvfTeXZx9SE-7YwVol2NXOoAJe46sui395IW_GO-pWJ1O0BkTGoVEn2bKV",
        "RUCgu-GjBVaYLU6f3l9kJfFNS3E0QbVdxzubSu3Mkqzjkn439X0M_V51gfpRLI9J",
        "YanrC4D4qAdGcopV_0ZHHzQlBjudU2QvXt4ehNYTCBr6XCLQUShb1juUO1ZdiYoF",
        "aFQT5Tw8bGUl_x_jTj3ccPDVZFD9pIuhLhBOneufuBiB4cS98l2SR_RQyGWSeWjn",
        "czT0QU91p1DhOVRuOopznQ",
    );
    const RSA_P: &str = concat!(
        "4BzEEOtIpmVdVEZNCqS7baC4crd0pqnRH_5IB3jw3bcxGn6QLvnEtfdUdiYrqBds",
        "s1l58BQ3KhooKeQTa9AB0Hw_Py5PJdTJNPY8cQn7ouZ2KKDcmnPGBY5t7yLc1QlQ",
        "5xHdwW1VhvKn-nXqhJTBgIPgtldC-KDV5z-y2XDwGUc",
    );
    const RSA_Q: &str = concat!(
        "uQPEfgmVtjL0Uyyx88GZFF1fOunH3-7cepKmtH4pxhtCoHqpWmT8YAmZxaewHgHA",
        "jLYsp1ZSe7zFYHj7C6ul7TjeLQeZD_YwD66t62wDmpe_HlB-TnBA-njbglfIsRLt",
        "XlnDzQkv5dTltRJ11BKBBypeeF6689rjcJIDEz9RWdc",
    );
    const RSA_DP: &str = concat!(
        "BwKfV3Akq5_MFZDFZCnW-wzl-CCo83WoZvnLQwCTeDv8uzluRSnm71I3QCLdhrqE",
        "2e9YkxvuxdBfpT_PI7Yz-FOKnu1R6HsJeDCjn12Sk3vmAktV2zb34MCdy7cpdTh_",
        "YVr7tss2u6vneTwrA86rZtu5Mbr1C1XsmvkxHQAdYo0",
    );
    const RSA_DQ: &str = concat!(
        "h_96-mK1R_7glhsum81dZxjTnYynPbZpHziZjeeHcXYsXaaMwkOlODsWa7I9xXDo",
        "RwbKgB719rrmI2oKr6N3Do9U0ajaHF-NKJnwgjMd2w9cjz3_-kyNlxAr2v4IKhGN",
        "pmM5iIgOS1VZnOZ68m6_pbLBSp3nssTdlqvd0tIiTHU",
    );
    const RSA_QI: &str = concat!(
        "IYd7DHOhrWvxkwPQsRM2tOgrjbcrfvtQJipd-DlcxyVuuM9sQLdgjVk2oy26F0Em",
        "pScGLq2MowX7fhd_QJQ3ydy5cY7YIBi87w93IKLEdfnbJtoOPLUW0ITrJReOgo1c",
        "q9SbsxYawBgfp_gh6A5603k2-ZQwVK0JKSHuLFkuQ3U",
    );

    fn rsa() -> Value {
        json!({"kty": "RSA", "n": RSA_N, "e": "AQAB"})
    }

    /// The P-256 key of RFC 7515, appendix A.3.
    fn p256() -> Value {
        json!({
            "kty": "EC",
            "crv": "P-256",
            "x": "f83OJ3D2xF1Bg8vub9tLe1gHMzV76e8Tus9uPHvRVEU",
            "y": "x_FEzRu9m36HLN_tue659LNpXW6pCyStikYjKIWI5a0",
        })
    }

    /// The P-521 key of RFC 7515, appendix A.4.
    fn p521() -> Value {
        json!({
            "kty": "EC",
            "crv": "P-521",
            "x": concat!(
                "AekpBQ8ST8a8VcfVOTNl353vSrDCLLJXmPk06wTjxrrjcBpXp5EOnYG_NjFZ6OvL",
                "FV1jSfS9tsz4qUxcWceqwQGk",
            ),
            "y": concat!(
                "ADSmRA43Z1DSNx_RvcLI87cdL07l6jQyyBXMoxVg_l2Th-x3S1WDhjDly79ajL4K",
                "kd0AZMaZmh9ubmf63e3kyMj2",
            ),
        })
    }

    /// The Ed25519 key of RFC 8037, appendix A.2.
    fn ed25519() -> Value {
        json!({"kty": "OKP", "crv": "Ed25519", "x": "11qYAYKxCrfVS_7TyWQHOg7hcvPapiMlrwIaaPcHURo"})
    }

    fn keys(set: &[Value]) -> Vec<Key> {
        KeySet { keys: set.to_vec() }.keys()
    }

    /// Checks that `text` is a JWS signed by one of the keys of `set`.
    fn signed(text: &str, set: &[Value]) -> Result<()> {
        let token = IdToken::parse(text)?;
        token.signed_by(token.algorithm()?, &keys(set))
    }

    fn encoded(bytes: impl AsRef<[u8]>) -> String {
        URL_SAFE_NO_PAD.encode(bytes)
    }

    /// A function that signs a message.
    type Sign = Box<dyn Fn(&[u8]) -> Vec<u8>>;

    /// A key to sign with `alg`, and the public part of it as a JWK.
    fn signer(alg: &str) -> (Value, Sign) {
        let ecdsa = |signing: &'static EcdsaSigningAlgorithm, crv: &str| -> (Value, Sign) {
            let pair = EcdsaKeyPair::generate(signing).unwrap();
            let point = pair.public_key().as_ref();
            let (x, y) = point[1..].split_at(point.len() / 2);
            let jwk = json!({"kty": "EC", "crv": crv, "x": encoded(x), "y": encoded(y)});
            let sign = move |message: &[u8]| {
                let signature = pair.sign(&SystemRandom::new(), message).unwrap();
                signature.as_ref().to_vec()
            };
            (jwk, Box::new(sign))
        };
        let encoding: &'static dyn RsaEncoding = match alg {
            "ES256" => return ecdsa(&ECDSA_P256_SHA256_FIXED_SIGNING, "P-256"),
            "ES384" => return ecdsa(&ECDSA_P384_SHA384_FIXED_SIGNING, "P-384"),
            "ES512" => return ecdsa(&ECDSA_P521_SHA512_FIXED_SIGNING, "P-521"),
            "EdDSA" | "Ed25519" => {
                let pair = Ed25519KeyPair::generate().unwrap();
                let x = encoded(pair.public_key());
                let jwk = json!({"kty": "OKP", "crv": "Ed25519", "x": x});
                return (
                    jwk,
                    Box::new(move |message| pair.sign(message).as_ref().to_vec()),
                );
            }
            "RS256" => &RSA_PKCS1_SHA256,
            "RS384" => &RSA_PKCS1_SHA384,
            "RS512" => &RSA_PKCS1_SHA512,
            "PS256" => &RSA_PSS_SHA256,
            "PS384" => &RSA_PSS_SHA384,
            "PS512" => &RSA_PSS_SHA512,
            _ => panic!("no key for {alg}"),
        };
        let decoded = |text: &str| URL_SAFE_NO_PAD.decode(text).unwrap();
        let pair = RsaKeyPair::from_components(&KeyPairComponents {
            public_key: RsaPublicKeyComponents {
                n: decoded(RSA_N),
                e: decoded("AQAB"),
            },
            d: decoded(RSA_D),
            p: decoded(RSA_P),
            q: decoded(RSA_Q),
            dP: decoded(RSA_DP),
            dQ: decoded(RSA_DQ),
            qInv: decoded(RSA_QI),
        })
        .unwrap();
        let sign = move |message: &[u8]| {
            let mut signature = vec![0; pair.public_modulus_len()];
            let random = SystemRandom::new();
            pair.sign(encoding, &random, message, &mut signature)
                .unwrap();
            signature
        };
        (rsa(), Box::new(sign))
    }

    /// A JWS of `payload` with `header`, signed by `sign`.
    fn jws(header: &Value, payload: &[u8], sign: &Sign) -> String {
        let signed = format!("{}.{}", encoded(header.to_string()), encoded(payload));
        format!("{signed}.{}", encoded(sign(signed.as_bytes())))
    }

    /// `text` with the first character of its payload changed.
    fn altered(text: &str) -> String {
        let (header, rest) = text.split_once('.').unwrap();
        let other = if rest.starts_with('A') { 'B' } else { 'A' };
        format!("{header}.{other}{}", &rest[1..])
    }

    const ALGORITHMS: [&str; 11] = [
        "RS256", "RS384", "RS512", "PS256", "PS384", "PS512", "ES256", "ES384", "ES512", "EdDSA",
        "Ed25519",
    ];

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
        let text = token(claims);
        let claims = IdToken::parse(&text)?.claims()?;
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
        let (_, rest) = token.split_once('.').unwrap();
        let not_json = format!("{}.{rest}", encoded("not json"));
        for text in [
            "",
            "a.b",
            unsigned,
            &format!("{token}.c2ln"),
            "a.b!.c",
            &not_json,
        ] {
            let error = IdToken::parse(text).err().unwrap().to_string();
            assert!(error.contains("no signed JWT"), "{text}: {error}");
        }
    }

    #[test]
    fn verifies_the_examples_of_the_specifications() {
        let set = [rsa(), p256(), p521(), ed25519()];
        for example in [RS256, ES256, ES512, EDDSA] {
            signed(example, &set).unwrap();
            let error = signed(&altered(example), &set).unwrap_err().to_string();
            assert!(error.contains("not that of a key"), "{example}: {error}");
        }
        for (example, set) in [
            (RS256, [p256(), ed25519()]),
            (ES256, [p521(), rsa()]),
            (EDDSA, [p256(), rsa()]),
        ] {
            let error = signed(example, &set).unwrap_err().to_string();
            assert!(error.contains("publishes no"), "{example}: {error}");
        }
    }

    #[test]
    fn verifies_each_algorithm_with_a_key_of_its_type() {
        let eddsa = |alg: &str| matches!(alg, "EdDSA" | "Ed25519");
        for alg in ALGORITHMS {
            let (jwk, sign) = signer(alg);
            for named in ALGORITHMS {
                let token = jws(&json!({"alg": named}), b"{}", &sign);
                let verified = signed(&token, std::slice::from_ref(&jwk));
                let same = named == alg || eddsa(named) && eddsa(alg);
                assert_eq!(verified.is_ok(), same, "{alg} named {named}: {verified:?}");
            }
        }
    }

    #[test]
    fn refuses_a_token_that_is_not_signed_as_it_should_be() {
        let (jwk, sign) = signer("ES256");
        let named = |kid: &str| {
            let mut key = jwk.clone();
            key["kid"] = json!(kid);
            key
        };
        let token = |header: Value| jws(&header, b"{}", &sign);
        let unsigned = format!("{}.{}.", encoded(r#"{"alg":"none"}"#), encoded("{}"));
        let (_, other) = signer("ES256");
        for (text, set, expected) in [
            (unsigned, vec![named("k")], "not signed"),
            (
                token(json!({"alg": "HS256"})),
                vec![named("k")],
                "\"HS256\", which the registry doesn't verify",
            ),
            (
                token(json!({"alg": "ES256K"})),
                vec![named("k")],
                "\"ES256K\", which the registry doesn't verify",
            ),
            (
                token(json!({"alg": "ES256", "crit": ["exp"], "exp": 1})),
                vec![named("k")],
                "must be understood",
            ),
            (
                token(json!({"alg": "ES256", "kid": "j"})),
                vec![named("k")],
                "by the key \"j\", and the provider publishes no such key",
            ),
            (
                token(json!({"alg": "ES256"})),
                vec![],
                "ES256, and the provider publishes no key for it",
            ),
            (
                jws(&json!({"alg": "ES256", "kid": "k"}), b"{}", &other),
                vec![named("k")],
                "not that of a key",
            ),
        ] {
            let error = signed(&text, &set).unwrap_err().to_string();
            assert!(error.contains(expected), "{text}: {error}");
        }

        let text = token(json!({"alg": "ES256", "kid": "k"}));
        signed(&text, &[named("j"), named("k")]).unwrap();
        signed(&token(json!({"alg": "ES256"})), &[named("k")]).unwrap();
        let mut key = named("k");
        for (member, value, takes) in [
            ("alg", json!("ES256"), true),
            ("alg", json!("ES384"), false),
            ("use", json!("sig"), true),
            ("use", json!("enc"), false),
            ("key_ops", json!(["verify"]), true),
            ("key_ops", json!(["sign"]), false),
        ] {
            key[member] = value.clone();
            let error = signed(&text, std::slice::from_ref(&key)).err();
            assert_eq!(error.is_none(), takes, "{member}: {value}: {error:?}");
            key = named("k");
        }
    }

    #[test]
    fn reads_the_keys_that_it_verifies_with() {
        let with = |key: Value, member: &str, value: Value| {
            let mut key = key;
            key[member] = value;
            key
        };
        let padded = {
            let mut n = vec![0];
            n.extend(URL_SAFE_NO_PAD.decode(RSA_N).unwrap());
            with(rsa(), "n", json!(encoded(n)))
        };
        assert_eq!(keys(&[padded]), keys(&[rsa()]));
        let short = encoded(
            &URL_SAFE_NO_PAD
                .decode(p256()["x"].as_str().unwrap())
                .unwrap()[1..],
        );
        for key in [
            with(p256(), "x", json!(short)),
            with(p256(), "crv", json!("secp256k1")),
            with(p256(), "kty", json!("RSA")),
            with(rsa(), "n", json!("AA")),
            with(rsa(), "e", Value::Null),
            with(ed25519(), "crv", json!("X25519")),
            with(ed25519(), "x", json!("not base64!")),
            json!({"kty": "oct", "k": "c2VjcmV0"}),
            json!({"kid": "k"}),
            json!("a key"),
        ] {
            assert_eq!(keys(std::slice::from_ref(&key)), [], "{key}");
        }
        let set = [json!({"kty": "oct", "k": "c2VjcmV0"}), p256(), ed25519()];
        let read: Vec<Public> = keys(&set).into_iter().map(|key| key.public).collect();
        assert!(
            matches!(
                read.as_slice(),
                [Public::Ec { curve: Curve::P256, point }, Public::Ed25519(x)]
                    if point.len() == 65 && x.len() == 32
            ),
            "{read:?}"
        );
    }

    #[test]
    fn reads_the_keys_again_when_they_are_old_or_lack_one() {
        let uri = Url::parse("https://auth.example.com/keys").unwrap();
        let start = Instant::now();
        let second = Duration::from_secs(1);
        let mut cache = KeyCache::default();
        assert!(!cache.fresh(&uri, start));
        cache.keys = Some(Keys {
            uri: uri.clone(),
            read: start,
            keys: Vec::new(),
        });
        assert!(cache.fresh(&uri, start + KNOWN_FOR - second));
        assert!(!cache.fresh(&uri, start + KNOWN_FOR));
        let moved = Url::parse("https://auth.example.com/other-keys").unwrap();
        assert!(!cache.fresh(&moved, start));

        assert!(cache.may_look_up(start));
        cache.looked_up = Some(start);
        assert!(!cache.may_look_up(start + LOOKUP_PAUSE - second));
        assert!(cache.may_look_up(start + LOOKUP_PAUSE));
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
            jwks_uri: format!("{ISSUER}/keys"),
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
        assert_eq!(endpoints.keys.as_str(), "https://auth.example.com/keys");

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
        let mut keys = discovery(None);
        keys.jwks_uri = "keys".to_owned();
        let error = keys.endpoints(ISSUER).unwrap_err();
        assert!(error.to_string().contains("key set"), "{error}");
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

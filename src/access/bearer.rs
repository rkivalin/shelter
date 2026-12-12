//! Bearer tokens: what the token service issues and `/v2/` requests carry.
//!
//! A bearer token is a JWT signed with HMAC-SHA256. Its `access` claims say
//! what it allows, in the form of the Docker token authentication spec. The
//! registry is the only party that reads it, so clients treat it as
//! opaque.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use url::{Position, Url};

use crate::config::{Auth, Secret};

/// How long a token is valid after it is issued.
pub const LIFETIME: Duration = Duration::from_secs(5 * 60);

/// How far the clock of the instance that checks a token may be behind the
/// one that issued it.
const LEEWAY: u64 = 60;

/// What the signing key is derived from the configured secret with, so
/// that the secret can key other things too.
const KEY_CONTEXT: &[u8] = b"shelter bearer token";

const HEADER: &str = r#"{"alg":"HS256","typ":"JWT"}"#;

type HmacSha256 = Hmac<Sha256>;

/// Issues bearer tokens and checks the ones that requests carry.
pub struct Signer {
    service: String,
    realm: String,
    key: [u8; 32],
    previous_key: Option<[u8; 32]>,
}

impl Signer {
    /// A signer with the keys of `auth`, for the registry that clients reach
    /// at `external_url`.
    pub fn new(auth: &Auth, external_url: &Url) -> Self {
        Self {
            service: external_url[Position::BeforeHost..Position::AfterPort].to_owned(),
            realm: format!("{}/token", &external_url[..Position::AfterPort]),
            key: derive_key(&auth.secret),
            previous_key: auth.previous_secret.as_ref().map(derive_key),
        }
    }

    /// The name of the registry in the token protocol: the host and the
    /// port of its external URL. Tokens are issued by it and for it.
    pub fn service(&self) -> &str {
        &self.service
    }

    /// The URL of the token service, which a client that needs a token is
    /// sent to.
    pub fn realm(&self) -> &str {
        &self.realm
    }

    /// Issues a token for `subject`, the name of a principal or nothing for
    /// an anonymous client, that allows `access` from `now` on.
    pub fn issue(
        &self,
        subject: Option<&str>,
        access: Vec<Access>,
        now: SystemTime,
    ) -> Result<String, getrandom::Error> {
        let mut id = [0; 16];
        getrandom::fill(&mut id)?;
        let now = seconds(now);
        let claims = Claims {
            iss: self.service.clone(),
            sub: subject.map(str::to_owned),
            aud: self.service.clone(),
            iat: now,
            nbf: now,
            exp: now + LIFETIME.as_secs(),
            jti: URL_SAFE_NO_PAD.encode(id),
            access,
        };
        let claims = serde_json::to_vec(&claims).expect("claims serialize");
        let signed = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(HEADER),
            URL_SAFE_NO_PAD.encode(claims)
        );
        let signature = mac(&self.key, &signed).finalize().into_bytes();
        Ok(format!("{signed}.{}", URL_SAFE_NO_PAD.encode(signature)))
    }

    /// The claims of `token`, or nothing unless this registry issued it,
    /// with either key, and it is valid at `now`.
    pub fn verify(&self, token: &str, now: SystemTime) -> Option<Claims> {
        let (signed, signature) = token.rsplit_once('.')?;
        let (header, claims) = signed.split_once('.')?;
        let signature = URL_SAFE_NO_PAD.decode(signature).ok()?;
        let keys = std::iter::once(&self.key).chain(&self.previous_key);
        let mut keys = keys.map(|key| mac(key, signed).verify_slice(&signature));
        if !keys.any(|result| result.is_ok()) {
            return None;
        }
        let header: Header = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(header).ok()?).ok()?;
        if header.alg != "HS256" {
            return None;
        }
        let claims: Claims = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(claims).ok()?).ok()?;
        let now = seconds(now);
        let valid = claims.iss == self.service
            && claims.aud == self.service
            && claims.nbf <= now + LEEWAY
            && now < claims.exp;
        valid.then_some(claims)
    }
}

/// What a token says.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claims {
    /// The registry that issued the token.
    pub iss: String,
    /// The name of the principal the token was issued to. An anonymous
    /// client's token has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub: Option<String>,
    /// The registry the token is for.
    pub aud: String,
    /// When the token was issued, in seconds since the Unix epoch.
    pub iat: u64,
    /// When the token becomes valid.
    pub nbf: u64,
    /// When the token stops being valid.
    pub exp: u64,
    /// A random id of the token.
    pub jti: String,
    /// What the token allows.
    pub access: Vec<Access>,
}

impl Claims {
    /// Whether the token allows `action` on resource `name` of type `kind`,
    /// such as `pull` on `repository` `library/app`.
    pub fn allows(&self, kind: &str, name: &str, action: &str) -> bool {
        self.access.iter().any(|access| {
            access.kind == kind && access.name == name && access.actions.iter().any(|a| a == action)
        })
    }
}

/// The actions a token allows on one resource.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Access {
    /// The type of the resource: `repository` or `registry`.
    #[serde(rename = "type")]
    pub kind: String,
    /// The name of the resource, such as a repository name or `catalog`.
    pub name: String,
    /// The actions, such as `pull` and `push`.
    pub actions: Vec<String>,
}

/// A scope that a client asks the token service for, such as
/// `repository:library/app:pull,push`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scope {
    /// The type of the resource, without the class that may follow it in
    /// parentheses.
    pub kind: String,
    /// The name of the resource. It may have colons of its own.
    pub name: String,
    /// The actions, each once, in the order the client named them.
    pub actions: Vec<String>,
}

impl Scope {
    /// Takes a scope of the form `type:name:actions`, where the type may be
    /// followed by a class in parentheses, as in `repository(plugin)`, and
    /// the actions are separated by commas.
    pub fn parse(scope: &str) -> Option<Self> {
        let (kind, rest) = scope.split_once(':')?;
        let (name, actions) = rest.rsplit_once(':')?;
        let kind = match kind.split_once('(') {
            Some((kind, class)) => class.ends_with(')').then_some(kind)?,
            None => kind,
        };
        if kind.is_empty() || name.is_empty() {
            return None;
        }
        let mut scope = Self {
            kind: kind.to_owned(),
            name: name.to_owned(),
            actions: Vec::new(),
        };
        scope.add_actions(actions.split(',').map(str::to_owned));
        Some(scope)
    }

    /// Adds the actions of `scope` to the actions of this one, if both are
    /// about the same resource. Returns whether it did.
    pub fn merge(&mut self, scope: Self) -> bool {
        if self.kind != scope.kind || self.name != scope.name {
            return false;
        }
        self.add_actions(scope.actions);
        true
    }

    fn add_actions(&mut self, actions: impl IntoIterator<Item = String>) {
        for action in actions {
            if !action.is_empty() && !self.actions.contains(&action) {
                self.actions.push(action);
            }
        }
    }
}

#[derive(Deserialize)]
struct Header {
    alg: String,
}

fn derive_key(secret: &Secret) -> [u8; 32] {
    mac(secret.expose().as_bytes(), KEY_CONTEXT)
        .finalize()
        .into_bytes()
        .into()
}

fn mac(key: &[u8], message: impl AsRef<[u8]>) -> HmacSha256 {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC takes a key of any length");
    mac.update(message.as_ref());
    mac
}

fn seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "0123456789abcdef0123456789abcdef";
    const OTHER_SECRET: &str = "fedcba9876543210fedcba9876543210";

    fn auth(secret: &str, previous: Option<&str>) -> Auth {
        Auth {
            secret: Secret::new(secret),
            previous_secret: previous.map(Secret::new),
            principals_file: None,
            oidc: None,
        }
    }

    fn signer(secret: &str, previous: Option<&str>) -> Signer {
        let url = Url::parse("https://registry.example.com:8443").unwrap();
        Signer::new(&auth(secret, previous), &url)
    }

    fn pull(name: &str) -> Access {
        Access {
            kind: "repository".to_owned(),
            name: name.to_owned(),
            actions: vec!["pull".to_owned()],
        }
    }

    fn at(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(seconds)
    }

    const NOW: u64 = 1_800_000_000;

    #[test]
    fn names_the_service_by_host_and_port_and_the_realm_by_the_url() {
        let signer = signer(SECRET, None);
        assert_eq!(signer.service(), "registry.example.com:8443");
        assert_eq!(signer.realm(), "https://registry.example.com:8443/token");
        let url = Url::parse("https://registry.example.com").unwrap();
        let signer = Signer::new(&auth(SECRET, None), &url);
        assert_eq!(signer.service(), "registry.example.com");
        assert_eq!(signer.realm(), "https://registry.example.com/token");
    }

    #[test]
    fn verifies_a_token_it_issued() {
        let signer = signer(SECRET, None);
        let token = signer
            .issue(Some("ci"), vec![pull("library/app")], at(NOW))
            .unwrap();
        let claims = signer.verify(&token, at(NOW + 10)).unwrap();
        assert_eq!(claims.iss, "registry.example.com:8443");
        assert_eq!(claims.aud, "registry.example.com:8443");
        assert_eq!(claims.sub.as_deref(), Some("ci"));
        assert_eq!((claims.iat, claims.nbf, claims.exp), (NOW, NOW, NOW + 300));
        assert_eq!(claims.access, [pull("library/app")]);
        assert_eq!(URL_SAFE_NO_PAD.decode(&claims.jti).unwrap().len(), 16);
    }

    #[test]
    fn issues_a_token_of_the_jwt_form() {
        let token = signer(SECRET, None).issue(None, vec![], at(NOW)).unwrap();
        let parts: Vec<_> = token.split('.').collect();
        assert_eq!(parts.len(), 3);
        assert_eq!(URL_SAFE_NO_PAD.decode(parts[0]).unwrap(), HEADER.as_bytes());
        let claims: serde_json::Value =
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[1]).unwrap()).unwrap();
        assert_eq!(claims["access"], serde_json::json!([]));
        assert!(claims.get("sub").is_none(), "{claims}");
        assert_eq!(URL_SAFE_NO_PAD.decode(parts[2]).unwrap().len(), 32);
    }

    #[test]
    fn gives_each_token_its_own_id() {
        let signer = signer(SECRET, None);
        let one = signer.issue(None, vec![], at(NOW)).unwrap();
        let other = signer.issue(None, vec![], at(NOW)).unwrap();
        assert_ne!(one, other);
    }

    #[test]
    fn refuses_a_token_outside_its_lifetime() {
        let signer = signer(SECRET, None);
        let token = signer.issue(None, vec![], at(NOW)).unwrap();
        assert!(signer.verify(&token, at(NOW + 299)).is_some());
        assert!(signer.verify(&token, at(NOW + 300)).is_none());
        assert!(signer.verify(&token, at(NOW - 60)).is_some());
        assert!(signer.verify(&token, at(NOW - 61)).is_none());
    }

    #[test]
    fn checks_a_token_with_the_previous_secret_too() {
        let old = signer(OTHER_SECRET, None)
            .issue(None, vec![], at(NOW))
            .unwrap();
        assert!(signer(SECRET, None).verify(&old, at(NOW)).is_none());
        let rotated = signer(SECRET, Some(OTHER_SECRET));
        assert!(rotated.verify(&old, at(NOW)).is_some());

        let new = rotated.issue(None, vec![], at(NOW)).unwrap();
        assert!(signer(SECRET, None).verify(&new, at(NOW)).is_some());
        assert!(signer(OTHER_SECRET, None).verify(&new, at(NOW)).is_none());
    }

    #[test]
    fn refuses_a_token_for_another_service() {
        let token = signer(SECRET, None).issue(None, vec![], at(NOW)).unwrap();
        let url = Url::parse("https://registry.example.com").unwrap();
        let other = Signer::new(&auth(SECRET, None), &url);
        assert!(other.verify(&token, at(NOW)).is_none());
    }

    #[test]
    fn refuses_a_changed_token() {
        let signer = signer(SECRET, None);
        let token = signer
            .issue(Some("ci"), vec![pull("library/app")], at(NOW))
            .unwrap();
        let (signed, signature) = token.rsplit_once('.').unwrap();
        let (header, claims) = signed.split_once('.').unwrap();
        let mut changed: serde_json::Value =
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(claims).unwrap()).unwrap();
        changed["access"][0]["actions"] = serde_json::json!(["pull", "push"]);
        let changed = URL_SAFE_NO_PAD.encode(changed.to_string());
        let none = URL_SAFE_NO_PAD.encode(r#"{"alg":"none","typ":"JWT"}"#);
        for token in [
            format!("{header}.{changed}.{signature}"),
            format!("{none}.{claims}."),
            format!("{none}.{claims}.{signature}"),
            format!("{header}.{claims}."),
            format!("{header}.{claims}.{}", &signature[1..]),
            format!("{header}.{claims}"),
            format!("{signed}.{signature}.{signature}"),
            String::new(),
        ] {
            assert!(signer.verify(&token, at(NOW)).is_none(), "{token}");
        }
    }

    #[test]
    fn refuses_a_token_signed_with_another_algorithm_name() {
        let signer = signer(SECRET, None);
        let claims = signer.issue(None, vec![], at(NOW)).unwrap();
        let claims = claims.split('.').nth(1).unwrap();
        let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"HS512","typ":"JWT"}"#);
        let signed = format!("{header}.{claims}");
        let signature = URL_SAFE_NO_PAD.encode(mac(&signer.key, &signed).finalize().into_bytes());
        assert!(
            signer
                .verify(&format!("{signed}.{signature}"), at(NOW))
                .is_none()
        );
    }

    #[test]
    fn tells_what_a_token_allows() {
        let claims = Claims {
            iss: String::new(),
            sub: None,
            aud: String::new(),
            iat: 0,
            nbf: 0,
            exp: 0,
            jti: String::new(),
            access: vec![pull("library/app")],
        };
        assert!(claims.allows("repository", "library/app", "pull"));
        assert!(!claims.allows("repository", "library/app", "push"));
        assert!(!claims.allows("repository", "library/other", "pull"));
        assert!(!claims.allows("registry", "library/app", "pull"));
    }

    #[test]
    fn parses_a_scope() {
        let scope = |kind: &str, name: &str, actions: &[&str]| Scope {
            kind: kind.to_owned(),
            name: name.to_owned(),
            actions: actions.iter().map(|&action| action.to_owned()).collect(),
        };
        for (text, parsed) in [
            (
                "repository:library/app:pull,push",
                scope("repository", "library/app", &["pull", "push"]),
            ),
            (
                "repository:library/app:push,pull,push,",
                scope("repository", "library/app", &["push", "pull"]),
            ),
            ("registry:catalog:*", scope("registry", "catalog", &["*"])),
            (
                "repository(plugin):library/app:pull",
                scope("repository", "library/app", &["pull"]),
            ),
            (
                "repository:registry.example.com:5000/app:pull",
                scope("repository", "registry.example.com:5000/app", &["pull"]),
            ),
            ("repository:app:", scope("repository", "app", &[])),
        ] {
            assert_eq!(Scope::parse(text), Some(parsed), "{text}");
        }
        for text in [
            "",
            "repository",
            "repository:app",
            ":app:pull",
            "repository::pull",
            "repository(plugin:app:pull",
        ] {
            assert_eq!(Scope::parse(text), None, "{text}");
        }
    }

    #[test]
    fn merges_scopes_of_the_same_resource() {
        let mut scope = Scope::parse("repository:app:pull").unwrap();
        assert!(scope.merge(Scope::parse("repository:app:push,pull").unwrap()));
        assert_eq!(scope.actions, ["pull", "push"]);
        assert!(!scope.merge(Scope::parse("repository:other:delete").unwrap()));
        assert!(!scope.merge(Scope::parse("registry:app:delete").unwrap()));
        assert_eq!(scope.actions, ["pull", "push"]);
    }
}

//! Who sends a request to `/v2/`, and what the bearer token of the request
//! allows.

use std::time::SystemTime;

use axum::http::header::{AUTHORIZATION, WWW_AUTHENTICATE};
use axum::http::{HeaderMap, HeaderValue};

use super::endpoint::Action;
use super::{Code, Error};
use crate::access::bearer::{Claims, Signer};
use crate::name::RepoName;

/// The sender of a request whose bearer token the registry has checked.
#[derive(Debug)]
pub struct Caller {
    claims: Claims,
}

impl Caller {
    /// The name of the principal the token was issued to, or nothing for an
    /// anonymous client.
    pub fn name(&self) -> Option<&str> {
        self.claims.sub.as_deref()
    }

    /// Whether the token allows `action` in repository `repo`. A token with
    /// `*` for the repository allows every action.
    pub fn may(&self, repo: &RepoName, action: Action) -> bool {
        let allows = |action| self.claims.allows("repository", repo.as_str(), action);
        allows(action.as_str()) || allows("*")
    }

    fn may_list_repositories(&self) -> bool {
        self.claims.allows("registry", "catalog", "*")
    }
}

/// What a request needs its token to allow.
#[derive(Debug, Default)]
pub struct Needs<'a> {
    /// The repository the request acts on and what it does there.
    pub action: Option<(&'a RepoName, Action)>,
    /// A repository the request reads from if the token allows it, and
    /// does without otherwise: the source of a mount.
    pub optional_pull: Option<&'a RepoName>,
    /// Whether the request lists the repositories of the registry.
    pub catalog: bool,
}

impl Needs<'_> {
    /// The scope that a client is told to ask the token service for, as in
    /// `repository:library/app:pull,push`. A push asks for pull too, which
    /// every client that pushes needs to check what the registry has.
    fn scope(&self) -> Option<String> {
        let mut scopes = Vec::new();
        if let Some((repo, action)) = self.action {
            let actions = match action {
                Action::Push => "pull,push",
                _ => action.as_str(),
            };
            scopes.push(format!("repository:{}:{actions}", repo.as_str()));
        }
        if let Some(source) = self
            .optional_pull
            .filter(|source| self.action.is_none_or(|(repo, _)| repo != *source))
        {
            scopes.push(format!("repository:{}:pull", source.as_str()));
        }
        if self.catalog {
            scopes.push("registry:catalog:*".to_owned());
        }
        (!scopes.is_empty()).then(|| scopes.join(" "))
    }
}

/// Checks the bearer token of a request that `needs` it to allow some
/// actions. The token has to be one that `signer` issued and that is valid
/// now. Every request needs one, `/v2/` too, which is how a client learns
/// where to get one.
///
/// A request without such a token, or whose token doesn't allow what it
/// needs, gets `401` with a challenge that names the token service and the
/// scope the request needs. That has the client ask for a token with more
/// access before it tries again. Basic credentials are no token: a client
/// sends them to the token service.
pub fn authorize(signer: &Signer, headers: &HeaderMap, needs: &Needs) -> Result<Caller, Error> {
    let token = headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, token)| token.trim());
    let Some(token) = token else {
        return Err(challenge(signer, needs, None));
    };
    let Some(claims) = signer.verify(token, SystemTime::now()) else {
        return Err(challenge(signer, needs, Some("invalid_token")));
    };
    let caller = Caller { claims };
    let allowed = needs
        .action
        .is_none_or(|(repo, action)| caller.may(repo, action))
        && (!needs.catalog || caller.may_list_repositories());
    if !allowed {
        return Err(insufficient(signer, needs));
    }
    Ok(caller)
}

/// The answer to a request whose token allows less than it needs, which
/// has the client ask for a token that allows all of it.
pub fn insufficient(signer: &Signer, needs: &Needs) -> Error {
    challenge(signer, needs, Some("insufficient_scope"))
}

/// The answer to a request whose token is missing, invalid with `error`
/// as RFC 6750 names it, or too narrow.
fn challenge(signer: &Signer, needs: &Needs, error: Option<&str>) -> Error {
    let mut value = format!(
        r#"Bearer realm="{}",service="{}""#,
        signer.realm(),
        signer.service()
    );
    if let Some(scope) = needs.scope() {
        value.push_str(&format!(r#",scope="{scope}""#));
    }
    if let Some(error) = error {
        value.push_str(&format!(r#",error="{error}""#));
    }
    let message = match error {
        Some("insufficient_scope") => "the token doesn't allow the request",
        Some(_) => "the token is invalid or has expired",
        None => "the request needs a bearer token from the token service",
    };
    let error = Error::new(Code::Unauthorized, message);
    match HeaderValue::from_str(&value) {
        Ok(value) => error.with_header(WWW_AUTHENTICATE, value),
        Err(err) => Error::from(err),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use axum::http::StatusCode;
    use url::Url;

    use super::*;
    use crate::access::bearer::Access;
    use crate::config::{Auth, Secret};

    fn signer() -> Signer {
        let auth = Auth {
            secret: Secret::new("0123456789abcdef0123456789abcdef"),
            previous_secret: None,
            principals_file: None,
            oidc: None,
        };
        Signer::new(&auth, &Url::parse("https://registry.example.com").unwrap())
    }

    fn name(name: &str) -> RepoName {
        RepoName::parse(name).unwrap()
    }

    fn access(kind: &str, name: &str, actions: &[&str]) -> Access {
        Access {
            kind: kind.to_owned(),
            name: name.to_owned(),
            actions: actions.iter().map(|&action| action.to_owned()).collect(),
        }
    }

    fn bearer(token: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        let value = HeaderValue::from_str(&format!("Bearer {token}")).unwrap();
        headers.insert(AUTHORIZATION, value);
        headers
    }

    fn token(signer: &Signer, access: Vec<Access>) -> HeaderMap {
        bearer(&signer.issue(Some("ci"), access, SystemTime::now()).unwrap())
    }

    fn challenged(result: Result<Caller, Error>) -> String {
        let error = result.unwrap_err();
        assert_eq!(
            (error.status(), error.code()),
            (StatusCode::UNAUTHORIZED, Code::Unauthorized)
        );
        let response = axum::response::IntoResponse::into_response(error);
        let challenge = response.headers()[WWW_AUTHENTICATE].to_str().unwrap();
        challenge.to_owned()
    }

    #[test]
    fn lets_a_request_through_that_its_token_allows() {
        let signer = signer();
        let app = name("library/app");
        let headers = token(
            &signer,
            vec![access("repository", "library/app", &["pull"])],
        );
        let needs = Needs {
            action: Some((&app, Action::Pull)),
            ..Needs::default()
        };
        let caller = authorize(&signer, &headers, &needs).unwrap();
        assert_eq!(caller.name(), Some("ci"));
        assert!(caller.may(&app, Action::Pull));
        assert!(!caller.may(&app, Action::Push));
        assert!(!caller.may(&name("library/other"), Action::Pull));
    }

    #[test]
    fn takes_a_star_for_every_action() {
        let signer = signer();
        let app = name("library/app");
        let headers = token(&signer, vec![access("repository", "library/app", &["*"])]);
        let caller = authorize(&signer, &headers, &Needs::default()).unwrap();
        for action in [Action::Pull, Action::Push, Action::Delete] {
            assert!(caller.may(&app, action), "{action:?}");
        }
    }

    #[test]
    fn challenges_a_request_without_a_valid_token() {
        let signer = signer();
        let app = name("library/app");
        let needs = Needs {
            action: Some((&app, Action::Push)),
            ..Needs::default()
        };
        let expected = r#"Bearer realm="https://registry.example.com/token",service="registry.example.com",scope="repository:library/app:pull,push""#;
        assert_eq!(
            challenged(authorize(&signer, &HeaderMap::new(), &needs)),
            expected
        );
        let mut basic = HeaderMap::new();
        basic.insert(
            AUTHORIZATION,
            HeaderValue::from_static("Basic Y2k6cGFzcw=="),
        );
        assert_eq!(challenged(authorize(&signer, &basic, &needs)), expected);
        assert_eq!(
            challenged(authorize(&signer, &bearer("not.a.token"), &needs)),
            format!(r#"{expected},error="invalid_token""#)
        );
        let old = signer
            .issue(
                None,
                vec![access("repository", "library/app", &["pull", "push"])],
                SystemTime::now() - Duration::from_secs(600),
            )
            .unwrap();
        assert_eq!(
            challenged(authorize(&signer, &bearer(&old), &needs)),
            format!(r#"{expected},error="invalid_token""#)
        );
    }

    #[test]
    fn challenges_a_request_that_its_token_does_not_allow() {
        let signer = signer();
        let app = name("library/app");
        let headers = token(
            &signer,
            vec![access("repository", "library/app", &["pull"])],
        );
        for (action, scope) in [
            (Action::Push, "repository:library/app:pull,push"),
            (Action::Delete, "repository:library/app:delete"),
        ] {
            let needs = Needs {
                action: Some((&app, action)),
                ..Needs::default()
            };
            assert_eq!(
                challenged(authorize(&signer, &headers, &needs)),
                format!(
                    r#"Bearer realm="https://registry.example.com/token",service="registry.example.com",scope="{scope}",error="insufficient_scope""#
                )
            );
        }
        let needs = Needs {
            action: Some((&name("library/other"), Action::Pull)),
            ..Needs::default()
        };
        assert!(challenged(authorize(&signer, &headers, &needs)).contains("library/other:pull"));
        let needs = Needs {
            catalog: true,
            ..Needs::default()
        };
        assert!(
            challenged(authorize(&signer, &headers, &needs))
                .contains(r#"scope="registry:catalog:*""#)
        );
    }

    #[test]
    fn names_the_source_of_a_mount_in_the_challenge_but_does_not_need_it() {
        let signer = signer();
        let (app, base) = (name("library/app"), name("library/base"));
        let needs = Needs {
            action: Some((&app, Action::Push)),
            optional_pull: Some(&base),
            ..Needs::default()
        };
        assert!(
            challenged(authorize(&signer, &HeaderMap::new(), &needs)).contains(
                r#"scope="repository:library/app:pull,push repository:library/base:pull""#
            )
        );
        let headers = token(
            &signer,
            vec![access("repository", "library/app", &["pull", "push"])],
        );
        let caller = authorize(&signer, &headers, &needs).unwrap();
        assert!(!caller.may(&base, Action::Pull));

        let needs = Needs {
            action: Some((&app, Action::Push)),
            optional_pull: Some(&app),
            ..Needs::default()
        };
        assert!(
            challenged(authorize(&signer, &HeaderMap::new(), &needs))
                .ends_with(r#"scope="repository:library/app:pull,push""#)
        );
    }

    #[test]
    fn takes_any_valid_token_for_a_request_that_needs_nothing() {
        let signer = signer();
        assert_eq!(
            challenged(authorize(&signer, &HeaderMap::new(), &Needs::default())),
            r#"Bearer realm="https://registry.example.com/token",service="registry.example.com""#
        );
        let anonymous = signer.issue(None, Vec::new(), SystemTime::now()).unwrap();
        let caller = authorize(&signer, &bearer(&anonymous), &Needs::default()).unwrap();
        assert_eq!(caller.name(), None);
    }
}

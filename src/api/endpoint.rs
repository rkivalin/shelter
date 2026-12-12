//! The endpoints of the Distribution API and the paths that name them.

use axum::http::{Method, StatusCode};
use percent_encoding::percent_decode_str;

use super::error::{Code, Error};
use crate::name::{Digest, Reference, RepoName, Tag};

/// What a path under `/v2/` names.
#[derive(Debug, PartialEq, Eq)]
pub enum Endpoint {
    /// `/v2/`, which tells a client that this is a registry.
    Base,
    /// `/v2/_catalog`, the list of repositories.
    Catalog,
    /// `/v2/<name>/manifests/<reference>`, a manifest.
    Manifest {
        name: RepoName,
        reference: Reference,
    },
    /// `/v2/<name>/blobs/<digest>`, a blob.
    Blob { name: RepoName, digest: Digest },
    /// `/v2/<name>/blobs/uploads/`, where an upload starts.
    Uploads { name: RepoName },
    /// `/v2/<name>/blobs/uploads/<id>`, an upload session. The id is
    /// whatever the client sent.
    Upload { name: RepoName, id: String },
    /// `/v2/<name>/tags/list`, the tags of a repository.
    Tags { name: RepoName },
    /// `/v2/<name>/referrers/<digest>`, the manifests whose subject is the
    /// one with this digest.
    Referrers { name: RepoName, digest: Digest },
}

impl Endpoint {
    /// Finds the endpoint that the path of a request names. A repository
    /// name may contain the words that end it, such as `library/blobs`, so
    /// the name is everything up to the last of them. It has at most
    /// `max_name_len` characters.
    pub fn parse(path: &str, max_name_len: usize) -> Result<Self, Error> {
        let path = percent_decode_str(path)
            .decode_utf8()
            .map_err(|_| not_found())?;
        let segments: Vec<&str> = match path.strip_prefix("/v2/") {
            Some(rest) => rest.split('/').collect(),
            None if path == "/v2" => vec![""],
            None => return Err(not_found()),
        };
        let repo = |name: &[&str]| {
            let name = RepoName::parse(&name.join("/"))
                .ok_or_else(|| Error::new(Code::NameInvalid, "invalid repository name"))?;
            if name.as_str().len() > max_name_len {
                let message =
                    format!("the repository name is longer than {max_name_len} characters");
                return Err(Error::new(Code::NameInvalid, message));
            }
            Ok(name)
        };
        Ok(match segments.as_slice() {
            [""] => Self::Base,
            ["_catalog"] => Self::Catalog,
            [name @ .., "manifests", reference] => Self::Manifest {
                name: repo(name)?,
                reference: parse_reference(reference)?,
            },
            [name @ .., "blobs", "uploads"] | [name @ .., "blobs", "uploads", ""] => {
                Self::Uploads { name: repo(name)? }
            }
            [name @ .., "blobs", "uploads", id] => Self::Upload {
                name: repo(name)?,
                id: (*id).to_owned(),
            },
            [name @ .., "blobs", digest] => Self::Blob {
                name: repo(name)?,
                digest: parse_digest(digest)?,
            },
            [name @ .., "tags", "list"] => Self::Tags { name: repo(name)? },
            [name @ .., "referrers", digest] => Self::Referrers {
                name: repo(name)?,
                digest: parse_digest(digest)?,
            },
            _ => return Err(not_found()),
        })
    }

    /// The path of the endpoint with the names of its parameters in place
    /// of their values, such as `/v2/{name}/blobs/{digest}`.
    pub fn pattern(&self) -> &'static str {
        match self {
            Self::Base => "/v2/",
            Self::Catalog => "/v2/_catalog",
            Self::Manifest { .. } => "/v2/{name}/manifests/{reference}",
            Self::Blob { .. } => "/v2/{name}/blobs/{digest}",
            Self::Uploads { .. } => "/v2/{name}/blobs/uploads/",
            Self::Upload { .. } => "/v2/{name}/blobs/uploads/{id}",
            Self::Tags { .. } => "/v2/{name}/tags/list",
            Self::Referrers { .. } => "/v2/{name}/referrers/{digest}",
        }
    }

    /// The methods the endpoint takes.
    pub fn methods(&self) -> &'static [Method] {
        match self {
            Self::Base | Self::Catalog | Self::Tags { .. } | Self::Referrers { .. } => {
                &[Method::GET, Method::HEAD]
            }
            Self::Manifest { .. } => &[Method::GET, Method::HEAD, Method::PUT, Method::DELETE],
            Self::Blob { .. } => &[Method::GET, Method::HEAD, Method::DELETE],
            Self::Uploads { .. } => &[Method::POST],
            Self::Upload { .. } => &[
                Method::GET,
                Method::HEAD,
                Method::PATCH,
                Method::PUT,
                Method::DELETE,
            ],
        }
    }
}

/// What a request does in the repository it names, which its token has to
/// allow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Reading manifests, blobs and lists.
    Pull,
    /// Uploading blobs and pushing manifests and tags.
    Push,
    /// Deleting manifests, tags and blobs.
    Delete,
}

impl Action {
    /// The action as a token scope names it, such as `pull`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pull => "pull",
            Self::Push => "push",
            Self::Delete => "delete",
        }
    }
}

impl Endpoint {
    /// The repository that a request with `method` acts on, and what it
    /// does there. `/v2/` and the catalog act on no repository.
    pub fn action(&self, method: &Method) -> Option<(&RepoName, Action)> {
        let action = |name| {
            let action = match *method {
                Method::GET | Method::HEAD => Action::Pull,
                Method::DELETE => Action::Delete,
                _ => Action::Push,
            };
            Some((name, action))
        };
        match self {
            Self::Base | Self::Catalog => None,
            Self::Uploads { name } | Self::Upload { name, .. } => Some((name, Action::Push)),
            Self::Manifest { name, .. }
            | Self::Blob { name, .. }
            | Self::Tags { name }
            | Self::Referrers { name, .. } => action(name),
        }
    }
}

fn not_found() -> Error {
    Error::new(Code::Unsupported, "the registry has no such endpoint")
        .with_status(StatusCode::NOT_FOUND)
}

/// Takes a digest in the spelling shelter stores, or answers
/// `DIGEST_INVALID`.
pub(super) fn parse_digest(digest: &str) -> Result<Digest, Error> {
    Digest::parse(digest).ok_or_else(|| {
        Error::new(
            Code::DigestInvalid,
            "invalid digest: expected sha256 or sha512 with the hash in lower-case hex",
        )
    })
}

fn parse_reference(reference: &str) -> Result<Reference, Error> {
    if reference.contains(':') {
        return parse_digest(reference).map(Reference::Digest);
    }
    Tag::parse(reference)
        .map(Reference::Tag)
        .ok_or_else(|| Error::new(Code::ManifestInvalid, "invalid tag"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIGEST: &str = "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    fn parse(path: &str) -> Result<Endpoint, Error> {
        Endpoint::parse(path, 100)
    }

    fn name(name: &str) -> RepoName {
        RepoName::parse(name).unwrap()
    }

    fn digest() -> Digest {
        Digest::parse(DIGEST).unwrap()
    }

    fn tag(tag: &str) -> Reference {
        Reference::Tag(Tag::parse(tag).unwrap())
    }

    fn failure(path: &str) -> (StatusCode, Code) {
        let error = parse(path).unwrap_err();
        (error.status(), error.code())
    }

    #[test]
    fn finds_the_endpoint_a_path_names() {
        let app = || name("library/app");
        for (path, endpoint) in [
            ("/v2/", Endpoint::Base),
            ("/v2", Endpoint::Base),
            ("/v2/_catalog", Endpoint::Catalog),
            (
                "/v2/library/app/manifests/latest",
                Endpoint::Manifest {
                    name: app(),
                    reference: tag("latest"),
                },
            ),
            (
                &format!("/v2/library/app/manifests/{DIGEST}"),
                Endpoint::Manifest {
                    name: app(),
                    reference: Reference::Digest(digest()),
                },
            ),
            (
                &format!("/v2/library/app/blobs/{DIGEST}"),
                Endpoint::Blob {
                    name: app(),
                    digest: digest(),
                },
            ),
            (
                "/v2/library/app/blobs/uploads/",
                Endpoint::Uploads { name: app() },
            ),
            (
                "/v2/library/app/blobs/uploads",
                Endpoint::Uploads { name: app() },
            ),
            (
                "/v2/library/app/blobs/uploads/0d6d4b6c-71a4-4e25-8d0c-6f3b5a3c1f0e",
                Endpoint::Upload {
                    name: app(),
                    id: "0d6d4b6c-71a4-4e25-8d0c-6f3b5a3c1f0e".to_owned(),
                },
            ),
            ("/v2/library/app/tags/list", Endpoint::Tags { name: app() }),
            (
                &format!("/v2/library/app/referrers/{DIGEST}"),
                Endpoint::Referrers {
                    name: app(),
                    digest: digest(),
                },
            ),
            ("/v2/app/tags/list", Endpoint::Tags { name: name("app") }),
            (
                "/v2/a/b/c/d/tags/list",
                Endpoint::Tags {
                    name: name("a/b/c/d"),
                },
            ),
        ] {
            assert_eq!(parse(path).unwrap(), endpoint, "{path}");
        }
    }

    #[test]
    fn ends_the_name_at_the_last_word_that_can_end_it() {
        for (path, endpoint) in [
            (
                "/v2/a/manifests/b/manifests/latest",
                Endpoint::Manifest {
                    name: name("a/manifests/b"),
                    reference: tag("latest"),
                },
            ),
            (
                "/v2/manifests/manifests/manifests",
                Endpoint::Manifest {
                    name: name("manifests"),
                    reference: tag("manifests"),
                },
            ),
            (
                "/v2/a/tags/list/tags/list",
                Endpoint::Tags {
                    name: name("a/tags/list"),
                },
            ),
            (
                "/v2/a/blobs/uploads/tags/list",
                Endpoint::Tags {
                    name: name("a/blobs/uploads"),
                },
            ),
            (
                "/v2/a/blobs/uploads/blobs/uploads/",
                Endpoint::Uploads {
                    name: name("a/blobs/uploads"),
                },
            ),
            (
                "/v2/a/blobs/uploads/blobs/uploads",
                Endpoint::Uploads {
                    name: name("a/blobs/uploads"),
                },
            ),
            (
                "/v2/a/blobs/blobs/uploads/uploads",
                Endpoint::Upload {
                    name: name("a/blobs"),
                    id: "uploads".to_owned(),
                },
            ),
            (
                "/v2/a/blobs/uploads/manifests/list",
                Endpoint::Manifest {
                    name: name("a/blobs/uploads"),
                    reference: tag("list"),
                },
            ),
            (
                &format!("/v2/a/referrers/b/blobs/{DIGEST}"),
                Endpoint::Blob {
                    name: name("a/referrers/b"),
                    digest: digest(),
                },
            ),
        ] {
            assert_eq!(parse(path).unwrap(), endpoint, "{path}");
        }
    }

    #[test]
    fn decodes_a_percent_encoded_path() {
        let encoded = DIGEST.replace(':', "%3A");
        assert_eq!(
            parse(&format!("/v2/library%2Fapp/blobs/{encoded}")).unwrap(),
            Endpoint::Blob {
                name: name("library/app"),
                digest: digest(),
            }
        );
    }

    #[test]
    fn refuses_a_malformed_name_reference_or_digest() {
        let invalid_name = (StatusCode::BAD_REQUEST, Code::NameInvalid);
        let invalid_digest = (StatusCode::BAD_REQUEST, Code::DigestInvalid);
        let invalid_tag = (StatusCode::BAD_REQUEST, Code::ManifestInvalid);
        for (path, expected) in [
            ("/v2/Library/app/tags/list", invalid_name),
            ("/v2/library//app/tags/list", invalid_name),
            ("/v2//tags/list", invalid_name),
            ("/v2/tags/list", invalid_name),
            ("/v2/_catalog/tags/list", invalid_name),
            ("/v2/library/app%00/tags/list", invalid_name),
            ("/v2/library/app/blobs/latest", invalid_digest),
            ("/v2/library/app/blobs/sha256:e3b0c442", invalid_digest),
            ("/v2/library/app/referrers/sha256:e3b0c442", invalid_digest),
            ("/v2/library/app/manifests/sha256:e3b0c442", invalid_digest),
            ("/v2/library/app/manifests/md5:e3b0c442", invalid_digest),
            ("/v2/library/app/manifests/-latest", invalid_tag),
            ("/v2/library/app/manifests/", invalid_tag),
            ("/v2/library/app/manifests/a%20b", invalid_tag),
        ] {
            assert_eq!(failure(path), expected, "{path}");
        }
    }

    #[test]
    fn refuses_a_name_longer_than_the_limit() {
        let longest = "a".repeat(100);
        assert_eq!(
            parse(&format!("/v2/{longest}/tags/list")).unwrap(),
            Endpoint::Tags {
                name: name(&longest)
            }
        );
        assert_eq!(
            failure(&format!("/v2/{longest}a/tags/list")),
            (StatusCode::BAD_REQUEST, Code::NameInvalid)
        );
    }

    #[test]
    fn has_no_endpoint_for_another_path() {
        for path in [
            "/v2/library/app",
            "/v2/library/app/",
            "/v2/library/app/tags",
            "/v2/library/app/tags/list/",
            "/v2/library/app/tags/latest",
            "/v2/library/app/manifests",
            "/v2/_catalog/",
            "/v2/_oci/ext/discover",
            "/v2/library/app/blobs/uploads/id/more",
            "/v2/library/app/tags/%ff",
            "/v1/search",
        ] {
            assert_eq!(
                failure(path),
                (StatusCode::NOT_FOUND, Code::Unsupported),
                "{path}"
            );
        }
    }

    #[test]
    fn names_the_action_of_a_request() {
        let app = name("library/app");
        for (method, path, action) in [
            (
                Method::GET,
                "/v2/library/app/manifests/latest",
                Action::Pull,
            ),
            (
                Method::HEAD,
                "/v2/library/app/manifests/latest",
                Action::Pull,
            ),
            (
                Method::PUT,
                "/v2/library/app/manifests/latest",
                Action::Push,
            ),
            (
                Method::DELETE,
                "/v2/library/app/manifests/latest",
                Action::Delete,
            ),
            (
                Method::GET,
                &format!("/v2/library/app/blobs/{DIGEST}"),
                Action::Pull,
            ),
            (
                Method::HEAD,
                &format!("/v2/library/app/blobs/{DIGEST}"),
                Action::Pull,
            ),
            (
                Method::DELETE,
                &format!("/v2/library/app/blobs/{DIGEST}"),
                Action::Delete,
            ),
            (Method::POST, "/v2/library/app/blobs/uploads/", Action::Push),
            (
                Method::GET,
                "/v2/library/app/blobs/uploads/id",
                Action::Push,
            ),
            (
                Method::HEAD,
                "/v2/library/app/blobs/uploads/id",
                Action::Push,
            ),
            (
                Method::PATCH,
                "/v2/library/app/blobs/uploads/id",
                Action::Push,
            ),
            (
                Method::PUT,
                "/v2/library/app/blobs/uploads/id",
                Action::Push,
            ),
            (
                Method::DELETE,
                "/v2/library/app/blobs/uploads/id",
                Action::Push,
            ),
            (Method::GET, "/v2/library/app/tags/list", Action::Pull),
            (
                Method::GET,
                &format!("/v2/library/app/referrers/{DIGEST}"),
                Action::Pull,
            ),
        ] {
            let endpoint = parse(path).unwrap();
            assert_eq!(
                endpoint.action(&method),
                Some((&app, action)),
                "{method} {path}"
            );
        }
        assert_eq!(parse("/v2/").unwrap().action(&Method::GET), None);
        assert_eq!(parse("/v2/_catalog").unwrap().action(&Method::GET), None);
    }

    #[test]
    fn takes_head_wherever_it_takes_get() {
        let endpoints = [
            parse("/v2/").unwrap(),
            parse("/v2/_catalog").unwrap(),
            parse("/v2/library/app/manifests/latest").unwrap(),
            parse(&format!("/v2/library/app/blobs/{DIGEST}")).unwrap(),
            parse("/v2/library/app/blobs/uploads/").unwrap(),
            parse("/v2/library/app/blobs/uploads/id").unwrap(),
            parse("/v2/library/app/tags/list").unwrap(),
            parse(&format!("/v2/library/app/referrers/{DIGEST}")).unwrap(),
        ];
        for endpoint in endpoints {
            let methods = endpoint.methods();
            assert_eq!(
                methods.contains(&Method::GET),
                methods.contains(&Method::HEAD),
                "{endpoint:?}"
            );
        }
    }
}

//! The lists that a client reads in pages: the tags of a repository and
//! the repositories of the registry.

use axum::Json;
use axum::extract::Request;
use axum::http::header::LINK;
use axum::http::{HeaderName, HeaderValue};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use url::form_urlencoded;

use super::{Caller, Code, Error};
use crate::name::{RepoName, Tag};
use crate::server::AppState;

/// The most entries that a page has, which is also how many it has when the
/// request names no number. A list of that many tags of the greatest length
/// has about 1.3 MB.
const MAX_ENTRIES: usize = 10_000;

#[derive(Serialize)]
struct Tags<'a> {
    name: &'a str,
    tags: Vec<String>,
}

#[derive(Serialize)]
struct Catalog {
    repositories: Vec<String>,
}

/// `GET /v2/<name>/tags/list` lists the tags of the repository in the order
/// of their bytes, as `{"name": "<name>", "tags": [...]}`.
///
/// With `n`, the list has at most that many tags, and with `last`, it
/// starts after that tag, which needn't be one of the repository. A list
/// never has more than 10 000 tags. When it ends before the tags do, a
/// `Link` header with `rel="next"` names the request for the tags that
/// follow.
///
/// The error is `NAME_UNKNOWN` for a repository that doesn't exist: one
/// that nothing was pushed to, or that garbage collection has removed.
pub async fn tags(state: &AppState, name: &RepoName, request: Request) -> Result<Response, Error> {
    let page = Page::parse(request.uri().query())?;
    let last = page.last.as_deref();
    if last.is_some_and(|last| Tag::parse(last).is_none()) {
        return Err(Error::new(Code::ManifestInvalid, "`last` is not a tag"));
    }
    let repo_id = sqlx::query_scalar!("SELECT id FROM repos WHERE name = $1", name.as_str())
        .fetch_optional(state.db.pool())
        .await?
        .ok_or_else(|| Error::new(Code::NameUnknown, "the registry has no such repository"))?;
    let mut tags = sqlx::query_scalar!(
        "SELECT name FROM tags WHERE repo_id = $1 AND name > $2 ORDER BY name LIMIT $3",
        repo_id,
        page.after(),
        page.limit()
    )
    .fetch_all(state.db.pool())
    .await?;

    let path = format!("/v2/{}/tags/list", name.as_str());
    let next = page.cut(&mut tags, &path)?;
    let name = name.as_str();
    Ok((next, Json(Tags { name, tags })).into_response())
}

/// `GET /v2/_catalog` lists the repositories of the registry that the
/// caller may pull from, in the order of their bytes, as
/// `{"repositories": [...]}`. It takes `n` and `last` and links to the
/// next page as the list of tags does.
///
/// A caller may pull from the repositories of a public namespace, and from
/// those of a namespace where it has a grant. A global admin may pull from
/// every repository. A principal that is disabled has no grants here.
pub async fn catalog(
    state: &AppState,
    caller: &Caller,
    request: Request,
) -> Result<Response, Error> {
    let page = Page::parse(request.uri().query())?;
    let last = page.last.as_deref();
    if last.is_some_and(|last| RepoName::parse(last).is_none()) {
        let message = "`last` is not a repository name";
        return Err(Error::new(Code::NameInvalid, message));
    }
    let mut repositories = sqlx::query_scalar!(
        r#"WITH caller AS (
               SELECT id, admin FROM principals WHERE name = $3 AND NOT disabled
           )
           SELECT repos.name
           FROM repos JOIN namespaces ON namespaces.id = repos.namespace_id
           WHERE repos.name > $1
             AND (namespaces.visibility = 'public'
                  OR EXISTS (SELECT FROM caller WHERE caller.admin)
                  OR EXISTS (
                      SELECT FROM grants JOIN caller ON caller.id = grants.principal_id
                      WHERE grants.namespace_id = namespaces.id
                        AND grants.perms && ARRAY['pull', 'push', 'admin']
                  ))
           ORDER BY repos.name
           LIMIT $2"#,
        page.after(),
        page.limit(),
        caller.name()
    )
    .fetch_all(state.db.pool())
    .await?;

    let next = page.cut(&mut repositories, "/v2/_catalog")?;
    Ok((next, Json(Catalog { repositories })).into_response())
}

/// The part of a list that a request asks for.
#[derive(Debug, PartialEq, Eq)]
struct Page {
    /// How many entries the request asks for, if it says: at most
    /// [`MAX_ENTRIES`].
    n: Option<usize>,
    /// The entry that the page starts after, if not at the start of the
    /// list.
    last: Option<String>,
}

impl Page {
    /// Reads `n` and `last` from the query of a request. Either may be
    /// missing or empty. The error is `PAGINATION_NUMBER_INVALID` for an
    /// `n` that isn't a number.
    fn parse(query: Option<&str>) -> Result<Self, Error> {
        let n = match param(query, "n") {
            Some(n) if n.bytes().all(|byte| byte.is_ascii_digit()) => {
                Some(n.parse().map_or(MAX_ENTRIES, |n: usize| n.min(MAX_ENTRIES)))
            }
            Some(_) => {
                return Err(Error::new(
                    Code::PaginationNumberInvalid,
                    "`n` is not a number of entries",
                ));
            }
            None => None,
        };
        let last = param(query, "last");
        Ok(Self { n, last })
    }

    /// The most entries the page has.
    fn size(&self) -> usize {
        self.n.unwrap_or(MAX_ENTRIES)
    }

    /// What the entries of the page are greater than.
    fn after(&self) -> &str {
        self.last.as_deref().unwrap_or_default()
    }

    /// How many entries to read for the page: one more than it has, which
    /// tells whether the list goes on after it.
    fn limit(&self) -> i64 {
        self.size() as i64 + 1
    }

    /// Cuts `entries`, read up to [`Self::limit`], down to the page.
    /// Returns the header that links to the next page of the list at `path`
    /// if there is one. A page of no entries has no next page.
    fn cut(
        &self,
        entries: &mut Vec<String>,
        path: &str,
    ) -> Result<Option<[(HeaderName, HeaderValue); 1]>, Error> {
        let more = entries.len() > self.size();
        entries.truncate(self.size());
        let Some(last) = entries.last().filter(|_| more) else {
            return Ok(None);
        };
        let n = self.n.map(|n| n.to_string());
        let mut query = Vec::new();
        if let Some(n) = &n {
            query.push(("n", n.as_str()));
        }
        query.push(("last", last.as_str()));
        Ok(Some([(LINK, next_link(path, &query)?)]))
    }
}

/// The first value that `query` has for `name`, unless it is empty.
pub(super) fn param(query: Option<&str>, name: &str) -> Option<String> {
    form_urlencoded::parse(query?.as_bytes())
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
        .filter(|value| !value.is_empty())
}

/// The value of a `Link` header that names `path` with the parameters
/// `query` as the request for the next page of a list.
pub(super) fn next_link(path: &str, query: &[(&str, &str)]) -> Result<HeaderValue, Error> {
    let query = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(query)
        .finish();
    Ok(HeaderValue::from_str(&format!(
        "<{path}?{query}>; rel=\"next\""
    ))?)
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;

    use super::*;

    fn page(n: Option<usize>, last: Option<&str>) -> Page {
        let last = last.map(str::to_owned);
        Page { n, last }
    }

    fn entries(names: &[&str]) -> Vec<String> {
        names.iter().map(|&name| name.to_owned()).collect()
    }

    #[test]
    fn reads_the_page_that_a_request_asks_for() {
        for (query, expected) in [
            (None, page(None, None)),
            (Some(""), page(None, None)),
            (Some("n=&last="), page(None, None)),
            (Some("other=1"), page(None, None)),
            (Some("n=0"), page(Some(0), None)),
            (Some("n=50"), page(Some(50), None)),
            (Some("n=0050"), page(Some(50), None)),
            (Some("n=10000"), page(Some(10_000), None)),
            (Some("n=10001"), page(Some(10_000), None)),
            (
                Some("n=340282366920938463463374607431768211456"),
                page(Some(10_000), None),
            ),
            (Some("last=v1.0"), page(None, Some("v1.0"))),
            (Some("last=v1.0&n=2"), page(Some(2), Some("v1.0"))),
            (Some("n=2&n=3&last=a&last=b"), page(Some(2), Some("a"))),
            (Some("last=library%2Fapp"), page(None, Some("library/app"))),
            (Some("last=a+b%00"), page(None, Some("a b\0"))),
        ] {
            assert_eq!(Page::parse(query).unwrap(), expected, "{query:?}");
        }
    }

    #[test]
    fn refuses_a_number_of_entries_that_is_not_one() {
        for query in ["n=-1", "n=+1", "n=1.5", "n=ten", "n=0x10", "n=1+", "n=%201"] {
            let error = Page::parse(Some(query)).unwrap_err();
            assert_eq!(
                (error.status(), error.code()),
                (StatusCode::BAD_REQUEST, Code::PaginationNumberInvalid),
                "{query}"
            );
        }
    }

    #[test]
    fn reads_one_entry_more_than_a_page_has() {
        assert_eq!(page(None, None).limit(), 10_001);
        assert_eq!(page(Some(0), None).limit(), 1);
        assert_eq!(page(Some(2), None).limit(), 3);
        assert_eq!(page(None, None).after(), "");
        assert_eq!(page(None, Some("v1")).after(), "v1");
    }

    #[test]
    fn links_to_the_next_page_when_the_list_goes_on() {
        let link = |page: Page, names: &[&str]| {
            let mut entries = entries(names);
            let next = page.cut(&mut entries, "/v2/library/app/tags/list").unwrap();
            let next = next.map(|[(name, value)]| {
                assert_eq!(name, LINK);
                value.to_str().unwrap().to_owned()
            });
            (entries, next)
        };

        assert_eq!(
            link(page(Some(2), None), &["a", "b", "c"]),
            (
                entries(&["a", "b"]),
                Some("</v2/library/app/tags/list?n=2&last=b>; rel=\"next\"".to_owned())
            )
        );
        assert_eq!(
            link(page(Some(2), Some("a")), &["b", "c"]),
            (entries(&["b", "c"]), None)
        );
        assert_eq!(link(page(Some(2), None), &[]), (entries(&[]), None));
        assert_eq!(link(page(Some(0), None), &["a"]), (entries(&[]), None));
        assert_eq!(link(page(None, None), &["a"]), (entries(&["a"]), None));

        let many: Vec<String> = (0..=MAX_ENTRIES).map(|n| format!("t{n:05}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        let (entries, next) = link(page(None, None), &many);
        assert_eq!(entries.len(), MAX_ENTRIES);
        assert_eq!(
            next.unwrap(),
            "</v2/library/app/tags/list?last=t09999>; rel=\"next\""
        );
    }

    #[test]
    fn spells_a_link_so_that_its_parameters_come_back_as_they_were() {
        let link = next_link("/v2/_catalog", &[("n", "2"), ("last", "library/app")]).unwrap();
        assert_eq!(link, "</v2/_catalog?n=2&last=library%2Fapp>; rel=\"next\"");

        let kind = "application/vnd.example+json; a=\"b\"&c>d";
        let link = next_link("/v2/app/referrers/x", &[("artifactType", kind)]).unwrap();
        let link = link.to_str().unwrap();
        let query = link
            .strip_prefix("</v2/app/referrers/x?")
            .and_then(|link| link.strip_suffix(">; rel=\"next\""))
            .unwrap();
        assert!(!query.contains(['<', '>', '"', ' ', ';']), "{query}");
        assert_eq!(param(Some(query), "artifactType").unwrap(), kind);
    }
}

//! Lists that come in pages.
//!
//! A page has at most [`PAGE_SIZE`] entries, as many as `limit` says. A
//! page that the list goes on after has `next`, which `after` takes to ask
//! for the page that follows.

use url::form_urlencoded;

use super::Error;

/// The most entries a page of a list has, and how many it has when the
/// request doesn't say.
pub const PAGE_SIZE: usize = 100;

/// The parameters of a request for a list. Each list reads those it
/// takes.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Params {
    /// Where the page starts: the `next` of the page before it.
    pub after: Option<String>,
    /// The most entries the page has.
    pub limit: usize,
    /// The id of the namespace that the list is about.
    pub namespace: Option<String>,
    /// The name of the repository that the list is about.
    pub repository: Option<String>,
    /// A part of the name of what the list has, or of the repository that
    /// it is about: see [`name_part`].
    pub search: Option<String>,
    /// The order of the list.
    pub sort: Option<String>,
    /// The kind of entries that the list has.
    pub r#type: Option<String>,
}

impl Params {
    /// Reads the parameters of `query`. A parameter that is there twice
    /// counts the first time, and an empty one not at all.
    pub fn parse(query: Option<&str>) -> Result<Self, Error> {
        let mut params = Self::default();
        let mut limit = None;
        for (key, value) in form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
            let slot = match &*key {
                "after" => &mut params.after,
                "limit" => &mut limit,
                "namespace" => &mut params.namespace,
                "repository" => &mut params.repository,
                "search" => &mut params.search,
                "sort" => &mut params.sort,
                "type" => &mut params.r#type,
                _ => continue,
            };
            if slot.is_none() && !value.is_empty() {
                *slot = Some(value.into_owned());
            }
        }
        params.limit = match limit {
            None => PAGE_SIZE,
            Some(limit) => limit
                .parse()
                .ok()
                .filter(|limit| (1..=PAGE_SIZE).contains(limit))
                .ok_or_else(|| Error::invalid("`limit` is a number from 1 to 100"))?,
        };
        Ok(params)
    }
}

/// The text to look for in the names of repositories for `search`: in lower
/// case, as every name is. Nothing when no name can have it in it.
pub fn name_part(search: &str) -> Option<String> {
    let part = search.to_ascii_lowercase();
    let possible = part
        .bytes()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"._/-".contains(&byte));
    possible.then_some(part)
}

/// Cuts `entries`, read up to one more than `limit`, down to a page.
/// Returns what `next` says, as `position` spells it from the last entry
/// of the page, when the list goes on.
pub fn cut<T>(
    entries: &mut Vec<T>,
    limit: usize,
    position: impl Fn(&T) -> String,
) -> Option<String> {
    let more = entries.len() > limit;
    entries.truncate(limit);
    entries.last().filter(|_| more).map(position)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_parameters_of_a_list() {
        let params =
            |query: Option<&str>| Params::parse(query).map_err(|error| error.status().as_u16());
        assert_eq!(
            params(None),
            Ok(Params {
                limit: 100,
                ..Params::default()
            })
        );
        assert_eq!(
            params(Some(
                "after=a%2Fb&limit=5&search=App&sort=name&namespace=7&repository=a%2Fb&type=pushes&other=1"
            )),
            Ok(Params {
                after: Some("a/b".to_owned()),
                limit: 5,
                namespace: Some("7".to_owned()),
                repository: Some("a/b".to_owned()),
                search: Some("App".to_owned()),
                sort: Some("name".to_owned()),
                r#type: Some("pushes".to_owned()),
            })
        );
        assert_eq!(
            params(Some("after=&after=b&search=&limit=")),
            Ok(Params {
                after: Some("b".to_owned()),
                limit: 100,
                ..Params::default()
            })
        );
        assert_eq!(params(Some("limit=100")).unwrap().limit, 100);
        for limit in ["0", "101", "-1", "ten", "1.5", "99999999999999999999999"] {
            assert_eq!(params(Some(&format!("limit={limit}"))), Err(400), "{limit}");
        }
    }

    #[test]
    fn searches_for_what_a_name_can_have() {
        for (search, part) in [
            ("", Some("")),
            ("App", Some("app")),
            ("a_b-c.d/0", Some("a_b-c.d/0")),
            ("/", Some("/")),
            ("app*", None),
            ("a b", None),
            ("a\0", None),
            ("é", None),
            ("É", None),
        ] {
            assert_eq!(name_part(search).as_deref(), part, "{search:?}");
        }
    }

    #[test]
    fn cuts_a_list_down_to_a_page() {
        let mut entries = vec![1, 2, 3];
        assert_eq!(
            cut(&mut entries, 2, |n| n.to_string()),
            Some("2".to_owned())
        );
        assert_eq!(entries, [1, 2]);
        let mut entries = vec![1, 2];
        assert_eq!(cut(&mut entries, 2, |n| n.to_string()), None);
        assert_eq!(entries, [1, 2]);
    }
}

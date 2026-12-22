//! Namespaces: the prefixes that repository names are grouped by.
//!
//! A repository belongs to the namespace with the longest prefix that
//! takes its name, and its row names that namespace. A change of the
//! namespaces moves the repositories whose namespace it changes. So that a
//! repository created at that moment isn't missed, both take an advisory
//! lock until their transaction ends: [`create`] and [`delete`] alone,
//! [`create_repo`] together with others of its kind.

use std::collections::HashMap;

use sqlx::{PgExecutor, Postgres, Transaction};

use crate::name::RepoName;

const LOCK: i64 = i64::from_be_bytes(*b"\0shelter");

/// The prefix of a namespace, which says what repository names it takes:
/// every name that starts with it when it ends in `/`, as `team/` does,
/// every name there is when it is empty, the root namespace, and otherwise
/// the one name that it is, such as `tools`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prefix(String);

impl Prefix {
    /// Takes the empty prefix, or a repository name with or without a `/`
    /// after it.
    pub fn parse(prefix: &str) -> Option<Self> {
        let name = prefix.strip_suffix('/').unwrap_or(prefix);
        let valid = prefix.is_empty() || RepoName::parse(name).is_some();
        valid.then(|| Self(prefix.to_owned()))
    }

    /// The prefix as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Every prefix that takes repository `name`, shortest first. The
    /// namespace of the name is the one with the longest of them that the
    /// registry has.
    pub fn matching(name: &RepoName) -> Vec<String> {
        let name = name.as_str();
        let whole = [name.len()].into_iter();
        let ends = directory_ends(name).chain(whole);
        ends.map(|end| name[..end].to_owned()).collect()
    }

    /// Whether the prefix takes one name and not all that start with it.
    fn is_name(&self) -> bool {
        !(self.0.is_empty() || self.0.ends_with('/'))
    }
}

/// Every prefix other than `prefix` that takes all the names it takes,
/// shortest first.
fn outer_prefixes(prefix: &str) -> impl Iterator<Item = &str> {
    let ends = directory_ends(prefix).filter(|&end| end < prefix.len());
    ends.map(|end| &prefix[..end])
}

/// Where the prefixes of `text` end that are empty or end in `/`.
fn directory_ends(text: &str) -> impl Iterator<Item = usize> {
    let slashes = text.match_indices('/').map(|(at, _)| at + 1);
    [0].into_iter().chain(slashes)
}

/// Who may pull from a namespace without a grant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Visibility {
    /// Nobody.
    Private,
    /// Everyone, clients without credentials included.
    Public,
}

impl Visibility {
    /// Takes a visibility as the `namespaces` table has it.
    pub fn parse(visibility: &str) -> Option<Self> {
        match visibility {
            "private" => Some(Self::Private),
            "public" => Some(Self::Public),
            _ => None,
        }
    }

    /// The visibility as the `namespaces` table has it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Private => "private",
            Self::Public => "public",
        }
    }
}

/// Creates the namespace of `prefix` and returns its id, or nothing when
/// the registry has that namespace already. The repositories that the
/// prefix takes from a namespace with a shorter one move into it.
///
/// Until `tx` ends, no other namespace changes and no repository is
/// created.
pub async fn create(
    tx: &mut Transaction<'_, Postgres>,
    prefix: &Prefix,
    visibility: Visibility,
) -> sqlx::Result<Option<i64>> {
    sqlx::query!("SELECT pg_advisory_xact_lock($1)", LOCK)
        .execute(&mut **tx)
        .await?;
    let id = sqlx::query_scalar!(
        "INSERT INTO namespaces (prefix, visibility) VALUES ($1, $2)
         ON CONFLICT (prefix) DO NOTHING
         RETURNING id",
        prefix.as_str(),
        visibility.as_str()
    )
    .fetch_optional(&mut **tx)
    .await?;
    let Some(id) = id else {
        return Ok(None);
    };
    sqlx::query!(
        "UPDATE repos SET namespace_id = $1
         FROM namespaces AS former
         WHERE former.id = repos.namespace_id
           AND length(former.prefix) < length($2)
           AND (repos.name = $2 OR ($3 AND starts_with(repos.name, $2)))",
        id,
        prefix.as_str(),
        !prefix.is_name()
    )
    .execute(&mut **tx)
    .await?;
    Ok(Some(id))
}

/// The namespace that takes the repositories of another when that one is
/// deleted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outer {
    /// The id of the namespace.
    pub id: i64,
    /// The prefix of the namespace.
    pub prefix: String,
}

/// The namespace that [`delete`] moves the repositories to, for each of
/// `prefixes`, the prefixes of namespaces: the one with the longest prefix
/// among those that take all the names of the other. A prefix that the
/// registry has none for isn't in the map.
pub async fn outer(
    db: impl PgExecutor<'_>,
    prefixes: &[&str],
) -> sqlx::Result<HashMap<String, Outer>> {
    let candidates = prefixes
        .iter()
        .flat_map(|prefix| outer_prefixes(prefix).map(move |outer| (*prefix, outer)));
    let (prefixes, candidates): (Vec<&str>, Vec<&str>) = candidates.unzip();
    let found = sqlx::query!(
        r#"SELECT DISTINCT ON (candidates.prefix)
                  candidates.prefix AS "inside!", namespaces.id, namespaces.prefix
           FROM UNNEST($1::text[], $2::text[]) AS candidates (prefix, candidate)
           JOIN namespaces ON namespaces.prefix = candidates.candidate
           ORDER BY candidates.prefix, length(namespaces.prefix) DESC"#,
        &prefixes as &[&str],
        &candidates as &[&str]
    )
    .fetch_all(db)
    .await?;
    let found = found.into_iter().map(|row| {
        let outer = Outer {
            id: row.id,
            prefix: row.prefix,
        };
        (row.inside, outer)
    });
    Ok(found.collect())
}

/// Why a namespace wasn't deleted.
#[derive(Debug)]
pub enum DeleteError {
    /// The registry has no such namespace.
    Unknown,
    /// The namespace has repositories that no other namespace takes.
    HasRepositories,
    /// The database failed.
    Database(sqlx::Error),
}

impl From<sqlx::Error> for DeleteError {
    fn from(err: sqlx::Error) -> Self {
        Self::Database(err)
    }
}

/// Deletes namespace `id` with its grants and returns the prefix it had.
/// Its repositories move to the namespace that takes them next, which
/// [`outer`] names. Where there is none, nothing changes and the error is
/// [`DeleteError::HasRepositories`].
///
/// Until `tx` ends, no other namespace changes and no repository is
/// created.
pub async fn delete(tx: &mut Transaction<'_, Postgres>, id: i64) -> Result<Prefix, DeleteError> {
    sqlx::query!("SELECT pg_advisory_xact_lock($1)", LOCK)
        .execute(&mut **tx)
        .await?;
    let prefix = sqlx::query_scalar!("SELECT prefix FROM namespaces WHERE id = $1", id)
        .fetch_optional(&mut **tx)
        .await?
        .map(Prefix)
        .ok_or(DeleteError::Unknown)?;
    let next = outer(&mut **tx, &[prefix.as_str()]).await?;
    match next.get(prefix.as_str()) {
        Some(next) => {
            sqlx::query!(
                "UPDATE repos SET namespace_id = $2 WHERE namespace_id = $1",
                id,
                next.id
            )
            .execute(&mut **tx)
            .await?;
        }
        None => {
            let used = sqlx::query_scalar!(
                r#"SELECT EXISTS (SELECT FROM repos WHERE namespace_id = $1) AS "used!""#,
                id
            )
            .fetch_one(&mut **tx)
            .await?;
            if used {
                return Err(DeleteError::HasRepositories);
            }
        }
    }
    sqlx::query!("DELETE FROM namespaces WHERE id = $1", id)
        .execute(&mut **tx)
        .await?;
    Ok(prefix)
}

/// Creates repository `name` in its namespace, unless the registry has the
/// repository already. Returns whether a namespace takes the name: without
/// one there is no repository.
///
/// No namespace changes until `tx` ends.
pub async fn create_repo(
    tx: &mut Transaction<'_, Postgres>,
    name: &RepoName,
) -> sqlx::Result<bool> {
    sqlx::query!("SELECT pg_advisory_xact_lock_shared($1)", LOCK)
        .execute(&mut **tx)
        .await?;
    sqlx::query_scalar!(
        r#"WITH namespace AS (
               SELECT id FROM namespaces WHERE prefix = ANY($2)
               ORDER BY length(prefix) DESC
               LIMIT 1
           ), created AS (
               INSERT INTO repos (name, namespace_id)
               SELECT $1, id FROM namespace
               ON CONFLICT (name) DO NOTHING
           )
           SELECT EXISTS (SELECT FROM namespace) AS "found!""#,
        name.as_str(),
        &Prefix::matching(name)
    )
    .fetch_one(&mut **tx)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_a_prefix_that_is_empty_or_a_name_with_or_without_a_slash() {
        for prefix in ["", "team/", "team", "a/b/", "a/b", "a.b-c_d__e/f0/"] {
            assert_eq!(Prefix::parse(prefix).unwrap().as_str(), prefix);
        }
        for prefix in [
            "/", "team//", "/team", "Team/", "a//b", "team/*", " ", "a b/",
        ] {
            assert_eq!(Prefix::parse(prefix), None, "{prefix}");
        }
    }

    #[test]
    fn lists_the_prefixes_that_take_a_name() {
        let matching = |name: &str| Prefix::matching(&RepoName::parse(name).unwrap());
        assert_eq!(matching("app"), ["", "app"]);
        assert_eq!(matching("team/app"), ["", "team/", "team/app"]);
        assert_eq!(matching("a/b/c"), ["", "a/", "a/b/", "a/b/c"]);
    }

    #[test]
    fn lists_the_prefixes_that_take_what_a_prefix_takes() {
        let outer = |prefix: &'static str| outer_prefixes(prefix).collect::<Vec<_>>();
        assert_eq!(outer(""), [""; 0]);
        assert_eq!(outer("app"), [""]);
        assert_eq!(outer("team/"), [""]);
        assert_eq!(outer("team/app"), ["", "team/"]);
        assert_eq!(outer("a/b/"), ["", "a/"]);
        assert_eq!(outer("a/b/c"), ["", "a/", "a/b/"]);
    }

    #[test]
    fn tells_a_name_from_a_prefix_of_names() {
        let is_name = |prefix: &str| Prefix::parse(prefix).unwrap().is_name();
        assert!(is_name("tools"));
        assert!(is_name("team/tools"));
        assert!(!is_name("team/"));
        assert!(!is_name(""));
    }

    #[test]
    fn names_the_visibilities() {
        for (name, visibility) in [
            ("private", Visibility::Private),
            ("public", Visibility::Public),
        ] {
            assert_eq!(Visibility::parse(name), Some(visibility));
            assert_eq!(visibility.as_str(), name);
        }
        assert_eq!(Visibility::parse("internal"), None);
    }
}

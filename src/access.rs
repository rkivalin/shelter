//! Who may do what: principals, the permissions that grants give them in
//! a namespace, and what follows from them for a repository.

pub mod bearer;
pub mod credentials;
pub mod limits;
pub mod managed;
pub mod namespaces;
pub mod oidc;
pub mod sessions;
pub mod tokens;
pub mod users;

use std::fmt;

use sqlx::PgExecutor;

use self::namespaces::{Prefix, Visibility};
use crate::name::RepoName;

/// Whoever a request comes from, once its credentials are checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Principal {
    /// The id of the principal's row.
    pub id: i64,
    /// The name the principal logs in with.
    pub name: String,
    /// Whether the principal is a global admin, with every permission in
    /// every namespace.
    pub admin: bool,
}

/// The most characters the name of a principal has.
pub const MAX_PRINCIPAL_NAME_LEN: usize = 255;

/// Whether `name` can be the name of a principal: it isn't empty or longer
/// than [`MAX_PRINCIPAL_NAME_LEN`], doesn't begin or end with a space, and
/// has no control character and no colon, which would end the name in
/// Basic credentials.
pub fn is_principal_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= MAX_PRINCIPAL_NAME_LEN
        && name.trim() == name
        && !name.chars().any(|c| c == ':' || c.is_control())
}

/// One thing that a grant allows in a namespace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Permission {
    /// Reading manifests, blobs and lists.
    Pull,
    /// Pushing blobs, manifests and tags, and creating and describing
    /// repositories.
    Push,
    /// Deleting manifests, tags and blobs.
    Delete,
    /// Everything, and changing the namespace itself.
    Admin,
}

impl Permission {
    /// Every permission.
    pub const ALL: [Self; 4] = [Self::Pull, Self::Push, Self::Delete, Self::Admin];

    /// Takes the name of a permission as a grant has it.
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|permission| permission.as_str() == name)
    }

    /// The name of the permission as a grant has it, such as `pull`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pull => "pull",
            Self::Push => "push",
            Self::Delete => "delete",
            Self::Admin => "admin",
        }
    }

    fn bit(self) -> u8 {
        1 << self as u8
    }
}

/// A set of permissions, complete with what they include: `push` brings
/// `pull`, and `admin` brings all the others.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Permissions(u8);

impl Permissions {
    /// No permission at all.
    pub const NONE: Self = Self(0);

    /// Every permission.
    pub const ALL: Self = Self(0b1111);

    /// The set with `permission` and what it includes added.
    pub fn with(self, permission: Permission) -> Self {
        let included = match permission {
            Permission::Pull | Permission::Delete => Self::NONE,
            Permission::Push => Self::NONE.with(Permission::Pull),
            Permission::Admin => Self::ALL,
        };
        Self(self.0 | permission.bit() | included.0)
    }

    /// Whether `permission` is in the set.
    pub fn has(self, permission: Permission) -> bool {
        self.0 & permission.bit() != 0
    }

    /// The set that the `perms` of a grant spell. A name that is no
    /// permission adds nothing.
    pub fn from_names<'a>(names: impl IntoIterator<Item = &'a str>) -> Self {
        names.into_iter().filter_map(Permission::parse).collect()
    }

    /// The names of every permission in the set.
    pub fn names(self) -> Vec<&'static str> {
        let held = Permission::ALL.into_iter().filter(|&each| self.has(each));
        held.map(Permission::as_str).collect()
    }

    /// The names of the fewest permissions that give the set, which is
    /// what a grant holds: `admin` alone for every permission, and `push`
    /// for `pull` and `push`.
    pub fn fewest(self) -> Vec<&'static str> {
        let held = || {
            Permission::ALL
                .into_iter()
                .filter(move |&each| self.has(each))
        };
        let given_by_another = |permission| {
            let others: Self = held().filter(|&each| each != permission).collect();
            others.has(permission)
        };
        let fewest = held().filter(|&each| !given_by_another(each));
        fewest.map(Permission::as_str).collect()
    }
}

impl FromIterator<Permission> for Permissions {
    fn from_iter<T: IntoIterator<Item = Permission>>(permissions: T) -> Self {
        permissions.into_iter().fold(Self::NONE, Self::with)
    }
}

impl fmt::Debug for Permissions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set().entries(self.names()).finish()
    }
}

/// The principal named `name`, unless it is disabled.
pub async fn principal(db: impl PgExecutor<'_>, name: &str) -> sqlx::Result<Option<Principal>> {
    sqlx::query_as!(
        Principal,
        "SELECT id, name, admin FROM principals WHERE name = $1 AND NOT disabled",
        name
    )
    .fetch_optional(db)
    .await
}

/// What `principal`, or an anonymous client without one, may do in
/// repository `repo`, whether the registry has that repository or not.
///
/// The namespace of the name decides: a global admin gets everything in
/// it, anyone else what a grant gives them there, and everyone may pull
/// when it is public. A name that no namespace takes allows nothing, to a
/// global admin too.
pub async fn permissions(
    db: impl PgExecutor<'_>,
    principal: Option<&Principal>,
    repo: &RepoName,
) -> sqlx::Result<Permissions> {
    let namespace = sqlx::query!(
        r#"SELECT namespaces.visibility, grants.perms AS "perms?"
           FROM namespaces
           LEFT JOIN grants ON grants.namespace_id = namespaces.id AND grants.principal_id = $2
           WHERE namespaces.prefix = ANY($1)
           ORDER BY length(namespaces.prefix) DESC
           LIMIT 1"#,
        &Prefix::matching(repo),
        principal.map(|principal| principal.id)
    )
    .fetch_optional(db)
    .await?;
    let Some(namespace) = namespace else {
        return Ok(Permissions::NONE);
    };
    if principal.is_some_and(|principal| principal.admin) {
        return Ok(Permissions::ALL);
    }
    let granted = namespace.perms.unwrap_or_default();
    let granted = Permissions::from_names(granted.iter().map(String::as_str));
    Ok(match Visibility::parse(&namespace.visibility) {
        Some(Visibility::Public) => granted.with(Permission::Pull),
        _ => granted,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_permissions() {
        for (name, permission) in [
            ("pull", Permission::Pull),
            ("push", Permission::Push),
            ("delete", Permission::Delete),
            ("admin", Permission::Admin),
        ] {
            assert_eq!(Permission::parse(name), Some(permission));
            assert_eq!(permission.as_str(), name);
        }
        for name in ["", "Pull", "pull ", "read", "*"] {
            assert_eq!(Permission::parse(name), None, "{name}");
        }
    }

    #[test]
    fn tells_what_can_be_the_name_of_a_principal() {
        let longest = "a".repeat(MAX_PRINCIPAL_NAME_LEN);
        for name in ["ci", "deploy@example.com", "build bot", "é", &longest] {
            assert!(is_principal_name(name), "{name}");
        }
        let too_long = format!("{longest}a");
        for name in ["", " ci", "ci ", "c:i", "ci\n", "c\ti", &too_long] {
            assert!(!is_principal_name(name), "{name}");
        }
    }

    #[test]
    fn completes_a_set_with_what_its_permissions_include() {
        let names = |permissions: &[Permission]| {
            let permissions: Permissions = permissions.iter().copied().collect();
            permissions.names()
        };
        assert_eq!(names(&[]), [""; 0]);
        assert_eq!(names(&[Permission::Pull]), ["pull"]);
        assert_eq!(names(&[Permission::Push]), ["pull", "push"]);
        assert_eq!(names(&[Permission::Delete]), ["delete"]);
        assert_eq!(
            names(&[Permission::Delete, Permission::Push]),
            ["pull", "push", "delete"]
        );
        assert_eq!(
            names(&[Permission::Admin]),
            ["pull", "push", "delete", "admin"]
        );
        assert_eq!(Permissions::default(), Permissions::NONE);
        assert_eq!(Permissions::NONE.with(Permission::Admin), Permissions::ALL);
    }

    #[test]
    fn reads_a_set_from_the_names_in_a_grant() {
        let read = |names: &[&str]| Permissions::from_names(names.iter().copied());
        assert_eq!(read(&[]), Permissions::NONE);
        assert_eq!(read(&["push"]).names(), ["pull", "push"]);
        assert_eq!(
            read(&["delete", "pull", "pull"]).names(),
            ["pull", "delete"]
        );
        assert_eq!(read(&["admin"]), Permissions::ALL);
        assert_eq!(read(&["owner", "pull"]).names(), ["pull"]);
        assert!(read(&["push"]).has(Permission::Pull));
        assert!(!read(&["push"]).has(Permission::Delete));
        assert_eq!(format!("{:?}", read(&["push"])), r#"{"pull", "push"}"#);
    }

    #[test]
    fn names_the_fewest_permissions_that_give_a_set() {
        let fewest = |names: &[&str]| Permissions::from_names(names.iter().copied()).fewest();
        assert_eq!(fewest(&[]), [""; 0]);
        assert_eq!(fewest(&["pull"]), ["pull"]);
        assert_eq!(fewest(&["push"]), ["push"]);
        assert_eq!(fewest(&["pull", "push"]), ["push"]);
        assert_eq!(fewest(&["delete"]), ["delete"]);
        assert_eq!(fewest(&["delete", "pull"]), ["pull", "delete"]);
        assert_eq!(fewest(&["delete", "push", "pull"]), ["push", "delete"]);
        assert_eq!(fewest(&["pull", "admin"]), ["admin"]);
        assert_eq!(fewest(&["pull", "push", "delete", "admin"]), ["admin"]);
        for names in [&["pull"][..], &["push", "delete"], &["admin"]] {
            let set = Permissions::from_names(names.iter().copied());
            assert_eq!(Permissions::from_names(set.fewest()), set, "{names:?}");
        }
    }
}

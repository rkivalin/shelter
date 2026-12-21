//! Managed principals: robots whose names, password hashes and admin flags
//! come from a file of the operator's.
//!
//! The file is TOML, with an entry for each robot:
//!
//! ```toml
//! [[robot]]
//! name = "ci"
//! password_hash = "$argon2id$v=19$m=19456,t=2,p=1$…"
//! admin = true                                        # optional
//! ```
//!
//! A hash is argon2id in the PHC string format or bcrypt (`$2a$`, `$2b$`
//! or `$2y$`), as an htpasswd file has it. The robots are kept in the
//! `principals` table as managed principals, and their hashes only in
//! memory.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use argon2::{ARGON2ID_IDENT, Argon2, Params, PasswordHash, PasswordVerifier};
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use sqlx::PgPool;
use tokio::sync::Notify;
use tokio::task;
use tracing::{error, info, warn};

use super::{Principal, is_principal_name};
use crate::db::{self, Db};

/// How long a password that matched its hash is taken without hashing it
/// again.
pub const REMEMBERED: Duration = Duration::from_secs(5 * 60);

/// The managed principals of the registry, as the file last read had them.
pub struct Principals {
    db: Db,
    path: Option<PathBuf>,
    robots: RwLock<Arc<HashMap<String, Arc<Robot>>>>,
    reloading: tokio::sync::Mutex<()>,
    behind: Notify,
}

impl Principals {
    /// Reads the file at `path`, or takes an empty list without one, and
    /// makes the managed principals of the database match it.
    pub async fn load(db: Db, path: Option<&Path>) -> Result<Self> {
        let principals = Self {
            db,
            path: path.map(Path::to_owned),
            robots: RwLock::default(),
            reloading: tokio::sync::Mutex::new(()),
            behind: Notify::new(),
        };
        principals.reload().await?;
        Ok(principals)
    }

    /// Reads the file again and makes the database match it. A file that
    /// can't be read or doesn't fit the database changes nothing, and the
    /// robots of the last good file stay. Returns how many robots the file
    /// has.
    ///
    /// A read-only database can't be made to match. The passwords of the
    /// file count from then on all the same, for the managed principals
    /// that the database has, and [`follow`](Self::follow) makes it match
    /// once it takes writes.
    pub async fn reload(&self) -> Result<usize> {
        let _reloading = self.reloading.lock().await;
        let robots = match &self.path {
            Some(path) => read(path)?,
            None => HashMap::new(),
        };
        let names: Vec<String> = robots.keys().cloned().collect();
        let admins: Vec<bool> = names.iter().map(|name| robots[name].admin).collect();
        match sync(self.db.pool(), &names, &admins).await {
            Ok(()) => {}
            Err(err) if db::refused_write(&err) => {
                if !in_step(self.db.pool(), &names, &admins).await? {
                    warn!(
                        "the database is read-only: its managed principals stay as they \
                         are until it takes writes"
                    );
                    self.behind.notify_one();
                }
            }
            Err(err) => return Err(err),
        }
        let count = robots.len();
        *self.robots.write().unwrap() = Arc::new(robots);
        Ok(count)
    }

    /// Makes the database match the file whenever a read-only database
    /// kept [`reload`](Self::reload) from it, once the database takes
    /// writes: it looks every `recheck`. Runs for as long as it is polled.
    pub async fn follow(&self, recheck: Duration) {
        loop {
            self.behind.notified().await;
            db::writable(&self.db, "managed principals", recheck).await;
            match self.reload().await {
                Ok(robots) => info!(robots, "brought the managed principals up to date"),
                Err(err) => error!(
                    cause = format!("{err:#}"),
                    "couldn't bring the managed principals up to date"
                ),
            }
        }
    }

    /// How many robots the file has.
    pub fn len(&self) -> usize {
        self.robots.read().unwrap().len()
    }

    /// Whether the file has no robot, or there is no file.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The managed principal named `name`, if `password` is its password
    /// and the principal isn't disabled.
    pub async fn principal(&self, name: &str, password: &str) -> Result<Option<Principal>> {
        let robots = Arc::clone(&self.robots.read().unwrap());
        let Some(robot) = robots.get(name) else {
            return Ok(None);
        };
        let robot = Arc::clone(robot);
        let password = password.to_owned();
        let verified = task::spawn_blocking(move || robot.verify(&password, Instant::now()))
            .await
            .context("checking a password")?;
        if !verified {
            return Ok(None);
        }
        let principal = sqlx::query_as!(
            Principal,
            "SELECT id, name, admin FROM principals
             WHERE name = $1 AND managed AND NOT disabled",
            name
        )
        .fetch_optional(self.db.pool())
        .await?;
        Ok(principal)
    }
}

/// A robot of the file.
struct Robot {
    hash: Hash,
    admin: bool,
    remembered: Mutex<Option<Remembered>>,
}

/// A password that matched its hash, and until when it is taken again
/// without hashing it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Remembered {
    sha256: [u8; 32],
    until: Instant,
}

impl Robot {
    /// Whether `password` matches the robot's hash. The SHA-256 of a
    /// password that does is remembered for [`REMEMBERED`] from `now`,
    /// and the same password is taken without hashing it again until then.
    fn verify(&self, password: &str, now: Instant) -> bool {
        let sha256: [u8; 32] = Sha256::digest(password).into();
        let remembered = *self.remembered.lock().unwrap();
        if remembered.is_some_and(|known| known.sha256 == sha256 && now < known.until) {
            return true;
        }
        let verified = self.hash.verify(password);
        if verified {
            *self.remembered.lock().unwrap() = Some(Remembered {
                sha256,
                until: now + REMEMBERED,
            });
        }
        verified
    }
}

/// A password hash of a kind the file may have.
#[derive(Clone)]
enum Hash {
    Argon2id(String),
    Bcrypt(String),
}

impl Hash {
    fn parse(text: &str) -> Result<Self> {
        if text.starts_with("$argon2") {
            let hash = PasswordHash::new(text).context("the argon2 hash is malformed")?;
            ensure!(
                hash.algorithm == ARGON2ID_IDENT,
                "the hash is {}, not argon2id",
                hash.algorithm
            );
            Params::try_from(&hash).context("the argon2 parameters are invalid")?;
            ensure!(
                hash.salt.is_some() && hash.hash.is_some(),
                "the argon2 hash has no salt or no output"
            );
            return Ok(Self::Argon2id(text.to_owned()));
        }
        if ["$2a$", "$2b$", "$2y$"]
            .iter()
            .any(|prefix| text.starts_with(prefix))
        {
            let parts =
                bcrypt::HashParts::from_str(text).context("the bcrypt hash is malformed")?;
            ensure!(
                (4..=31).contains(&parts.get_cost()),
                "the bcrypt cost is not from 4 to 31"
            );
            return Ok(Self::Bcrypt(text.to_owned()));
        }
        bail!("expected an argon2id or a bcrypt hash")
    }

    fn verify(&self, password: &str) -> bool {
        match self {
            Self::Argon2id(hash) => PasswordHash::new(hash).is_ok_and(|hash| {
                Argon2::default()
                    .verify_password(password.as_bytes(), &hash)
                    .is_ok()
            }),
            Self::Bcrypt(hash) => bcrypt::verify(password, hash).unwrap_or(false),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    robot: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    name: String,
    password_hash: String,
    #[serde(default)]
    admin: bool,
}

/// Checks that the file at `path` can be read and holds managed principals.
/// Whether the registry has a principal of the same name outside the file
/// shows only when [`Principals::load`] reads it.
pub fn check(path: &Path) -> Result<()> {
    read(path).map(drop)
}

fn read(path: &Path) -> Result<HashMap<String, Arc<Robot>>> {
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    parse(&text).with_context(|| format!("parsing {}", path.display()))
}

fn parse(text: &str) -> Result<HashMap<String, Arc<Robot>>> {
    let file: File = toml::from_str(text)?;
    let mut robots = HashMap::new();
    for entry in file.robot {
        let name = entry.name;
        ensure!(
            is_principal_name(&name),
            "{name:?} is not a name: it is empty or too long, has a colon or a control \
             character, or begins or ends with a space"
        );
        let hash = Hash::parse(&entry.password_hash).with_context(|| format!("robot {name:?}"))?;
        let robot = Arc::new(Robot {
            hash,
            admin: entry.admin,
            remembered: Mutex::default(),
        });
        ensure!(
            robots.insert(name.clone(), robot).is_none(),
            "robot {name:?} is in the file twice"
        );
    }
    Ok(robots)
}

/// Makes the managed principals of the database the robots named `names`,
/// in one transaction: `admins` has the admin flag of each. A robot that
/// is gone from the file stays, disabled, and its sessions end. A name
/// that a principal outside the file has already is an error.
async fn sync(db: &PgPool, names: &[String], admins: &[bool]) -> Result<()> {
    let mut tx = db.begin().await?;
    let upserted = sqlx::query_scalar!(
        "INSERT INTO principals (kind, name, admin, managed)
         SELECT 'robot', name, admin, true FROM unnest($1::text[], $2::bool[]) AS t (name, admin)
         ON CONFLICT (name) DO UPDATE SET admin = excluded.admin, disabled = false
         WHERE principals.managed
         RETURNING name",
        names,
        admins
    )
    .fetch_all(&mut *tx)
    .await?;
    if upserted.len() < names.len() {
        let upserted: HashSet<&str> = upserted.iter().map(String::as_str).collect();
        let mut taken: Vec<&str> = names
            .iter()
            .map(String::as_str)
            .filter(|name| !upserted.contains(name))
            .collect();
        taken.sort_unstable();
        bail!(
            "the registry has a principal named {} that the file doesn't manage",
            taken.join(", ")
        );
    }
    sqlx::query!(
        "WITH gone AS (
             UPDATE principals SET disabled = true
             WHERE managed AND NOT disabled AND name <> ALL($1)
             RETURNING id
         )
         DELETE FROM sessions USING gone WHERE sessions.principal_id = gone.id",
        names
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Whether the managed principals of the database are what [`sync`] would
/// make them.
async fn in_step(db: &PgPool, names: &[String], admins: &[bool]) -> sqlx::Result<bool> {
    sqlx::query_scalar!(
        r#"SELECT NOT EXISTS (
                      SELECT FROM unnest($1::text[], $2::bool[]) AS robot (name, admin)
                      LEFT JOIN principals ON principals.name = robot.name
                      WHERE principals.id IS NULL
                         OR NOT principals.managed
                         OR principals.disabled
                         OR principals.admin <> robot.admin
                  )
                  AND NOT EXISTS (
                      SELECT FROM principals
                      WHERE managed AND NOT disabled AND name <> ALL($1)
                  ) AS "in_step!""#,
        names,
        admins
    )
    .fetch_one(db)
    .await
}

#[cfg(test)]
mod tests {
    use argon2::{Algorithm, PasswordHasher, Version};

    use super::*;

    fn argon2(algorithm: Algorithm, password: &str) -> String {
        let params = Params::new(256, 1, 1, None).unwrap();
        let argon2 = Argon2::new(algorithm, Version::V0x13, params);
        argon2
            .hash_password_with_salt(password.as_bytes(), b"0123456789abcdef")
            .unwrap()
            .to_string()
    }

    fn bcrypt(password: &str) -> String {
        bcrypt::hash_with_salt(password, 4, *b"0123456789abcdef")
            .unwrap()
            .format_for_version(bcrypt::Version::TwoY)
    }

    fn file(entries: &[(&str, &str)]) -> String {
        entries
            .iter()
            .map(|(name, hash)| format!("[[robot]]\nname = {name:?}\npassword_hash = {hash:?}\n"))
            .collect()
    }

    #[test]
    fn checks_argon2id_and_bcrypt_hashes() {
        for hash in [argon2(Algorithm::Argon2id, "secret"), bcrypt("secret")] {
            let hash = Hash::parse(&hash).unwrap();
            assert!(hash.verify("secret"));
            assert!(!hash.verify("Secret"));
            assert!(!hash.verify(""));
        }
    }

    #[test]
    fn takes_an_htpasswd_hash_of_each_bcrypt_version() {
        let hash = bcrypt("secret");
        for version in ["2a", "2b", "2y"] {
            let hash = Hash::parse(&hash.replacen("2y", version, 1)).unwrap();
            assert!(hash.verify("secret"), "{version}");
        }
    }

    #[test]
    fn refuses_a_hash_it_does_not_take() {
        let argon2id = argon2(Algorithm::Argon2id, "secret");
        for hash in [
            "",
            "secret",
            "{SHA}5en6G6MezRroT3XKqkdPOmY/BfQ=",
            "$apr1$abcdefgh$0123456789abcdefghijkl",
            &argon2(Algorithm::Argon2i, "secret"),
            &argon2(Algorithm::Argon2d, "secret"),
            &argon2id[..argon2id.rfind('$').unwrap()],
            &argon2id.replace("m=256", "m=1"),
            &bcrypt("secret").replacen("2y", "2x", 1),
            &bcrypt("secret").replacen("$04$", "$03$", 1),
            &bcrypt("secret")[..59],
        ] {
            assert!(Hash::parse(hash).is_err(), "{hash}");
        }
    }

    #[test]
    fn reads_the_robots_of_a_file() {
        let text = format!(
            "{}admin = true\n{}",
            file(&[("ci", &bcrypt("one"))]),
            file(&[("deploy@example.com", &argon2(Algorithm::Argon2id, "two"))]),
        );
        let robots = parse(&text).unwrap();
        assert_eq!(robots.len(), 2);
        assert!(robots["ci"].admin && robots["ci"].hash.verify("one"));
        let deploy = &robots["deploy@example.com"];
        assert!(!deploy.admin && deploy.hash.verify("two"));
        assert!(parse("").unwrap().is_empty());
    }

    #[test]
    fn refuses_a_malformed_file() {
        let hash = bcrypt("secret");
        for text in [
            file(&[("ci", &hash), ("ci", &hash)]),
            file(&[("", &hash)]),
            file(&[("c:i", &hash)]),
            file(&[(" ci", &hash)]),
            file(&[("ci\n", &hash)]),
            file(&[("ci", "secret")]),
            format!("{}passwrod_hash = \"\"\n", file(&[("ci", &hash)])),
            "[[robot]]\nname = \"ci\"\n".to_owned(),
            "[[robots]]\n".to_owned(),
        ] {
            assert!(parse(&text).is_err(), "{text}");
        }
    }

    #[test]
    fn does_not_quote_a_hash_it_refuses() {
        let hash = bcrypt("secret").replacen("2y", "2x", 1);
        let error = format!("{:#}", parse(&file(&[("ci", &hash)])).err().unwrap());
        assert!(!error.contains(&hash[7..]), "{error}");
    }

    #[test]
    fn remembers_a_password_that_matched_for_a_while() {
        let mut robot = Robot {
            hash: Hash::parse(&bcrypt("secret")).unwrap(),
            admin: false,
            remembered: Mutex::default(),
        };
        let start = Instant::now();
        assert!(!robot.verify("wrong", start));
        assert!(robot.remembered.lock().unwrap().is_none());

        assert!(robot.verify("secret", start));
        let remembered = Remembered {
            sha256: Sha256::digest("secret").into(),
            until: start + REMEMBERED,
        };
        assert_eq!(*robot.remembered.lock().unwrap(), Some(remembered));

        assert!(!robot.verify("wrong", start));
        robot.remembered.lock().unwrap().as_mut().unwrap().until = start + Duration::from_secs(1);
        robot.hash = Hash::Bcrypt(bcrypt("other"));
        assert!(robot.verify("secret", start));
        assert!(!robot.verify("secret", start + Duration::from_secs(1)));
    }
}

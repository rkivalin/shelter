//! Retention: the rules of a namespace about what its repositories keep,
//! and the job that deletes the rest.
//!
//! [`Rules`] are what an admin of a namespace sets, and a [`Policy`] is
//! what they say, ready to be applied. A pass, [`expire`], goes through
//! the repositories of every namespace that has rules. In each it deletes
//! the tags that no rule keeps, and then the manifests that have been
//! without a tag for too long. The blobs that this leaves unused are for
//! [garbage collection](crate::gc) to find.
//!
//! A pass never deletes what a push in flight counts on. A tag goes only
//! as the rules found it: one that was pushed again since stays. A
//! manifest is locked first, passing over those that a push holds, and
//! then looked at again. And nothing is deleted by rules that are no
//! longer the rules of the repository's namespace.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use chrono::{DateTime, Utc};
use regex::bytes::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::types::Json;
use sqlx::{PgConnection, PgExecutor, PgPool};
use tokio::task::spawn_blocking;
use tokio::time::sleep;
use tracing::{info, warn};

use crate::config::parse_duration;
use crate::db::{self, Db};
use crate::events::Kind;
use crate::gc::Batch;
use crate::metrics::Metrics;

/// How often a server applies the retention rules.
pub const INTERVAL: Duration = Duration::from_secs(60 * 60);

/// The most tags or manifests that a step deletes in one statement, and
/// the most repositories that [`repos`] lists at a time.
pub const BATCH: usize = 1000;

/// The most rules that keep tags in a namespace.
pub const MAX_RULES: usize = 100;

/// The most bytes that the pattern of a rule has.
pub const MAX_PATTERN_LEN: usize = 1000;

/// The most memory that a compiled pattern takes. The time it takes to
/// match a tag grows with it.
const MAX_PATTERN_SIZE: usize = 100_000;

/// The retention rules of a namespace, as the API exchanges them and the
/// database stores them. Rules without a member keep everything.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rules {
    /// The rules that keep tags. A tag that none of them keeps is
    /// deleted. Without the member no tag is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep: Option<Vec<Keep>>,
    /// The age at which a manifest that no tag names is deleted, as in
    /// `"24h"`. Without the member no manifest is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delete_untagged_after: Option<String>,
}

/// A rule that keeps the tags of a repository that match its pattern and
/// meet every condition it sets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Keep {
    /// A regular expression that matches anywhere in a tag.
    pub pattern: String,
    /// How many of the matching tags the rule keeps: those that were
    /// pushed last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub most_recent: Option<u32>,
    /// The age up to which the rule keeps a tag, as in `"180d"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub younger_than: Option<String>,
}

impl Rules {
    /// Whether the rules keep everything, as a namespace without rules
    /// does.
    pub fn is_empty(&self) -> bool {
        self.keep.is_none() && self.delete_untagged_after.is_none()
    }

    /// What the rules say, if they are valid. The error says what is
    /// wrong with them, for whoever wrote them. Of more than [`MAX_RULES`]
    /// rules, it looks at the first [`MAX_RULES`].
    pub fn policy(&self) -> Result<Policy, Invalid> {
        let mut problems = Vec::new();
        let keep = self.keep.as_deref().map(|rules| {
            let count = match rules.len() {
                0 => Err("keep has no rule, which keeps no tag at all: \
                          leave it out to keep every tag"
                    .to_owned()),
                1..=MAX_RULES => Ok(()),
                _ => Err(format!("keep has more than {MAX_RULES} rules")),
            };
            valid(count, None, Field::Keep, &mut problems);
            let numbered = rules.iter().zip(1..).take(MAX_RULES);
            numbered
                .filter_map(|(rule, number)| Rule::compile(rule, number, &mut problems))
                .collect()
        });
        let field = Field::DeleteUntaggedAfter;
        let untagged_after = age(
            "delete_untagged_after",
            self.delete_untagged_after.as_deref(),
        );
        let untagged_after = valid(untagged_after, None, field, &mut problems).flatten();
        match problems.is_empty() {
            true => Ok(Policy {
                keep,
                untagged_after,
            }),
            false => Err(Invalid(problems)),
        }
    }
}

/// A member of a set of [`Rules`] or of a [`Keep`] in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Field {
    /// [`Rules::keep`], for what is wrong with the list and not with a rule
    /// in it.
    Keep,
    /// [`Keep::pattern`].
    Pattern,
    /// [`Keep::most_recent`].
    MostRecent,
    /// [`Keep::younger_than`].
    YoungerThan,
    /// [`Rules::delete_untagged_after`].
    DeleteUntaggedAfter,
}

/// What is wrong with a field of a set of [`Rules`]. As text, it has the
/// number of the rule before the message: `rule 3: younger_than: …`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Problem {
    /// The number of the rule in [`Rules::keep`] that has the field, from 1
    /// on. Nothing for a field that isn't in a rule.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule: Option<usize>,
    /// The field.
    pub field: Field,
    /// What is wrong with it, for whoever wrote the rules.
    pub message: String,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(rule) = self.rule {
            write!(f, "rule {rule}: ")?;
        }
        f.write_str(&self.message)
    }
}

/// Why a set of [`Rules`] isn't valid: a [`Problem`] for each field that is
/// wrong, one or more, in the order of the rules and of the fields in a
/// rule. As text, it is the first of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invalid(Vec<Problem>);

impl Invalid {
    /// The problems.
    pub fn into_problems(self) -> Vec<Problem> {
        self.0
    }
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.first().map_or(Ok(()), |problem| problem.fmt(f))
    }
}

/// The value that `checked` has for `field`. Without one, the field is
/// added to `problems`.
fn valid<T>(
    checked: Result<T, String>,
    rule: Option<usize>,
    field: Field,
    problems: &mut Vec<Problem>,
) -> Option<T> {
    let problem = |message| Problem {
        rule,
        field,
        message,
    };
    checked
        .map_err(|message| problems.push(problem(message)))
        .ok()
}

/// The duration that the member `name` spells, if the rules have it.
fn age(name: &str, spelled: Option<&str>) -> Result<Option<Duration>, String> {
    let age = spelled.map(parse_duration).transpose();
    age.map_err(|expected| format!("{name}: {expected}"))
}

/// What a set of [`Rules`] says, ready to be applied.
#[derive(Clone, Debug)]
pub struct Policy {
    keep: Option<Vec<Rule>>,
    untagged_after: Option<Duration>,
}

#[derive(Clone, Debug)]
struct Rule {
    pattern: Regex,
    most_recent: Option<u32>,
    younger_than: Option<Duration>,
}

impl Rule {
    /// Reads `rule`, which is rule `number` of its set, and adds what is
    /// wrong with it to `problems`.
    fn compile(rule: &Keep, number: usize, problems: &mut Vec<Problem>) -> Option<Self> {
        let most_recent = match rule.most_recent {
            Some(0) => Err("most_recent is 1 or more".to_owned()),
            most_recent => Ok(most_recent),
        };
        let younger_than = age("younger_than", rule.younger_than.as_deref());

        let number = Some(number);
        let pattern = valid(pattern(&rule.pattern), number, Field::Pattern, problems);
        let most_recent = valid(most_recent, number, Field::MostRecent, problems);
        let younger_than = valid(younger_than, number, Field::YoungerThan, problems);
        Some(Self {
            pattern: pattern?,
            most_recent: most_recent?,
            younger_than: younger_than?,
        })
    }
}

/// Compiles the pattern of a rule.
fn pattern(pattern: &str) -> Result<Regex, String> {
    if pattern.len() > MAX_PATTERN_LEN {
        return Err(format!(
            "the pattern is longer than {MAX_PATTERN_LEN} bytes"
        ));
    }
    // A tag is ASCII, so the classes of a pattern can be: they make
    // for a much smaller program than those of Unicode.
    RegexBuilder::new(pattern)
        .unicode(false)
        .size_limit(MAX_PATTERN_SIZE)
        .build()
        .map_err(|err| match err {
            regex::Error::CompiledTooBig(_) => {
                "the pattern is too large once it is compiled".to_owned()
            }
            err => format!("the pattern is not a regular expression: {err}"),
        })
}

/// A tag of a repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tagged {
    /// The tag.
    pub name: String,
    /// The digest of the manifest that the tag names.
    pub manifest: String,
    /// When the tag was last pushed.
    pub pushed_at: DateTime<Utc>,
}

impl Policy {
    /// Those of `tags`, the tags of one repository, that no rule keeps
    /// at the time `now`, in the order of their names.
    pub fn expired(&self, mut tags: Vec<Tagged>, now: DateTime<Utc>) -> Vec<Tagged> {
        let Some(rules) = &self.keep else {
            return Vec::new();
        };
        tags.sort_unstable_by(|a, b| {
            let latest_first = b.pushed_at.cmp(&a.pushed_at);
            latest_first.then_with(|| a.name.cmp(&b.name))
        });
        let mut kept = vec![false; tags.len()];
        for rule in rules {
            let matching = tags
                .iter()
                .zip(&mut kept)
                .filter(|(tag, _)| rule.pattern.is_match(tag.name.as_bytes()));
            for ((tag, kept), place) in matching.zip(1u64..) {
                let age = (now - tag.pushed_at).to_std().unwrap_or_default();
                let recent = rule.most_recent.is_none_or(|most| place <= u64::from(most));
                let young = rule.younger_than.is_none_or(|limit| age < limit);
                if !(recent && young) {
                    break;
                }
                *kept = true;
            }
        }
        let expired = tags.into_iter().zip(kept).filter(|(_, kept)| !kept);
        let mut expired: Vec<Tagged> = expired.map(|(tag, _)| tag).collect();
        expired.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        expired
    }

    /// The tags of repository `repo_id` that no rule keeps as things
    /// are, in the order of their names.
    pub async fn expired_tags(&self, db: &PgPool, repo_id: i64) -> Result<Vec<Tagged>> {
        if self.keep.is_none() {
            return Ok(Vec::new());
        }
        let rows = sqlx::query!(
            r#"SELECT name, manifest, pushed_at, now() AS "now!" FROM tags WHERE repo_id = $1"#,
            repo_id
        )
        .fetch_all(db)
        .await?;
        let Some(now) = rows.first().map(|row| row.now) else {
            return Ok(Vec::new());
        };
        let tags = rows.into_iter().map(|row| Tagged {
            name: row.name,
            manifest: row.manifest,
            pushed_at: row.pushed_at,
        });
        let tags = tags.collect();
        let policy = self.clone();
        // A pattern can be slow on purpose, and a repository can have
        // many tags.
        Ok(spawn_blocking(move || policy.expired(tags, now)).await?)
    }
}

/// A repository that retention rules apply to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repo {
    /// The id of the repository.
    pub id: i64,
    /// The name of the repository.
    pub name: String,
}

/// The repositories of namespace `namespace_id` in the order of their
/// names, up to [`BATCH`] of them that come after the name `after`.
pub async fn repos(
    db: impl PgExecutor<'_>,
    namespace_id: i64,
    after: Option<&str>,
) -> sqlx::Result<Vec<Repo>> {
    sqlx::query_as!(
        Repo,
        "SELECT id, name FROM repos
         WHERE namespace_id = $1 AND name > $2
         ORDER BY name
         LIMIT $3",
        namespace_id,
        after.unwrap_or_default(),
        BATCH as i64
    )
    .fetch_all(db)
    .await
}

/// The rules of namespace `namespace_id` as they are stored, or nothing
/// for a namespace without rules.
pub async fn stored(db: impl PgExecutor<'_>, namespace_id: i64) -> sqlx::Result<Option<Value>> {
    sqlx::query_scalar!(
        "SELECT rules FROM retention WHERE namespace_id = $1",
        namespace_id
    )
    .fetch_optional(db)
    .await
}

/// Makes `rules`, which have to be valid, the rules of namespace
/// `namespace_id`, and leaves the namespace without rules when they are
/// empty. Returns whether that changed anything.
pub async fn set(db: impl PgExecutor<'_>, namespace_id: i64, rules: &Rules) -> sqlx::Result<bool> {
    let changed = if rules.is_empty() {
        sqlx::query!(
            "DELETE FROM retention WHERE namespace_id = $1",
            namespace_id
        )
        .execute(db)
        .await?
    } else {
        sqlx::query!(
            "INSERT INTO retention (namespace_id, rules) VALUES ($1, $2)
             ON CONFLICT (namespace_id) DO UPDATE SET rules = EXCLUDED.rules
             WHERE retention.rules <> EXCLUDED.rules",
            namespace_id,
            Json(rules) as _
        )
        .execute(db)
        .await?
    };
    Ok(changed.rows_affected() > 0)
}

/// The rules that a namespace had when they were read, to apply to its
/// repositories for as long as they stay its rules.
#[derive(Clone, Debug)]
pub struct Retention {
    namespace_id: i64,
    prefix: String,
    rules: Value,
    policy: Policy,
}

impl Retention {
    /// Reads the rules of namespace `namespace_id`, if it has any. Rules
    /// that this version of the registry doesn't understand are an
    /// error.
    pub async fn of(db: impl PgExecutor<'_>, namespace_id: i64) -> Result<Option<Self>> {
        let found = sqlx::query!(
            "SELECT namespaces.prefix, retention.rules
             FROM retention JOIN namespaces ON namespaces.id = retention.namespace_id
             WHERE retention.namespace_id = $1",
            namespace_id
        )
        .fetch_optional(db)
        .await?;
        let Some(found) = found else {
            return Ok(None);
        };
        let rules: Rules = serde_json::from_value(found.rules.clone())
            .with_context(|| format!("reading the retention rules of \"{}\"", found.prefix))?;
        let policy = rules.policy().map_err(|problem| {
            anyhow!(
                "the retention rules of \"{}\" are invalid: {problem}",
                found.prefix
            )
        })?;
        Ok(Some(Self {
            namespace_id,
            prefix: found.prefix,
            rules: found.rules,
            policy,
        }))
    }

    /// What the rules say.
    pub fn policy(&self) -> &Policy {
        &self.policy
    }

    /// What an event says about a deletion that these rules made.
    fn detail(&self) -> Value {
        json!({"by": "retention", "namespace": self.prefix})
    }

    /// Deletes `tags` of `repo`, tags that [`Policy::expired_tags`] has
    /// found there, and appends an event for each. Returns how many it
    /// deleted.
    ///
    /// A tag that was pushed since it was found stays. Nothing is deleted
    /// if the rules are no longer the rules of the repository's
    /// namespace.
    pub async fn delete_tags(
        &self,
        db: impl PgExecutor<'_>,
        repo: &Repo,
        tags: &[Tagged],
    ) -> sqlx::Result<u64> {
        let names: Vec<&str> = tags.iter().map(|tag| tag.name.as_str()).collect();
        let pushed: Vec<DateTime<Utc>> = tags.iter().map(|tag| tag.pushed_at).collect();
        let deleted = sqlx::query!(
            "WITH removed AS (
                 DELETE FROM tags
                 USING UNNEST($2::text[], $3::timestamptz[]) AS expired (name, pushed_at)
                 WHERE tags.repo_id = $1
                   AND tags.name = expired.name
                   AND tags.pushed_at = expired.pushed_at
                   AND EXISTS (
                       SELECT FROM repos
                       JOIN retention ON retention.namespace_id = repos.namespace_id
                       WHERE repos.id = $1
                         AND retention.namespace_id = $4
                         AND retention.rules = $5
                   )
                 RETURNING tags.name, tags.manifest
             )
             INSERT INTO events (kind, repo, tag, digest, detail)
             SELECT $6, $7, name, manifest, $8 FROM removed",
            repo.id,
            &names as &[&str],
            &pushed,
            self.namespace_id,
            self.rules,
            Kind::TagDelete.as_str(),
            repo.name,
            self.detail()
        )
        .execute(db)
        .await?;
        Ok(deleted.rows_affected())
    }

    /// Deletes manifests of `repo` that are as old as the rules say and
    /// that nothing keeps: no tag names them, no index lists them, and
    /// they refer to no subject that the repository has. It takes a
    /// batch of them that starts after the digest `after`, and appends
    /// an event for each.
    ///
    /// What a deleted manifest kept, an index its children and a subject
    /// its referrers, is found by the next call that looks at it.
    ///
    /// The manifests are locked until the transaction ends. A push that
    /// names one of them waits and then finds it gone, and a manifest
    /// that such a push holds already is passed over. Nothing is deleted
    /// if the rules are no longer the rules of the repository's
    /// namespace.
    pub async fn delete_manifests(
        &self,
        tx: &mut PgConnection,
        repo: &Repo,
        after: Option<&str>,
    ) -> sqlx::Result<Batch<String>> {
        let Some(age) = self.policy.untagged_after else {
            return Ok(Batch {
                removed: 0,
                last: None,
            });
        };
        let locked = sqlx::query_scalar!(
            "SELECT digest FROM manifests
             WHERE repo_id = $1
               AND digest > $2
               AND pushed_at <= now() - make_interval(secs => $3)
               AND NOT EXISTS (
                   SELECT FROM tags
                   WHERE tags.repo_id = manifests.repo_id AND tags.manifest = manifests.digest
               )
               AND NOT EXISTS (
                   SELECT FROM manifest_children AS listed
                   WHERE listed.repo_id = manifests.repo_id AND listed.child = manifests.digest
               )
               AND NOT EXISTS (
                   SELECT FROM manifests AS subject
                   WHERE subject.repo_id = manifests.repo_id
                     AND subject.digest = manifests.subject
               )
             ORDER BY digest
             LIMIT $4
             FOR UPDATE OF manifests SKIP LOCKED",
            repo.id,
            after.unwrap_or_default(),
            age.as_secs_f64(),
            BATCH as i64
        )
        .fetch_all(&mut *tx)
        .await?;
        let deleted = sqlx::query!(
            "WITH removed AS (
                 DELETE FROM manifests
                 WHERE repo_id = $1
                   AND digest = ANY($2)
                   AND pushed_at <= now() - make_interval(secs => $3)
                   AND NOT EXISTS (
                       SELECT FROM tags
                       WHERE tags.repo_id = manifests.repo_id
                         AND tags.manifest = manifests.digest
                   )
                   AND NOT EXISTS (
                       SELECT FROM manifest_children AS listed
                       WHERE listed.repo_id = manifests.repo_id
                         AND listed.child = manifests.digest
                   )
                   AND NOT EXISTS (
                       SELECT FROM manifests AS subject
                       WHERE subject.repo_id = manifests.repo_id
                         AND subject.digest = manifests.subject
                   )
                   AND EXISTS (
                       SELECT FROM repos
                       JOIN retention ON retention.namespace_id = repos.namespace_id
                       WHERE repos.id = $1
                         AND retention.namespace_id = $4
                         AND retention.rules = $5
                   )
                 RETURNING digest
             )
             INSERT INTO events (kind, repo, digest, detail)
             SELECT $6, $7, digest, $8 FROM removed",
            repo.id,
            &locked,
            age.as_secs_f64(),
            self.namespace_id,
            self.rules,
            Kind::ManifestDelete.as_str(),
            repo.name,
            self.detail()
        )
        .execute(&mut *tx)
        .await?;
        let full = locked.len() == BATCH;
        Ok(Batch {
            removed: deleted.rows_affected(),
            last: locked.into_iter().next_back().filter(|_| full),
        })
    }

    /// Applies the rules to `repo` and adds what it deletes to `expired`.
    async fn apply(&self, db: &PgPool, repo: &Repo, expired: &mut Expired) -> Result<()> {
        let tags = self.policy.expired_tags(db, repo.id).await?;
        for tags in tags.chunks(BATCH) {
            expired.tags += self.delete_tags(db, repo, tags).await?;
        }
        if self.policy.untagged_after.is_none() {
            return Ok(());
        }
        // Each round deletes what the one before it left with nothing to
        // keep it.
        loop {
            let mut removed = 0;
            let mut after = None;
            loop {
                let mut tx = db.begin().await?;
                let batch = self
                    .delete_manifests(&mut tx, repo, after.as_deref())
                    .await?;
                tx.commit().await?;
                removed += batch.removed;
                after = batch.last;
                if after.is_none() {
                    break;
                }
            }
            expired.manifests += removed;
            if removed == 0 {
                break;
            }
        }
        Ok(())
    }
}

/// What a pass did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Expired {
    /// The tags that were deleted.
    pub tags: u64,
    /// The manifests that were deleted.
    pub manifests: u64,
    /// The namespaces whose rules couldn't be read and the repositories
    /// that rules couldn't be applied to. The pass left them as they
    /// were at that point.
    pub failed: u64,
}

/// Goes through the repositories of every namespace that has retention
/// rules, and deletes the tags and the manifests that the rules don't
/// keep.
///
/// Passes can run at the same time, in this instance or in others: what
/// one has deleted, the others don't find.
pub async fn expire(db: &PgPool) -> Result<Expired> {
    let namespaces =
        sqlx::query_scalar!("SELECT namespace_id FROM retention ORDER BY namespace_id")
            .fetch_all(db)
            .await
            .context("looking for retention rules")?;
    let mut expired = Expired::default();
    let mut failure = None;
    for namespace_id in namespaces {
        let retention = match Retention::of(db, namespace_id).await {
            Ok(Some(retention)) => retention,
            Ok(None) => continue,
            Err(err) => {
                expired.failed += 1;
                failure.get_or_insert(err);
                continue;
            }
        };
        let mut after = None;
        loop {
            let repos = repos(db, namespace_id, after.as_deref()).await;
            let repos = repos.context("looking for the repositories of a namespace")?;
            for repo in &repos {
                if let Err(err) = retention.apply(db, repo, &mut expired).await {
                    expired.failed += 1;
                    let doing = format!("applying the retention rules to {}", repo.name);
                    failure.get_or_insert(err.context(doing));
                }
            }
            let full = repos.len() == BATCH;
            after = repos.into_iter().next_back().map(|repo| repo.name);
            if !full {
                break;
            }
        }
    }

    let Expired {
        tags,
        manifests,
        failed,
    } = expired;
    if tags > 0 || manifests > 0 {
        info!(
            tags,
            manifests, "deleted what the retention rules don't keep"
        );
    }
    if let Some(err) = failure {
        warn!(
            failed,
            cause = format!("{err:#}"),
            "couldn't apply some retention rules: what they are about stays"
        );
    }
    Ok(expired)
}

/// Applies the retention rules every `interval`, for as long as it is
/// polled. A pass that fails is logged, and the next one starts over. A
/// pass waits for a read-only database to take writes. `metrics` counts
/// the passes and what they deleted.
pub async fn run(db: Db, metrics: Arc<Metrics>, interval: Duration) {
    loop {
        sleep(interval).await;
        db::writable(&db, "retention", db::RECHECK).await;
        match metrics.retention.pass(expire(db.pool())).await {
            Ok(expired) => {
                metrics.retention_tags.add(expired.tags);
                metrics.retention_manifests.add(expired.manifests);
                metrics.retention_failures.add(expired.failed);
            }
            Err(err) => warn!(
                cause = format!("{err:#}"),
                "couldn't apply the retention rules"
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeDelta;

    use super::*;

    fn rules(rules: Value) -> Rules {
        serde_json::from_value(rules).unwrap()
    }

    fn policy(rules_as_json: Value) -> Policy {
        rules(rules_as_json).policy().unwrap()
    }

    fn problem(rules_as_json: Value) -> String {
        rules(rules_as_json).policy().unwrap_err().to_string()
    }

    /// The rule, the field and the message of each problem of `rules`.
    fn problems(rules_as_json: Value) -> Vec<(Option<usize>, Field, String)> {
        let invalid = rules(rules_as_json).policy().unwrap_err();
        let problems = invalid.into_problems().into_iter();
        problems
            .map(|problem| (problem.rule, problem.field, problem.message))
            .collect()
    }

    fn now() -> DateTime<Utc> {
        "2026-06-01T12:00:00Z".parse().unwrap()
    }

    /// A tag that was pushed `hours` before [`now`].
    fn tag(name: &str, hours: i64) -> Tagged {
        Tagged {
            name: name.to_owned(),
            manifest: format!("sha256:{:064x}", name.len()),
            pushed_at: now() - TimeDelta::hours(hours),
        }
    }

    /// The names of the tags among `tags` that `rules` don't keep.
    fn expired(rules_as_json: Value, tags: &[Tagged]) -> Vec<String> {
        let expired = policy(rules_as_json).expired(tags.to_vec(), now());
        expired.into_iter().map(|tag| tag.name).collect()
    }

    #[test]
    fn reads_rules_and_writes_them_as_they_were() {
        let written = json!({
            "keep": [
                {"pattern": "^latest$"},
                {"pattern": "^[0-9a-f]{7}$", "most_recent": 5},
                {"pattern": "^v\\d+", "younger_than": "180d"},
                {"pattern": "", "most_recent": 1, "younger_than": "12 h"},
            ],
            "delete_untagged_after": "24h",
        });
        let read = rules(written.clone());
        assert!(!read.is_empty());
        assert!(read.policy().is_ok());
        assert_eq!(serde_json::to_value(&read).unwrap(), written);

        for partial in [
            json!({"keep": [{"pattern": "^v"}]}),
            json!({"delete_untagged_after": "7d"}),
        ] {
            let read = rules(partial.clone());
            assert!(!read.is_empty());
            assert!(read.policy().is_ok());
            assert_eq!(serde_json::to_value(&read).unwrap(), partial);
        }

        for empty in [
            json!({}),
            json!({"keep": null, "delete_untagged_after": null}),
        ] {
            let read = rules(empty);
            assert!(read.is_empty());
            assert!(read.policy().is_ok());
            assert_eq!(serde_json::to_value(&read).unwrap(), json!({}));
        }
    }

    #[test]
    fn refuses_rules_with_members_that_it_does_not_know_or_of_another_type() {
        for unknown in [
            json!({"keep_all": true}),
            json!({"keep": [{"pattern": "^v", "older_than": "1d"}]}),
            json!({"keep": [{"most_recent": 5}]}),
            json!({"keep": [{"pattern": 5}]}),
            json!({"keep": [{"pattern": "^v", "most_recent": "5"}]}),
            json!({"keep": [{"pattern": "^v", "most_recent": -1}]}),
            json!({"keep": [{"pattern": "^v", "most_recent": 1.5}]}),
            json!({"keep": [{"pattern": "^v", "younger_than": 180}]}),
            json!({"keep": {"pattern": "^v"}}),
            json!({"keep": ["^v"]}),
            json!({"delete_untagged_after": 24}),
            json!("keep"),
            json!(null),
        ] {
            assert!(
                serde_json::from_value::<Rules>(unknown.clone()).is_err(),
                "{unknown}"
            );
        }
    }

    #[test]
    fn refuses_rules_that_it_cannot_apply() {
        assert_eq!(
            problem(json!({"keep": []})),
            "keep has no rule, which keeps no tag at all: leave it out to keep every tag"
        );
        let many = vec![json!({"pattern": "^v"}); MAX_RULES + 1];
        assert_eq!(
            problem(json!({"keep": many})),
            "keep has more than 100 rules"
        );
        let most = vec![json!({"pattern": "^v"}); MAX_RULES];
        assert!(rules(json!({"keep": most})).policy().is_ok());

        let unclosed = problem(json!({"keep": [{"pattern": "^v"}, {"pattern": "(v"}]}));
        assert!(
            unclosed.starts_with("rule 2: the pattern is not a regular expression: "),
            "{unclosed}"
        );
        assert!(unclosed.ends_with("unclosed group"), "{unclosed}");
        for unsupported in ["^v(?=1)", "(v)\\1", "\\p{Greek}"] {
            let problem = problem(json!({"keep": [{"pattern": unsupported}]}));
            assert!(
                problem.starts_with("rule 1: the pattern is not a regular expression: "),
                "{problem}"
            );
        }
        assert_eq!(
            problem(json!({"keep": [{"pattern": "((a{100}){100}){100}"}]})),
            "rule 1: the pattern is too large once it is compiled"
        );
        assert_eq!(
            problem(json!({"keep": [{"pattern": "a".repeat(MAX_PATTERN_LEN + 1)}]})),
            "rule 1: the pattern is longer than 1000 bytes"
        );
        let longest = "a".repeat(MAX_PATTERN_LEN);
        assert!(
            rules(json!({"keep": [{"pattern": longest}]}))
                .policy()
                .is_ok()
        );

        assert_eq!(
            problem(json!({"keep": [{"pattern": "^v", "most_recent": 0}]})),
            "rule 1: most_recent is 1 or more"
        );
        for age in ["", "180", "0d", "1.5d", "6 months", "36501d", "-1d"] {
            let problem = problem(json!({"keep": [{"pattern": "^v", "younger_than": age}]}));
            assert!(
                problem.starts_with("rule 1: younger_than: expected a duration "),
                "{age}: {problem}"
            );
            let problem = self::problem(json!({"delete_untagged_after": age}));
            assert!(
                problem.starts_with("delete_untagged_after: expected a duration "),
                "{age}: {problem}"
            );
        }
    }

    #[test]
    fn names_every_field_that_is_wrong_in_order() {
        const AGE: &str = "expected a duration such as \"90m\", \"6h\" or \"2d\"";
        let long = "a".repeat(MAX_PATTERN_LEN + 1);
        let found = problems(json!({
            "keep": [
                {"pattern": long, "most_recent": 0, "younger_than": "soon"},
                {"pattern": "^v", "most_recent": 1, "younger_than": "1d"},
                {"pattern": "^v", "younger_than": "6 months"},
                {"pattern": "((a{100}){100}){100}"},
            ],
            "delete_untagged_after": "0h",
        }));
        assert_eq!(
            found,
            [
                (
                    Some(1),
                    Field::Pattern,
                    "the pattern is longer than 1000 bytes".to_owned()
                ),
                (
                    Some(1),
                    Field::MostRecent,
                    "most_recent is 1 or more".to_owned()
                ),
                (Some(1), Field::YoungerThan, format!("younger_than: {AGE}")),
                (Some(3), Field::YoungerThan, format!("younger_than: {AGE}")),
                (
                    Some(4),
                    Field::Pattern,
                    "the pattern is too large once it is compiled".to_owned()
                ),
                (
                    None,
                    Field::DeleteUntaggedAfter,
                    "delete_untagged_after: expected a duration from 1s to 36500d".to_owned()
                ),
            ]
        );

        let none = problems(json!({"keep": [], "delete_untagged_after": "1"}));
        let fields: Vec<_> = none
            .iter()
            .map(|(rule, field, _)| (*rule, *field))
            .collect();
        assert_eq!(
            fields,
            [(None, Field::Keep), (None, Field::DeleteUntaggedAfter)]
        );
        let many = vec![json!({"pattern": "^v", "most_recent": 0}); MAX_RULES + 5];
        let many = problems(json!({"keep": many}));
        assert_eq!(many.len(), MAX_RULES + 1);
        assert_eq!((many[0].0, many[0].1), (None, Field::Keep));
        assert_eq!(many[MAX_RULES].0, Some(MAX_RULES));
    }

    #[test]
    fn takes_the_patterns_that_tags_are_told_apart_with() {
        for (pattern, tag, matches) in [
            ("^latest$", "latest", true),
            ("^latest$", "latest-arm64", false),
            ("latest", "not-the-latest-one", true),
            ("^[0-9a-f]{7}$", "0a1b2c3", true),
            ("^[0-9a-f]{7}$", "0A1B2C3", false),
            ("(?i)^[0-9a-f]{7}$", "0A1B2C3", true),
            ("^v\\d+\\.\\d+\\.\\d+(-rc\\.\\d+)?$", "v1.20.3-rc.1", true),
            ("^v\\d+\\.\\d+\\.\\d+(-rc\\.\\d+)?$", "v1.20", false),
            ("^(main|release-.*)$", "release-2.4", true),
            ("^(main|release-.*)$", "maintenance", false),
            (
                "^sha256-[0-9a-f]{64}\\.(sig|att|sbom)$",
                "sha256-0.sig",
                false,
            ),
            ("^\\w{128}$", &"a".repeat(128), true),
            ("^[\\w.-]{1,128}$", "pr-17.b_2", true),
            ("\\bpr\\b", "app-pr-17", true),
            ("", "anything", true),
        ] {
            let policy = policy(json!({"keep": [{"pattern": pattern}]}));
            let expired = policy.expired(vec![self::tag(tag, 1)], now());
            assert_eq!(expired.is_empty(), matches, "{pattern} on {tag}");
        }
    }

    #[test]
    fn keeps_every_tag_without_rules_about_tags() {
        let tags = [tag("latest", 1), tag("v1", 10_000)];
        assert_eq!(expired(json!({}), &tags), [""; 0]);
        assert_eq!(
            expired(json!({"delete_untagged_after": "1h"}), &tags),
            [""; 0]
        );
        assert_eq!(expired(json!({"keep": [{"pattern": "^v"}]}), &[]), [""; 0]);
    }

    #[test]
    fn deletes_the_tags_that_no_rule_matches() {
        let tags = [
            tag("latest", 5000),
            tag("v1", 4000),
            tag("v2", 3000),
            tag("pr-7", 2),
            tag("nightly", 1),
        ];
        let rules = json!({"keep": [{"pattern": "^latest$"}, {"pattern": "^v\\d+$"}]});
        assert_eq!(expired(rules, &tags), ["nightly", "pr-7"]);
        let rules = json!({"keep": [{"pattern": "^stable$"}]});
        assert_eq!(
            expired(rules, &tags),
            ["latest", "nightly", "pr-7", "v1", "v2"]
        );
    }

    #[test]
    fn keeps_the_matching_tags_that_were_pushed_last() {
        let tags = [
            tag("0000001", 50),
            tag("0000002", 40),
            tag("0000003", 30),
            tag("0000004", 20),
            tag("latest", 45),
            tag("v1", 60),
        ];
        let commits = |most: u32| {
            json!({"keep": [
                {"pattern": "^[0-9a-f]{7}$", "most_recent": most},
                {"pattern": "^(latest|v1)$"},
            ]})
        };
        assert_eq!(expired(commits(2), &tags), ["0000001", "0000002"]);
        assert_eq!(
            expired(commits(1), &tags),
            ["0000001", "0000002", "0000003"]
        );
        assert_eq!(expired(commits(4), &tags), [""; 0]);
        assert_eq!(expired(commits(u32::MAX), &tags), [""; 0]);

        let any = json!({"keep": [{"pattern": "", "most_recent": 3}]});
        assert_eq!(expired(any, &tags), ["0000001", "latest", "v1"]);

        let same_moment = [tag("b", 1), tag("c", 1), tag("a", 1)];
        let one = json!({"keep": [{"pattern": "", "most_recent": 1}]});
        assert_eq!(expired(one, &same_moment), ["b", "c"]);
    }

    #[test]
    fn keeps_the_matching_tags_that_are_young_enough() {
        let tags = [
            tag("v1", 24 * 181),
            tag("v2", 24 * 180),
            tag("v3", 24 * 180 - 1),
            tag("v4", 0),
            tag("v5", -1),
            tag("pr-7", 1),
        ];
        let rules = json!({"keep": [{"pattern": "^v", "younger_than": "180d"}]});
        assert_eq!(expired(rules, &tags), ["pr-7", "v1", "v2"]);
        let rules = json!({"keep": [{"pattern": "", "younger_than": "1s"}]});
        assert_eq!(expired(rules, &tags), ["pr-7", "v1", "v2", "v3"]);
    }

    #[test]
    fn keeps_a_tag_that_meets_every_condition_of_one_rule() {
        let tags = [tag("v1", 50), tag("v2", 30), tag("v3", 20), tag("v4", 10)];
        let both = json!({"keep": [{"pattern": "^v", "most_recent": 3, "younger_than": "1d"}]});
        assert_eq!(expired(both, &tags), ["v1", "v2"]);
        let both = json!({"keep": [{"pattern": "^v", "most_recent": 1, "younger_than": "2d"}]});
        assert_eq!(expired(both, &tags), ["v1", "v2", "v3"]);

        let either = json!({"keep": [
            {"pattern": "^v", "most_recent": 1},
            {"pattern": "^v", "younger_than": "25h"},
            {"pattern": "1$"},
        ]});
        assert_eq!(expired(either, &tags), ["v2"]);
    }
}

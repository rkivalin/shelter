//! The retention rules of a namespace:
//! `/api/v1/namespaces/{id}/retention`.
//!
//! An admin of the namespace, or a global admin, reads and sets them,
//! and asks what a set of rules would delete before it sets them. Rules
//! that aren't valid are refused with each field that is wrong.

use axum::Json;
use axum::extract::{Path, State};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{Value, json};

use super::input::Input;
use super::namespaces::{administer, administered};
use super::{Caller, Error, id};
use crate::events::{self, Kind};
use crate::retention::{self, Rules};
use crate::server::AppState;

/// The most tags that a dry run names.
const DRY_RUN_TAGS: usize = 1000;

/// `GET /api/v1/namespaces/{id}/retention` shows the retention rules of
/// a namespace: `{}` for one that has none and keeps everything.
pub async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Path(namespace): Path<String>,
) -> Result<Json<Value>, Error> {
    let namespace = administered(state.db.pool(), &caller, id(&namespace, "namespace")?).await?;
    let rules = retention::stored(state.db.pool(), namespace.id).await?;
    Ok(Json(rules.unwrap_or_else(|| json!({}))))
}

/// `PUT /api/v1/namespaces/{id}/retention` makes the rules of the request
/// the retention rules of a namespace, in place of the ones it had. `{}`
/// leaves it without rules.
pub async fn set(
    State(state): State<AppState>,
    caller: Caller,
    Path(namespace): Path<String>,
    Input(rules): Input<Rules>,
) -> Result<Json<Rules>, Error> {
    let namespace = id(&namespace, "namespace")?;
    rules.policy()?;

    let mut tx = state.db.pool().begin().await?;
    let namespace = administer(&mut tx, &caller, namespace).await?;
    if retention::set(&mut *tx, namespace.id, &rules).await? {
        let detail = json!({"namespace": namespace.prefix, "rules": rules});
        events::record_change(&mut *tx, &caller.name, Kind::RetentionSet, detail).await?;
    }
    tx.commit().await?;
    Ok(Json(rules))
}

/// What a set of rules would delete, as a response has it.
#[derive(Serialize)]
pub struct DryRun {
    /// The tags, in the order of their repositories and then of their
    /// names: the first [`DRY_RUN_TAGS`] of them.
    tags: Vec<Expired>,
    /// How many tags there are.
    total: usize,
}

/// A tag that a set of rules would delete.
#[derive(Serialize)]
struct Expired {
    repository: String,
    tag: String,
    digest: String,
    pushed_at: DateTime<Utc>,
}

/// `POST /api/v1/namespaces/{id}/retention/dry-run` answers which tags
/// of a namespace the rules of the request would delete if they were its
/// retention rules now. It changes nothing.
pub async fn dry_run(
    State(state): State<AppState>,
    caller: Caller,
    Path(namespace): Path<String>,
    Input(rules): Input<Rules>,
) -> Result<Json<DryRun>, Error> {
    let namespace = id(&namespace, "namespace")?;
    let policy = rules.policy()?;
    let namespace = administered(state.db.pool(), &caller, namespace).await?;

    let mut tags = Vec::new();
    let mut total = 0;
    let mut after = None;
    loop {
        let repos = retention::repos(state.db.pool(), namespace.id, after.as_deref()).await?;
        for repo in &repos {
            let expired = policy.expired_tags(state.db.pool(), repo.id).await?;
            total += expired.len();
            let room = DRY_RUN_TAGS - tags.len();
            tags.extend(expired.into_iter().take(room).map(|tag| Expired {
                repository: repo.name.clone(),
                tag: tag.name,
                digest: tag.manifest,
                pushed_at: tag.pushed_at,
            }));
        }
        let full = repos.len() == retention::BATCH;
        after = repos.into_iter().next_back().map(|repo| repo.name);
        if !full {
            break;
        }
    }
    Ok(Json(DryRun { tags, total }))
}

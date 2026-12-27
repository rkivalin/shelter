//! Integration tests. They need the dev stack, `docker compose up -d --wait`,
//! except those of `config_check`.

mod access;
mod api;
mod auth;
mod authorization;
mod blobs;
mod claims;
mod common;
mod config_check;
mod db;
mod deletions;
mod descriptions;
mod events;
mod fallback;
mod gc;
mod history;
mod janitor;
mod limits;
mod lists;
mod managed;
mod manifests;
mod metrics;
mod namespaces;
mod referrers;
mod removal;
mod repositories;
mod retention;
mod schema;
mod scrub;
mod server;
mod standby;
mod storage;
mod token;
mod ui;
mod uploads;
mod web;

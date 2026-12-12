//! Integration tests. They need the dev stack: `docker compose up -d --wait`.

mod access;
mod api;
mod authorization;
mod blobs;
mod claims;
mod common;
mod db;
mod deletions;
mod gc;
mod janitor;
mod limits;
mod lists;
mod managed;
mod manifests;
mod metrics;
mod namespaces;
mod referrers;
mod retention;
mod schema;
mod scrub;
mod server;
mod standby;
mod storage;
mod token;
mod uploads;
mod web;

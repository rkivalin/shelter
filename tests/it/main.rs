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
mod limits;
mod lists;
mod managed;
mod manifests;
mod namespaces;
mod referrers;
mod schema;
mod server;
mod storage;
mod token;
mod uploads;
mod web;

//! Integration tests. They need the dev stack: `docker compose up -d --wait`.

mod api;
mod blobs;
mod claims;
mod common;
mod db;
mod deletions;
mod manifests;
mod schema;
mod server;
mod storage;
mod uploads;

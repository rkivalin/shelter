//! shelter, a self-hosted OCI container registry.

pub mod access;
pub mod api;
pub mod config;
pub mod db;
pub mod deletions;
pub mod events;
pub mod gc;
pub mod hash;
pub mod metrics;
pub mod name;
pub mod retention;
pub mod scrub;
pub mod server;
pub mod source;
pub mod storage;
pub mod token;
pub mod ui;
pub mod web;

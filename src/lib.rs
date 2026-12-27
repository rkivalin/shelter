//! shelter, a self-hosted OCI container registry.

/// The version of this build: the release version, such as `1.240`, that
/// `release/publish.sh` passes to the build as `SHELTER_VERSION`, or the
/// version in `Cargo.toml` for a build without it.
pub const VERSION: &str = match option_env!("SHELTER_VERSION") {
    Some(version) if !version.is_empty() => version,
    _ => env!("CARGO_PKG_VERSION"),
};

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
pub mod reference;
pub mod reference_data;
pub mod removal;
pub mod retention;
pub mod scrub;
pub mod server;
pub mod source;
pub mod storage;
pub mod token;
pub mod ui;
pub mod web;

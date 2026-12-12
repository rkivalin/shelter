//! Rebuilds the crate when a migration is added. `sqlx::migrate!` embeds the
//! files in `migrations/`, but it can only make Cargo watch the ones that
//! were there at the last build.
//!
//! Refuses a release build without the UI, which it embeds. A debug build
//! reads the UI from `ui/build` while it runs, and goes without one.

use std::env;
use std::path::Path;

fn main() {
    println!("cargo::rerun-if-changed=migrations");
    if env::var_os("CARGO_CFG_DEBUG_ASSERTIONS").is_none() {
        println!("cargo::rerun-if-changed=ui/build/index.html");
        if !Path::new("ui/build/index.html").exists() {
            println!(
                "cargo::error=the UI isn't built: run `npm ci && npm run build` in `ui/` first"
            );
        }
    }
}

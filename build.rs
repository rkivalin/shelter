//! Rebuilds the crate when a migration is added. `sqlx::migrate!` embeds the
//! files in `migrations/`, but it can only make Cargo watch the ones that
//! were there at the last build.

fn main() {
    println!("cargo::rerun-if-changed=migrations");
}

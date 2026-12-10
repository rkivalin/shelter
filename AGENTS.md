# AGENTS.md

## Project

shelter is a self-hosted OCI container registry. Blobs live in an
S3-compatible object store and everything else in PostgreSQL. Clients use
Docker token authentication, users come from an OIDC provider and machines
use robot accounts. Permissions are granted per namespace and, like
visibility and retention, are edited in a web UI, not in a config file.

It is a single Rust binary (axum, tokio, sqlx, object_store) with a
SvelteKit UI embedded in it. `doc/design.md` has the design and the
milestones: read the relevant section before changing behavior, and change
it in the same commit when a decision changes. There is no code yet: add the
layout and the build and test commands here when they exist.

## Deployment details

shelter is a public tool that anyone runs on their own infrastructure.
Nothing from a real deployment may appear in code, tests, examples, docs,
comments or commit messages: no hostnames, domains, addresses, account or
organization names, internal tools or private issue trackers. Use
`registry.example.com`, `auth.example.com` and made-up repository names
such as `library/app` instead.

## Code

- Rust edition 2024 with the default `rustfmt` style. `cargo fmt --check`,
  `cargo clippy --all-targets -- -D warnings` and `cargo test` pass before
  a commit.
- The OCI Distribution Spec and the Docker token authentication spec define
  the registry's behavior. Where code exists only because a client depends
  on it, name the client in a comment.
- Avoid other code comments unless absolutely necessary.
- Prefer documentation comments on public functions, types and constants.
  They describe the current state only (no history) and what the item does
  and how to use it, not how it is implemented.
- Use American English in names, comments, docs and commit messages:
  `authorization`, `serialize`, `behavior`.
- Show sizes in SI units: 1 kB = 1000 bytes, 1 MB = 1000000 bytes. Write a
  power of 1024 with a binary prefix, as in `part_size = "16MiB"`, and never
  label it kB, MB or GB.

## Commits

Conventional commits: `type(scope): summary`, e.g.
`feat(api): serve blob ranges`,
`fix(auth): refuse a token for a disabled principal`.

- `type` is one of `feat`, `fix`, `docs`, `refactor`, `perf`, `test`,
  `build`, `ci`, `chore`.
- `scope` is the area touched, such as `api`, `auth`, `storage`, `gc` or
  `ui`. Reuse the scopes already in `git log`, and leave the scope out when
  a change spans several.
- The summary is imperative, starts in lower case, has no final period and
  keeps the whole line within 72 characters. It says what the commit does,
  not how.
- Add a brief body only for what would be hard to understand from the diff.
  It doesn't retell the diff or the history of the change.
- No `Co-Authored-By` or other attribution footer.

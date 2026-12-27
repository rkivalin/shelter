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
it in the same commit when a decision changes. The rest of `doc/` is the
documentation for operators: a change that they see, such as a setting, a
metric or what a command does, changes it in the same commit too, by the
rules of [Documentation](#documentation).

## Layout

- `src/main.rs` is the command line: arguments, logging, signals and the
  subcommand `config-check`, which calls `Server::check` in `server.rs`: a
  check that a start makes without the database or network goes there. The
  rest is the library crate, which the tests use to run a server in
  process: `config.rs` reads the configuration file and its secrets,
  `db.rs` connects to the database, migrates it, tells when it is
  read-only and falls back to another while it doesn't answer, and
  `server.rs` starts the server, routes requests and shuts it down, with
  what it does to a connection in `server/`. `source.rs`
  finds the address a request comes from, behind the proxies that are
  trusted to name it. `api.rs` serves the Distribution API under `/v2/`,
  with its endpoints, its errors and the check of a request's bearer token
  in `api/`, and `name.rs` has the grammar of repository names, tags and
  digests. `access.rs` has the principals and what their grants allow them
  in a repository, with namespaces, access tokens, the managed principals
  of the principals file, the bearer tokens of the token service, the
  limits on failed logins and anonymous requests, the OIDC provider, the
  users that sign in through it and the sessions of the UI in `access/`.
  `token.rs` serves that token service at `/token`. `web.rs` serves the
  JSON API under `/api/v1/`, which manages namespaces, grants, retention
  rules, principals and access tokens, reads and deletes the repositories
  and what they hold, sets the descriptions of repositories, and reads the
  history and the banner of the configuration for the UI, with a file for
  each of them in `web/`, and the sign-in of the UI under `/auth/`.
  `ui.rs` serves the UI on every path that the APIs leave. `hash.rs`
  computes a digest over several requests. `storage.rs` reads, writes and
  lists the objects in the bucket, `removal.rs` deletes a tag, a manifest
  or a repository for a request to either API, `retention.rs` has the
  retention rules of a namespace and deletes the tags and the manifests
  that they don't keep, `gc.rs` removes the blobs and the repositories that
  nothing uses, `scrub.rs` compares the bucket with the database, and
  `deletions.rs` has the queue of objects to delete and the worker that
  drains it. The janitor that ends stale upload sessions is with the
  uploads, in `api/uploads/`.
  `events.rs` appends to the history of what was pushed and deleted, and
  prunes it.
  `metrics.rs` has what the server counts about itself, and serves it at
  `/metrics` on a listener of its own, from a table of the metrics.
  `reference.rs` writes the reference that `doc/reference.json` holds, for
  the docs on kivalin.dev, and says what its format is. It knows nothing of
  shelter, and `reference_data.rs` gives it what shelter has: the JSON
  Schema of the configuration file in `config.rs`, the environment that
  shelter reads, the table in `metrics.rs` and the pages of `doc/` that
  explain each of them, and `main.rs` adds the arguments.
- `ui/` holds the UI, a SvelteKit app. Its build in `ui/build` is
  embedded in a release build of shelter. `ui/e2e/` holds its tests in a
  browser: `test.ts` gives each of them a shelter of its own, which
  `shelter.ts` starts on the dev stack, and `setup.ts` checks before a run
  that everything is built.
- `migrations/` holds the database schema as sqlx migrations. They are
  embedded in the binary and applied when shelter starts.
- `tests/it/` holds the integration tests, built as one binary. Its
  `common.rs` starts shelter on the dev stack, and `#[sqlx::test]` gives
  each test a database of its own. The standby has a copy of it, which
  `standby` waits for: `standby.rs` tests what shelter does on a read-only
  database there, and `fallback.rs` what it does with the standby to fall
  back to.
- `tests/clients.sh` pushes and pulls through a running shelter with
  docker, podman, skopeo, crane, oras and helm.
- `examples/` holds what a package installs beside the binary: the
  systemd unit, `shelter.service`, and the configuration, `config.toml`.
  A test in `config.rs` loads that configuration with every setting in
  its comments turned on, and checks the defaults it names. In
  `examples/compose/`, a Compose file runs the image with PostgreSQL and an
  S3-compatible object store. `examples/grafana/shelter.json` is a Grafana
  dashboard of the metrics. A test in `tests/it/metrics.rs` checks that
  `/metrics` serves every metric it queries, so a change to a metric is a
  change to the dashboard too.
- `Dockerfile` builds a release for amd64 and arm64: the binary, its
  archives, the `.deb` and Arch packages that `release/nfpm.yaml` describes,
  and the image. `release/publish.sh` builds a release with it and
  publishes it, with the image and the platforms that
  `release/publish.conf` names.
- `compose.yaml` is the dev stack: PostgreSQL with a hot standby and an
  S3-compatible object store. `dev/config.toml` runs shelter on it, with a
  global admin robot, `dev-admin`, in `dev/principals.toml`.
- `.sqlx/` holds the query metadata, and `.env` the settings of the
  development tools. Both are described below. `.cargo/config.toml` sets
  `AWS_LC_SYS_USE_SYSTEM=0`, unless the environment of a build has another
  value, so that aws-lc-sys doesn't link an AWS-LC installed on the build
  machine, which the binary would then need wherever it runs.
- `.github/workflows/ci.yml` runs the checks and the tests in the job
  `check`, with the dev stack and the check of `.sqlx`, and builds the
  release in the job `package`, as "Releases" says. The other jobs run the
  tests again on the oldest PostgreSQL that shelter supports, the
  distribution-spec conformance suite, `tests/clients.sh`, the tests of the
  UI in a browser, and the checks of the UI and a release build with it.
- `doc/` holds the design, `design.md`, and the documentation for
  operators, which `doc/README.md` lists: installing, configuring, managing
  access, retention, running in production, monitoring, upgrading, moving
  from another registry and running in an isolated network. It is plain
  Markdown with relative links, so that it reads on GitHub and on a web
  site alike. The site shows it as of the latest release and writes that
  release's version in place of `<version>`: a command or a file name that
  needs a version of shelter writes `<version>`, never the number of a
  release, and in code only, as GitHub takes it for an HTML tag in prose
  and hides it. What only a reader on GitHub needs, such as where to find
  the version to put in its place, goes between the lines `<!-- github -->`
  and `<!-- /github -->`, which the site leaves out. `doc/reference.json`
  isn't written by hand: the code generates it, as described below, and the
  site shows reference pages from it.

## Build and test

```sh
docker compose up -d --wait             # the dev stack; `down` discards its data
cargo test
cargo run -- --config dev/config.toml   # serves http://127.0.0.1:5000
curl http://127.0.0.1:5001/metrics      # its metrics, on their own listener
(cd ui && npm ci && npm run build)      # the UI, which a release build needs
```

- The integration tests need the dev stack. It is published on `127.0.0.1`.
  Where the Docker daemon isn't local, set `SHELTER_DEV_HOST` in the
  environment to the address its ports are reached at: Compose, sqlx and
  the tests follow it. `dev/config.toml` doesn't, so run shelter from an
  edited copy there. The tests of `config-check` need no stack:
  `cargo test --test it config_check` runs them alone.
- shelter runs on PostgreSQL 15 or later (`OLDEST_POSTGRES` in `db.rs`).
  The dev stack runs the latest release, or the major version that
  `SHELTER_DEV_POSTGRES` in the environment names:
  `SHELTER_DEV_POSTGRES=15 docker compose up -d --wait` recreates the
  database and the standby on 15, which CI tests on too. A query or a
  migration that needs a later version raises the minimum, which is a
  decision to make in `doc/design.md` §10 first.
- A new database has no namespace, and a push to a name that no namespace
  takes is denied.
  `curl -u dev-admin:dev-admin-password --json '{"prefix": ""}' http://127.0.0.1:5000/api/v1/namespaces`
  gives a running shelter the root namespace, which takes every name.
- Every request under `/v2/` needs a bearer token from `/token`. Clients
  log in to the dev stack as `dev-admin` with the password
  `dev-admin-password`. In the integration tests, `TestServer::client`
  sends requests with a token that allows them, and `client` sends them
  without one.
- A request under `/api/v1/` carries an access token as
  `Authorization: Bearer`, or the Basic credentials that `/token` takes,
  as `dev-admin` has no token. A browser sends the cookie of a session
  instead, which `POST /auth/session` gives it, and then the
  `X-Shelter-CSRF` header with every change.
- The dev stack has no OIDC provider. `tests/it/auth.rs` stands one up in
  process for the tests of that sign-in.
- SQL goes through sqlx's checked macros (`query!` and its relatives). A
  build checks them against the metadata in `.sqlx`, never against a
  database. After changing a query or a migration, run
  `cargo sqlx migrate run` and `cargo sqlx prepare -- --all-targets` with
  the dev stack up, and commit `.sqlx` with the change. CI refuses stale
  metadata.
- `doc/reference.json` describes the settings, the command line, the
  environment and the metrics as the code has them, and a test fails when
  it doesn't. After changing a setting or its doc comment, an argument, a
  variable of the environment or a metric,
  `SHELTER_UPDATE_REFERENCE=1 cargo test --bin shelter reference` writes
  it again, to commit with the change. `FORMAT` in `src/reference.rs` goes
  up when a reader written for the format before would misread or refuse
  the file: when a member changes what it means, goes away or stops being
  required, and not when a member is added that an older reader can leave
  alone. The site that shows the reference refuses a format that it
  doesn't know, so a release that raises `FORMAT` is published only once
  the site reads it. Tests in `src/reference_data.rs` also fail when
  `doc/configuration.md` has no section on a setting or doesn't name a
  variable of the environment, when a page or a heading that the reference
  points to is missing, or when the table of `doc/design.md` §10.2 leaves
  out a metric or its labels, and when either names one that the code
  doesn't have.
- A schema change is a new migration, made with
  `cargo sqlx migrate add <name>`. A migration that is on `main` never
  changes, because shelter refuses a database whose applied migrations
  differ from its own. While one is being written, recreate the dev stack
  to apply it again.
- `cargo sqlx` comes from
  `cargo install sqlx-cli --no-default-features --features postgres,rustls`,
  in the version `Cargo.lock` has for `sqlx`.
- The UI needs Node 24 or later. A debug build of shelter serves
  `ui/build` as the disk has it, so a `npm run build` in `ui/` shows at
  `http://127.0.0.1:5000` without a rebuild, and without a build the UI
  is a note that it isn't built. `npm run dev` serves the UI with live
  reloading at `http://127.0.0.1:5173` and passes the APIs on to a shelter
  at `SHELTER_URL`, by default the one of `cargo run`.
- `npm run e2e` in `ui/` tests the UI in Chrome, with Playwright. It needs
  the dev stack, and Chrome installed, as it downloads no browser. It tests
  what `cargo build` and `npm run build` left, and refuses to run when one
  of them is missing or a source of the UI is newer than its build. Each
  test starts a shelter with a database of its own, on the ports from 24100
  on, one for each worker: `SHELTER_E2E_PORT` in the environment names
  another first port. A test fails when its page logs an error or throws,
  unless the test allows that error. After a failure
  `npx playwright show-report` shows what the page did, with the log of
  shelter.
- The UI drops some presses, those of Playwright too, and a test sees no
  error. It drops any press on a dialog that has shown for less than 0.3 s.
  Presses that follow one another on one spot, each within 0.5 s of the one
  before it and 40 pixels of the first, belong to the page or dialog that
  the first was on and to the control there: the UI drops one that falls on
  another page or dialog, or comes when that control is gone. They belong
  together for 1.5 s at most, and a dialog that shows starts both times
  again. `pressIn` in `ui/e2e/test.ts` waits until a press in a dialog
  counts wherever the one before it was.
- CI also runs the distribution-spec conformance suite and
  `tests/clients.sh` against shelter on the dev stack, and both must pass.
  The script needs every client it names, so it mostly runs in CI. A
  change to what the suite is told to test goes with a change to the end
  of `doc/design.md` §4, which lists it.

## Releases

A release is a signed tag, such as `v1.240`, and a GitHub release of it
with what the Dockerfile's `dist` target builds for the platforms of
`release/publish.conf`, the archives and the `.deb` and Arch packages for
x86_64 and aarch64 Linux, and `SHA256SUMS` with its signature. A release
pushes the image `cr.shl.dev/shelter` too, tagged with the version, the
base number and `latest`: `1.240`, `1` and `latest`.

- The version is the base number, the first part of the version in
  `Cargo.toml`, which stays `N.0.0`, and the build number, the count of
  commits: `1.240`. The base number goes up when a registry can't upgrade
  without changing its setup, `doc/design.md` §10. A build gets the version
  as `SHELTER_VERSION`, and without it shelter reports the version in
  `Cargo.toml`. `main` stays linear, and a commit that a release tag
  reaches is never rewritten.
- `release/publish.sh` releases `main` once CI has passed on it. It drafts
  the notes from the commits since the last release and opens them in
  `$EDITOR`, builds everything in Docker, signs the tag, whose message is
  the notes, and `SHA256SUMS`, then pushes the tag and the image, and
  creates the GitHub release. A run that stops after the tag picks up from
  it. There is no changelog file: the tags and the releases hold the notes.
- CI builds the release too, with `release/publish.sh --out`, and
  publishes nothing: for amd64 alone on a pull request, and for every
  platform of `release/publish.conf` on `main`. A release build that broke,
  such as a base image, nFPM or the cross build for arm64, shows there
  before a release. CI emulates no other platform, so the Dockerfile has to
  cross-compile for every platform but amd64. The script waits for the
  workflow by its file name, `ci.yml`.
- The script takes the name from `Cargo.toml`, which makes the build
  arguments `SHELTER_VERSION` and `SHELTER_REVISION`, and the image to push
  and the platforms to build for from `release/publish.conf`.
- It needs `gh` signed in, `jq`, `gpg` with the key that signs the tag,
  `docker login` to the registry of the image, and a buildx builder that
  builds for several platforms at once:
  `docker buildx create --name shelter --driver docker-container`, then
  `--builder shelter`. `--out DIR` builds a release into a directory and
  publishes nothing, and `--image` or `SHELTER_IMAGE` pushes the image
  elsewhere.

## Deployment details

shelter is public, and anyone runs it on their own infrastructure.
Nothing from a real deployment may appear in code, tests, examples, docs,
comments or commit messages: no hostnames, domains, addresses, account or
organization names, internal tools or private issue trackers. Use the
domains reserved for examples, such as `example.com`, and made-up names
instead.

The names below are the exception: they are the project's own and public
on purpose. Only the names listed are public: another host of the same
domain, or another repository of the same account, is not.

- `Roman Kivalin <roman@kivalin.dev>`, the maintainer, in the metadata of the
  packages and in `LICENSE`.
- `rkivalin`, the maintainer's account on GitHub, and its repository
  `github.com/rkivalin/shelter`, with the releases and the files of shelter.
- `https://github.com/rkivalin.gpg`, the keys that sign the releases.
- `cr.shl.dev/shelter`, the image.
- `shelter-demo.shl.dev`, the public demo.
- `kivalin.dev`, the site of the project, which shows its docs.

Everything else uses `registry.example.com`, `auth.example.com` and made-up
repository names such as `library/app`.

## Code

- Rust edition 2024 with the default `rustfmt` style. `cargo fmt --check`,
  `cargo clippy --all-targets -- -D warnings` and `cargo test` pass before
  a commit.
- Shell code, in scripts, the Dockerfile and CI steps alike, prints with
  `printf`, not `echo`, whose handling of backslashes and of a first
  argument such as `-n` differs between shells.
- Where code exists only because of another program, such as a client that
  depends on it, name that program in a comment.
- Avoid other code comments unless absolutely necessary.
- Prefer documentation comments on public functions, types and constants.
  They describe the current state only (no history) and what the item does
  and how to use it, not how it is implemented.
- Use American English in names, comments, docs and commit messages:
  `authorization`, `serialize`, `behavior`.
- Show sizes in SI units: 1 kB = 1000 bytes, 1 MB = 1000000 bytes. Write a
  power of 1024 with a binary prefix, as in `16MiB`, and never label it kB,
  MB or GB.
- The OCI Distribution Spec and the Docker token authentication spec define
  the registry's behavior.
- The UI is TypeScript and Svelte 5 with runes, formatted by Prettier.
  `npm run lint`, `npm run check`, `npm test` and `npm run e2e` in `ui/`
  pass before a commit that changes it, and `npm run format` formats it.
  It reaches shelter through the JSON API only, and its pages render in the
  browser: the content security policy allows no inline script or style.

## Documentation

`doc/` is for an operator who installs, configures, runs and upgrades
shelter, and who scans a page for what they need. These rules are for the
text that a change adds or touches:

- A sentence stays if it helps a typical operator to do or to decide
  something. What nobody acts on is left out, however true it is: what a
  message or the UI says by itself, or how the code works, which
  `doc/design.md` has.
- A fact is told in one place, and another page has a link to it, with a
  few words at most.
- What only a few need, such as an unusual setup, an exact limit, a format
  or a rare failure, goes under a heading `## Advanced` at the end of its
  page, each topic below it with a heading of level 3. A task that is whole
  and for a few alone, such as running without the internet, may have a
  page of its own instead, with an entry in `doc/README.md`.
- Every setting keeps its one heading in `doc/configuration.md`, in the
  section of its table, however rare it is, and every variable of the
  environment its name there, as the tests of the reference and the site
  need them.
- An error is under Troubleshooting only if its message, or the page of the
  UI that shows it, doesn't say what is wrong and what to do.
- What an upgrade asks is in the notes of the release if a typical registry
  has to act on it, and in `doc/upgrading.md` if only a rare one has to, in
  two or three sentences: who has to act, what they do, and how they see
  that it is done. The first such case adds the list to the page, under
  `After 1.N` for the last release, and corrects "Versions" and the first
  step of "Upgrading an instance" there, which say that the notes have
  everything.
- A change gets new text only where the docs would be wrong without it, or
  would lack what a typical operator needs. The fix of an edge case rarely
  does.
- A detail that these rules leave out isn't missing, and a review doesn't
  ask for it.
- `doc/design.md` is for whoever changes shelter, and these rules don't
  apply to it.

## Commits

Conventional commits: `type(scope): summary`, e.g.
`feat(cli): print the version with --version`,
`build: cross-compile the release for arm64`.

- `type` is one of `feat`, `fix`, `docs`, `refactor`, `perf`, `test`,
  `build`, `ci`, `chore`.
- `scope` is the area touched, such as a module. Reuse the scopes already
  in `git log`, and leave the scope out when a change spans several.
- The summary is imperative, starts in lower case, has no final period and
  keeps the whole line within 72 characters. It says what the commit does,
  not how.
- A change that an operator has to act on when upgrading, such as a
  setting, an argument or a metric that is renamed, has a `!` after its
  type and scope: `build!: require glibc 2.34 or later`. A
  `BREAKING CHANGE:` footer may say what to do. The notes of the next
  release list it under Upgrading if a typical registry has to act on it,
  and `doc/upgrading.md` lists it if only a rare one has to.
- Add a brief body only for what would be hard to understand from the diff.
  It doesn't retell the diff or the history of the change.
- No `Co-Authored-By` or other attribution footer.

shelter's scopes are such as `api`, `auth`, `storage`, `gc` or `ui`:
`feat(api): serve blob ranges`,
`fix(auth): refuse a token for a disabled principal`, and, for a change
that an operator acts on, `feat(db)!: require PostgreSQL 15 or later`.

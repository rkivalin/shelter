# shelter

A self-hosted OCI container registry: blobs in an S3-compatible object
store, everything else in PostgreSQL, Docker token authentication with
per-namespace permissions and anonymous pull, and a web UI to manage them.

Status: early development. The server starts, reads its configuration,
creates its database schema, answers health checks and serves the registry
API: it takes, serves and deletes blobs, manifests and tags, and lists
tags, referrers and repositories. It issues bearer tokens to robots that
log in with an access token or with a password from a principals file, and
the registry API takes only what a token allows: a pull from a public
namespace needs no credentials. Failed logins and anonymous requests are
limited for each client address, which a trusted proxy may name. It passes
the conformance suite of the OCI Distribution Spec, and docker, podman,
skopeo, crane, oras and helm push to it and pull from it, once a namespace
takes the repository name. A JSON API under `/api/v1/` manages namespaces,
grants, retention rules, robots and access tokens. Retention, garbage
collection, an upload janitor and a scrub keep the registry and its bucket
clean, and `/metrics` tells a Prometheus server what shelter does. On a
read-only database, such as a hot standby, it goes on serving pulls, and
it falls back to such a database while its own doesn't answer. A
web UI lists the repositories, their tags and what their manifests hold,
with commands to pull them. It shows what is public without signing in,
and a browser signs in through an OIDC provider or with a token or a
password. Namespaces, grants, retention rules, robots and tokens are managed
there too, and an activity page shows what was pushed and deleted.
[examples/](examples) has a systemd unit and a configuration to start from
and a Grafana dashboard of the metrics, and shelter needs PostgreSQL 15 or
later. Operator documentation is still to come.
See [doc/design.md](doc/design.md) for the design and the milestones, and
[AGENTS.md](AGENTS.md) for the layout and the build and test commands.

## Install

Each [release](https://github.com/rkivalin/shelter/releases) has `.deb` and
Arch packages and archives of the binary for x86_64 and aarch64 Linux. The
packages install the systemd unit and the configuration of
[examples/](examples), as `/etc/shelter/config.toml`, and leave the unit
disabled until it is enabled. The image is `cr.shl.dev/shelter`, tagged
with the version of each release, such as `1.240`, with its first number
and `latest`, and [examples/compose/](examples/compose) runs it with
PostgreSQL and an object store. A version counts the commits of shelter,
and its first number goes up only when an upgrade needs more than
installing it.

## License

MIT. See [LICENSE](LICENSE).

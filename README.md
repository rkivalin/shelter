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
read-only database, such as a hot standby, it goes on serving pulls. A
browser signs in under `/auth/`, through an OIDC provider or with a token
or a password, and the API knows it by a session cookie. There is no UI
to sign in to yet.
See [doc/design.md](doc/design.md) for the design and the milestones, and
[AGENTS.md](AGENTS.md) for the layout and the build and test commands.

## License

MIT. See [LICENSE](LICENSE).

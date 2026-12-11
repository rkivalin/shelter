# shelter

A self-hosted OCI container registry: blobs in an S3-compatible object
store, everything else in PostgreSQL, Docker token authentication with
per-namespace permissions and anonymous pull, and a web UI to manage them.

Status: early development. The server starts, reads its configuration,
creates its database schema, answers health checks and `/v2/`, and takes,
serves and deletes blobs, manifests and tags. The rest of the registry API
isn't there yet: the endpoints that list tags, referrers and repositories
answer `501`.
See [doc/design.md](doc/design.md) for the design and the milestones, and
[AGENTS.md](AGENTS.md) for the layout and the build and test commands.

## License

MIT. See [LICENSE](LICENSE).

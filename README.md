# shelter

A self-hosted OCI container registry. Blobs live in an S3-compatible
object store and everything else in PostgreSQL. People sign in through an
OIDC provider or with access tokens, machines use robot accounts, and
permissions, visibility and retention are set per namespace in a web UI.

## Features

- **OCI and Docker API.** The OCI Distribution Spec 1.1 with referrers,
  and the Docker Registry v2 API. Tested with docker, podman, skopeo,
  crane, oras and helm.
- **Thousands of tags.** Tags and manifests live in PostgreSQL, so pushes,
  pulls and tag lists stay fast however many tags a repository has.
- **Users and robots.** People sign in with an OIDC provider. Robots and
  scripts use access tokens, or passwords from a file, which takes the
  bcrypt hashes of an htpasswd file as they are.
- **Permissions per namespace.** Pull, push, delete and admin on a prefix
  of repository names. A public namespace allows anonymous pulls.
- **Web UI.** Browse repositories and tags, manage permissions, retention,
  robots and tokens, and see who pushed and deleted what.
- **Retention.** Rules per namespace delete old tags and untagged images,
  with a dry run to check them first.
- **Several instances.** Run more than one instance behind a load
  balancer, with one database and one bucket.
- **Metrics.** Prometheus metrics and a sample Grafana dashboard.

## Try it

A demo runs at <https://shelter-demo.shl.dev>. Sign in as `demo` with the
password `demo`, in a browser or with a client, and push what you like:
whatever you make there is deleted once it is an hour old. The samples
stay, and anyone may pull those under `library/`. Everyone shares the
demo, so its requests, bandwidth and storage are limited.

```sh
printf demo | docker login shelter-demo.shl.dev --username demo --password-stdin
docker pull shelter-demo.shl.dev/library/hello-world
docker tag shelter-demo.shl.dev/library/hello-world shelter-demo.shl.dev/try/hello-world
docker push shelter-demo.shl.dev/try/hello-world
```

## Getting shelter

Each [release](https://github.com/rkivalin/shelter/releases) has `.deb`
and Arch packages and archives of the binary for x86_64 and aarch64 Linux.
The image is `cr.shl.dev/shelter`, tagged `1` for every release that an
upgrade can take without a change of setup. shelter needs PostgreSQL 15 or
later, an S3-compatible object store, and a reverse proxy that terminates
TLS. [Installing shelter](doc/install.md) goes through it all, and says
how to [build it from source](doc/install.md#from-source).

A version of shelter is `1.N`, N being the count of its commits: each
release simply has a higher number than the one before, and the `1` goes
up only for a release that needs a change of setup.
[Upgrading](doc/upgrading.md) says what an upgrade needs.

To try it on one machine, [examples/compose](examples/compose) runs the
image with PostgreSQL and an object store:

```sh
git clone https://github.com/rkivalin/shelter
cd shelter/examples/compose
./setup.sh
docker compose up --detach --wait
```

`compose.yaml` says how to log in and push from there.

## Documentation

- [Installing shelter](doc/install.md)
- [Configuration](doc/configuration.md)
- [Users, robots and permissions](doc/access.md)
- [Retention and cleanup](doc/retention.md)
- [Running in production](doc/production.md)
- [Monitoring](doc/monitoring.md)
- [Upgrading](doc/upgrading.md)
- [Moving from another registry](doc/migrating.md)
- [An isolated network](doc/isolated-network.md)
- [Design](doc/design.md)

[AGENTS.md](AGENTS.md) describes the layout of the code and how to build
and test it.

## Security

Report a vulnerability in private, as [SECURITY.md](SECURITY.md) says. Only
the newest release gets fixes.

## License

MIT. See [LICENSE](LICENSE).

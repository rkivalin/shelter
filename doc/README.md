# shelter documentation

shelter is a self-hosted OCI container registry. Blobs live in an
S3-compatible object store and everything else in PostgreSQL. Clients log
in with Docker token authentication, people sign in to its web UI through
an OIDC provider or with access tokens, and machines use robot accounts.
Permissions, visibility and retention are set per namespace in the web UI.

- [Installing shelter](install.md): what it needs, getting it, preparing
  the database and the bucket, the first admin and the first push.
- [Configuration](configuration.md): every setting, the command line,
  checking a configuration and the systemd unit.
- [Users, robots and permissions](access.md): signing in, single sign-on,
  access tokens, managed robots, namespaces and grants.
- [Retention and cleanup](retention.md): retention rules, garbage
  collection, stalled uploads, the scrub and the history.
- [Running in production](production.md): the reverse proxy, several
  instances, the database and its standby, the bucket, certificates,
  backups and restarts.
- [Monitoring](monitoring.md): health, metrics, the Grafana dashboard,
  alerts, logs and troubleshooting.
- [Upgrading](upgrading.md): versions and how to move to a new one.
- [Moving from another registry](migrating.md): access, copying the
  images and the switch.
- [An isolated network](isolated-network.md): installing shelter where
  there is no internet, and bringing images in as files.
- [Design](design.md): how shelter works and why.

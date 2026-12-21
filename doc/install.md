# Installing shelter

This guide sets up an instance of shelter on a Linux host, with its systemd
unit or from its container image, and goes as far as the first push.
[Running in production](production.md) covers what a registry that others
depend on needs on top of that.

To try shelter on one machine first, [examples/compose](../examples/compose)
runs the image with PostgreSQL and an S3-compatible object store. A script
writes the secrets and a first admin, and two commands start it all.

## What shelter needs

- **Linux on x86_64 or aarch64.** The packages and the binary need glibc
  2.34 or later, which Debian 12, Ubuntu 22.04 and their successors have.
  The image runs wherever containers do.
- **PostgreSQL 15 or later.** It holds everything but the bytes of blobs.
- **An S3-compatible object store**, with a bucket for shelter alone.
  shelter uploads large blobs in parts with the multipart API of S3, names
  the bucket in the path of its requests and counts on a listing in the
  order of the keys, as S3 lists.
- **A reverse proxy that terminates TLS.** shelter speaks plain HTTP, and
  clients such as docker refuse a registry without TLS unless it is on
  their own host or they are told it is insecure.
- **An OIDC provider**, if people are to sign in to the web UI with
  single sign-on. Without one, people and machines use access tokens, and
  robots of a file use passwords.

shelter keeps nothing on the local disk. It needs memory mostly for the
uploads in flight, about 21 MiB for each at the default settings
([`max_concurrent_uploads`](configuration.md#max_concurrent_uploads)).

## Getting shelter

Each [release](https://github.com/rkivalin/shelter/releases) has packages
for Debian, Ubuntu and Arch Linux, archives of the binary, and a
`SHA256SUMS` file signed by the maintainer.

<!-- github -->
Below, put the number of the
[latest release](https://github.com/rkivalin/shelter/releases/latest) in
place of `<version>`.
<!-- /github -->

### Debian and Ubuntu

```sh
curl -fLO https://github.com/rkivalin/shelter/releases/download/v<version>/shelter_<version>-1_amd64.deb
sudo apt install ./shelter_<version>-1_amd64.deb
```

On aarch64, the package is `shelter_<version>-1_arm64.deb`. It installs the
binary as `/usr/bin/shelter`, the systemd unit, and an example
configuration as `/etc/shelter/config.toml`. The unit stays disabled until
it is enabled, since the configuration has to be filled in first, and an
upgrade restarts it if it runs.

### Arch Linux

```sh
curl -fLO https://github.com/rkivalin/shelter/releases/download/v<version>/shelter-<version>-1-x86_64.pkg.tar.zst
sudo pacman -U shelter-<version>-1-x86_64.pkg.tar.zst
```

On aarch64, the package is `shelter-<version>-1-aarch64.pkg.tar.zst`. It
installs the same files as the `.deb`, and leaves the unit disabled too.

### The binary

`shelter-<version>-x86_64-linux.tar.gz` and
`shelter-<version>-aarch64-linux.tar.gz` hold the binary, the unit and the
example configuration. The unit runs `/usr/bin/shelter`:

```sh
curl -fLO https://github.com/rkivalin/shelter/releases/download/v<version>/shelter-<version>-x86_64-linux.tar.gz
tar -xzf shelter-<version>-x86_64-linux.tar.gz
cd shelter-<version>-x86_64-linux
sudo install -m 0755 shelter /usr/bin/shelter
sudo install -m 0644 shelter.service /etc/systemd/system/shelter.service
sudo install -d /etc/shelter
sudo install -m 0644 config.toml /etc/shelter/config.toml
sudo systemctl daemon-reload
```

### The container image

The image is `cr.shl.dev/shelter`, for amd64 and arm64:

```sh
docker pull cr.shl.dev/shelter:<version>
```

Each release is tagged with its version, with the first number of it, `1`,
and with `latest`. `1` follows every release that an upgrade can take
without a change of setup ([Upgrading](upgrading.md)).

### Checking a download

`SHA256SUMS` lists the checksums of every file of a release, and
`SHA256SUMS.asc` is its signature by the key that GitHub has for the
maintainer:

```sh
curl -fLO https://github.com/rkivalin/shelter/releases/download/v<version>/SHA256SUMS
curl -fLO https://github.com/rkivalin/shelter/releases/download/v<version>/SHA256SUMS.asc
curl -fsSL https://github.com/rkivalin.gpg | gpg --import
gpg --verify SHA256SUMS.asc SHA256SUMS
sha256sum --check --ignore-missing SHA256SUMS
```

The tags of the releases are signed with the same key.

### From source

A build needs Rust and Node.js 24 or later, which builds the web UI that
the binary embeds:

```sh
git clone https://github.com/rkivalin/shelter
cd shelter
(cd ui && npm ci && npm run build)
cargo build --release --locked
```

The binary is `target/release/shelter`, and `examples/` has the unit and
the configuration. A build from source reports the version of
`Cargo.toml`, unless `SHELTER_VERSION` in the environment of the build
names another.

## Preparing the database

shelter needs a database of its own, and a role that owns it:

```sql
CREATE ROLE shelter LOGIN PASSWORD 'a password';
CREATE DATABASE shelter OWNER shelter;
```

shelter creates its tables, and changes them after an upgrade, when it
starts. Since PostgreSQL 15, only the owner of a database may create tables
in it unless it is granted more, so the role owns the database. It needs no
other privilege and no extension.

shelter finds the database by a URL, such as
`postgres://shelter:password@db.example.com/shelter`, with the characters of
the password that a URL doesn't take percent-encoded. To have it use TLS
and check the certificate of the server against the certificates that the
system trusts, add `?sslmode=verify-full`, and
`&sslrootcert=/etc/ssl/certs/db-ca.pem` for a certificate authority of its
own. The URL must lead to the server or to a pooler that keeps a
connection for each client, and not to one that shares connections between
transactions ([The database](production.md#the-database)).

## Preparing the bucket

Create a bucket for shelter alone, and an access key that may read, write,
list and delete the objects in it, including the parts of multipart
uploads. The bucket shouldn't be readable without credentials: every blob
that shelter serves goes through its checks of access.

Give the bucket a lifecycle rule that aborts incomplete multipart uploads
after a few days. A process that is killed between starting such an upload
and recording it leaves one that only the rule finds. In the terms of the
S3 API:

```json
{
  "Rules": [
    {
      "ID": "abort-incomplete-uploads",
      "Status": "Enabled",
      "Filter": { "Prefix": "" },
      "AbortIncompleteMultipartUpload": { "DaysAfterInitiation": 7 }
    }
  ]
}
```

With the AWS command line client, that is:

```sh
aws s3api put-bucket-lifecycle-configuration --endpoint-url https://s3.example.com \
  --bucket shelter --lifecycle-configuration file://lifecycle.json
```

## Configuring shelter

The configuration is `/etc/shelter/config.toml`, and the secrets are in
files of their own next to it:

| File             | What                                                         |
| ---------------- | ------------------------------------------------------------ |
| `config.toml`    | the configuration                                            |
| `database-url`   | the URL of the database                                      |
| `s3-credentials` | the access key of the bucket, in the format of the AWS shared credentials file |
| `secret`         | at least 32 random bytes that tokens are signed with         |

Write the secrets so that only root can read them:

```sh
cd /etc/shelter
umask 077
openssl rand -base64 48 >secret
${EDITOR:-vi} database-url s3-credentials
```

`database-url` holds the URL and nothing else. `s3-credentials` holds the
key in its `default` profile:

```ini
[default]
aws_access_key_id = the id of the key
aws_secret_access_key = the secret of the key
```

In `config.toml`, set the URL that clients reach the registry at and the
object store:

```toml
listen = "127.0.0.1:5000"
external_url = "https://registry.example.com"

[database]
url_file = "database-url"

[storage]
endpoint = "https://s3.example.com"
region = "us-east-1"
bucket = "shelter"
credentials_file = "s3-credentials"

[auth]
secret_file = "secret"
```

The example configuration explains every setting in a comment, and
[Configuration](configuration.md) explains them in full. A relative path is
taken from the directory of the configuration.

Check it before the first start:

```sh
sudo shelter config-check
```

It prints nothing if the configuration and the files that it names are in
order, and the error if not. It doesn't connect to the database or the
bucket ([Checking the
configuration](configuration.md#checking-the-configuration)).

## Starting shelter

### With systemd

```sh
sudo systemctl enable --now shelter
journalctl -u shelter -f
```

The unit hands the configuration and the three secrets to shelter as
systemd credentials, so that they can stay readable by root alone. A
started shelter logs:

```
INFO shelter::db: connected to PostgreSQL version="18.1"
INFO shelter::db: the database schema is up to date schema=8
INFO shelter::server: listening address=127.0.0.1:5000
```

and `curl http://127.0.0.1:5000/healthz` answers `ok`. What goes wrong
before that is logged as an error, and shelter exits: a setting that the
configuration doesn't have or can't take, a secret file that can't be read,
a database that doesn't answer. [Monitoring](monitoring.md#troubleshooting)
lists the common ones.

A file that the configuration names and the unit doesn't load, such as the
principals file of the next section, needs a line of its own in a drop-in,
which `sudo systemctl edit shelter` opens:

```ini
[Service]
LoadCredential=principals.toml:/etc/shelter/principals.toml
```

### With the image

The image reads `/etc/shelter/config.toml`, and runs shelter as the user
65532. Keep the configuration and its secrets in a directory of their own,
owned by that user, and mount it there:

```sh
sudo chown -R 65532:65532 /srv/shelter
sudo chmod -R go= /srv/shelter
docker run --detach --name shelter --restart unless-stopped \
  --publish 127.0.0.1:5000:5000 --volume /srv/shelter:/etc/shelter:ro \
  cr.shl.dev/shelter:1
```

In a container, `listen` has to be `0.0.0.0:5000` for the published port to
reach shelter.

### Behind the reverse proxy

Point the reverse proxy for the host of `external_url` at the address of
`listen`, for every path: the web UI is served on all the paths that the
registry and its APIs leave. [The reverse
proxy](production.md#the-reverse-proxy) lists what it must and mustn't do
to requests, and how shelter learns the addresses of the clients behind it.

## The first admin

A new registry has no admin, and there are two ways to make the first one
([The first admin](access.md#the-first-admin)):

- **Without single sign-on**, the first admin is a robot of the principals
  file, with a password and the admin flag. `htpasswd`, from the tools of
  the Apache HTTP Server, hashes a password with bcrypt:

  ```sh
  htpasswd -nBC 12 admin
  ```

  It asks for the password and prints `admin:` followed by the hash, which
  goes into `/etc/shelter/principals.toml`:

  ```toml
  [[robot]]
  name = "admin"
  password_hash = "$2y$12$…"
  admin = true
  ```

  The configuration names the file with `principals_file =
  "principals.toml"` under `[auth]`, and the unit loads it with the drop-in
  above.
- **With single sign-on**, the configuration names the OIDC provider and
  the email address of the first admin, who becomes a global admin by
  signing in ([Single sign-on](access.md#single-sign-on)).

Restart shelter for a change of the configuration to take effect, once
`sudo shelter config-check` finds nothing wrong with it.

## The first namespace

A registry takes a push only to a repository that a namespace takes, and a
new one has none. Sign in to the web UI at the URL of the registry, and
create one under Namespaces. A namespace with an empty prefix is the root
namespace, which takes every name, and one with the prefix `team/` takes
`team/app`, `team/tools/cli` and the rest
([Namespaces](access.md#namespaces)).

The JSON API does the same:

```sh
curl --user admin --json '{"prefix": ""}' https://registry.example.com/api/v1/namespaces
```

## The first push

```sh
docker login registry.example.com --username admin
docker tag app registry.example.com/library/app:1
docker push registry.example.com/library/app:1
```

A global admin may push to every namespace. Everyone else needs a grant in
the namespace, and logs in with an access token rather than a password
([Access tokens](access.md#access-tokens)).

## Next

- [Users, robots and permissions](access.md): grants, access tokens,
  robots for CI and single sign-on.
- [Retention and cleanup](retention.md): retention rules, which a registry
  that gets a tag for every build needs.
- [Running in production](production.md) and [Monitoring](monitoring.md).

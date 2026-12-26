# Configuration

shelter reads its configuration from `/etc/shelter/config.toml`, or from
the file that `--config` names. The file is TOML.
[examples/config.toml](../examples/config.toml) has every setting, with
those that are optional in comments and set to their defaults.

- A key that shelter doesn't know is an error, so that a typo can't pass
  for a setting.
- Secrets are kept in files of their own, which the configuration names. A
  relative path is taken from the directory of the configuration. The
  systemd unit hands the configuration and its files to shelter as
  credentials ([Under systemd](#under-systemd)), and an image can have
  them mounted as secrets.
- The file is read once, at the start. A reload (`SIGHUP`, or
  `systemctl reload shelter`) reads the [principals
  file](#authprincipals_file) again and nothing else, and any other change
  takes a restart.
- `shelter config-check` checks the file and the files that it names
  without starting ([Checking the
  configuration](#checking-the-configuration)).
- Where several instances serve a registry, they should have the same
  settings ([Several instances](production.md#several-instances)).

A **duration** is a whole number of seconds, minutes, hours or days:
`"90s"`, `"30m"`, `"6h"`, `"2d"`, from `"1s"` to `"36500d"`. A **size**
is a whole number of `B`, `kB`, `MB`, `GB`, `KiB`, `MiB` or `GiB`, as in
`"16MiB"`: a kilobyte is 1000 bytes, and a kibibyte 1024.

A minimal configuration:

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

## The registry

### `listen`

Required. The address and the port that the registry, its APIs and its web
UI are served on, as plain HTTP behind a reverse proxy: `"127.0.0.1:5000"`,
or `"[::1]:5000"`. In a container, `"0.0.0.0:5000"`, for the published port
to reach it. The systemd unit gives shelter no capabilities, so the port
there is 1024 or above.

### `external_url`

Required. The URL that clients and browsers reach the registry at: `https`,
the host, the port if it isn't the default one, and nothing after them, as
in `"https://registry.example.com"`. shelter takes from it:

- where clients get their tokens: the token service is at `/token` under
  it, and the host and the port name the service that tokens are for;
- the host in the commands of the web UI that pull an image;
- the address that the OIDC provider sends a browser back to after a
  sign-in, `/auth/oidc/callback` under it;
- whether a browser gets its session cookie only over https, with the
  `__Host-` prefix that ties it to the host, which it does for an `https`
  URL;
- how long a repository name may be: the host, a `/` and the name together
  have at most 255 characters, as many clients require.

`http` is for development, where a browser and docker accept it on
`localhost`.

### `metrics_listen`

The address and the port that `/metrics` is served on, as in
`"127.0.0.1:9090"`. Without it, there are no metrics. The listener takes
plain HTTP, no PROXY protocol header and no credentials, so put it on an
address that only the monitoring reaches ([Monitoring](monitoring.md)).

### `trusted_proxies`

The proxies that may name the address that a request comes from, as a list
of addresses and of ranges without host bits:
`["127.0.0.1", "10.0.0.0/8", "fd00::/8"]`. Without it, a request comes
from the address of its connection. shelter limits failed logins and
anonymous requests for each address, so behind a proxy it has to know the
address of the client ([The address of a
client](production.md#the-address-of-a-client)).

### `proxy_protocol`

Whether the trusted proxies name the address in a PROXY protocol header, of
version 1 or 2, at the start of every connection, rather than in
`X-Forwarded-For`. Default: `false`. With `true`, a connection from a
trusted proxy that doesn't begin with the header is closed, so their
health checks have to send it too. It needs `trusted_proxies`.

### `max_concurrent_uploads`

The most requests that bring the bytes of a blob at a time. Default: `16`.
Each holds up to a part of the blob and 5 MiB more in memory, so about
21 MiB at the default [`part_size`](#storagepart_size). A request beyond the
limit waits for a slot, and one that waits for more than 30 seconds gets
`429` with `Retry-After`.

### `anonymous_requests_per_minute`

The most requests without credentials that one address may make to an
instance in a minute. Default: `3000`. A request for a token without
credentials, a request to the registry with such a token, and a read of the
JSON API without credentials count alike. Past the limit, the address gets
`429` until the minute is over. Each instance counts on its own: behind a
balancer that spreads the requests of an address over several instances,
divide a limit for the registry by the number of instances.

### `gc_grace`

How long garbage collection keeps a blob in a repository after it finds no
manifest that uses it, and an empty repository after its last push.
Default: `"6h"`. A client that pushes the blobs of an image and its
manifest further apart than this has to push again
([Garbage collection](retention.md#garbage-collection)).

### `upload_ttl`

How long an upload may go without taking a byte before it is ended.
Default: `"24h"`. Keep the bucket's lifecycle rule for incomplete multipart
uploads longer than this.

### `scrub_sample`

How many blobs each scrub reads back from the bucket, picked at random, to
check that their bytes still have their digest. Default: `0`, which reads
none. A scrub runs an hour after the start and daily from then on, and
reading a blob back costs its size in traffic
([The scrub](retention.md#the-scrub)).

### `content_events_ttl`

How long the history keeps an event about content: a push or a delete of a
tag, a manifest or a blob, retention's included. Without it, the history
keeps them for good ([The history](retention.md#the-history)).

### `change_events_ttl`

How long the history keeps an administrative change: one to a namespace, a
grant, the retention rules of a namespace, a principal or an access token.
Without it, the history keeps them for good. Set it longer than
`content_events_ttl` to keep a record of who changed access, for audits.

## `[database]`

### `database.url_file`

Required. A file that holds the URL of the PostgreSQL database, as in
`postgres://shelter:password@db.example.com/shelter`. `sslmode` and
`sslrootcert` in its query set up TLS ([Preparing the
database](install.md#preparing-the-database)). An unknown parameter there
is ignored. A start warns that the URL has one, and names neither the
parameter nor its value, since either can be part of a secret: a `&` or a
`?` that isn't percent-encoded in a password can make a parameter of what
follows it. shelter needs PostgreSQL 15 or later and a role that owns the
database, keeps up to 10 connections to it, and creates and migrates its
tables when it starts.

### `database.fallback_url_file`

A file that holds the URL of a database to fall back to while the database
of `url_file` doesn't answer: a hot standby of it, such as one on the host
of shelter, or the same database at another address. shelter serves pulls
from it then, answers writes with `503`, and goes back to the database of
`url_file` once it answers again
([A database to fall back to](production.md#a-database-to-fall-back-to)).

## `[storage]`

### `storage.endpoint`

Required. The URL of the S3 API of the object store, as in
`"https://s3.example.com"`. shelter names the bucket in the path of its
requests, as in `https://s3.example.com/shelter/blobs/…`.

### `storage.region`

Required. The region that requests are signed for. A store that has no
regions of its own takes the name that it is configured with, often
`"us-east-1"`.

### `storage.bucket`

Required. The bucket that holds the blobs, which belongs to this registry
alone ([The bucket](production.md#the-bucket)).

### `storage.credentials_file`

Required. A file in the format of the AWS shared credentials file, whose
`[default]` profile has the `aws_access_key_id` and the
`aws_secret_access_key` of a key that may read, write, list and delete the
objects of the bucket. Other profiles and other keys in it are ignored.

### `storage.part_size`

The size of the parts that shelter uploads a large blob in, from `"5MiB"`
to `"5115MiB"`. Default: `"16MiB"`. An upload takes at most 10 000 parts,
so the largest blob is about 10 000 times the size of a part, 156 GiB by
default, and an upload that needs more gets `413`. A larger part also
takes more memory for each upload in flight
([`max_concurrent_uploads`](#max_concurrent_uploads)).

## `[auth]`

### `auth.secret_file`

Required. A file that holds at least 32 bytes that tokens are signed with,
such as the output of `openssl rand -base64 48`. White space at its ends is
left out. Every instance of a registry has the same secret. A new secret
makes the tokens that clients hold invalid, and they get new ones at their
next request, unless the old one is
[`previous_secret_file`](#authprevious_secret_file) for a while.

### `auth.previous_secret_file`

A file that holds the secret that tokens were signed with before. Tokens
signed with it stay valid, and new ones are signed with `secret_file`, so
that instances can move to a new secret one by one
([Rotating the secret](production.md#rotating-the-secret)).

### `auth.principals_file`

A file of managed principals: robots with a name, a password hash and
optionally the admin flag. shelter reads it at the start and on `SIGHUP`
([Managed robots](access.md#managed-robots)). Without it, every managed
principal that the database has is disabled.

## `[auth.oidc]`

The OIDC provider that people sign in to the web UI with. Without the
section, there is no single sign-on ([Single
sign-on](access.md#single-sign-on)).

### `auth.oidc.issuer`

Required in the section. The issuer of the provider, spelled as the
provider spells it in its discovery document, down to a slash at its end,
as in `"https://auth.example.com"`. shelter reads the discovery document
at `/.well-known/openid-configuration` under it.

### `auth.oidc.credentials_file`

Required in the section. A file that holds a JSON object with the
`client_id` and the `client_secret` that the provider knows the registry
by:

```json
{ "client_id": "shelter", "client_secret": "the secret of the client" }
```

### `auth.oidc.bootstrap_admin`

The email address of a user who becomes a global admin by signing in, if
the provider says that the address is verified. It is compared without
regard to case, at every sign-in: for as long as the setting names a user,
that user gets the admin flag back at its next sign-in
([The first admin](access.md#the-first-admin)).

## `[ui]`

### `ui.banner`

A short text that the web UI shows at the top of every page, to everyone
who opens it, signed in or not: a notice of maintenance, as in
`"Read-only on Saturday from 10:00 to 11:00 UTC, for maintenance."`.
Without it, there is no banner. It is plain text: an `http` or `https` URL
in it becomes a link, and a line break starts a new line, as in a string
between `"""`:

```toml
[ui]
banner = """
Read-only on Saturday from 10:00 to 11:00 UTC, for maintenance.
See https://status.example.com for how it goes.
"""
```

White space at its ends is left out, and HTML or Markdown in it shows as
it is written. A new banner takes a restart.

## The command line and the environment

```
shelter [--config FILE] [--log-format text|json]
shelter config-check [--config FILE] [--log-format text|json]
```

`shelter` alone starts the server. `shelter config-check` checks the
configuration and exits ([Checking the
configuration](#checking-the-configuration)). The options go before or
after `config-check`:

- `--config FILE`, `-c FILE`: the configuration file. Default:
  `/etc/shelter/config.toml`.
- `--log-format FORMAT`: `text`, lines for people to read, or `json`, a
  JSON object on a line of its own for each event. Default: `text`, or the
  value of `SHELTER_LOG_FORMAT` in the environment. The configuration file
  can't set it, because the log starts before the file is read, to report
  what is wrong in it. In the journal, a line of text has no time and no
  level of its own ([Logs](monitoring.md#logs)).
- `--version` and `--help`.

`RUST_LOG` in the environment sets which events are logged: `info` and
above by default. `RUST_LOG=debug` logs more, and
`RUST_LOG=info,shelter::server=warn` leaves out the line that each request
logs ([Logs](monitoring.md#logs)). systemd sets `JOURNAL_STREAM` for a
service whose output goes to the journal, and when shelter's standard
error is the stream that it names, shelter writes its log for the journal,
each line with the priority of its event. It isn't meant to be set by hand.

shelter exits with 0 after a stop that it was told to make and after a
check that found nothing wrong, with 1 after an error, which it logs, and
with 2 when it can't take the command line.

## Checking the configuration

```sh
sudo shelter config-check
```

reads the configuration as a start does and exits, without listening,
connecting to anything or writing anything. It exits with 0 if a start
would take the configuration, and prints nothing then but the warnings
that a start would log, such as one of an unknown parameter in the URL of
a database. Else it logs the error that a start would, and exits with 1:

```
ERROR shelter: reading /etc/shelter/secret: No such file or directory (os error 2)
```

It checks:

- the configuration file: that it is TOML, that shelter knows every key,
  that the required ones are there and that each has a value that it
  takes;
- the files that the configuration names, which it reads as a start does:
  the URLs of the databases, the access key of the bucket, the secrets that
  tokens are signed with, the principals file with its password hashes, and
  the credentials for the OIDC provider. It takes them from where the
  configuration says, so it needs to be allowed to read them: `sudo`, as
  in `/etc/shelter` only root may.

An exit with 0 doesn't say that shelter will start. These show at a start
only:

- a database that can't be reached, refuses the role or is too old, a
  certificate that its URL names in `sslrootcert`, and migrations that
  fail;
- a robot of the principals file whose name another principal of the
  registry has;
- an address that shelter can't listen on, such as one in use.

And these don't keep shelter from starting, but show once they are used: an
object store that doesn't answer, a bucket that isn't there, an access key
that is refused, and an OIDC provider that can't be reached.

Run from a shell, it doesn't see what the systemd unit sees. A file that
is in `/etc/shelter` but has no `LoadCredential=` line passes the check,
and the unit doesn't start without the line. And a file that the unit
loads from elsewhere, or encrypted, is missing for the check. To check with
the credentials of a unit, run it in one, with the `LoadCredential=` and
`LoadCredentialEncrypted=` lines of `systemctl cat shelter` as properties:

```sh
sudo systemd-run --pipe --wait --quiet \
  --property=LoadCredential=config.toml:/etc/shelter/config.toml \
  --property=LoadCredential=database-url:/etc/shelter/database-url \
  --property=LoadCredential=s3-credentials:/etc/shelter/s3-credentials \
  --property=LoadCredentialEncrypted=secret:/etc/shelter/secret.cred \
  /usr/bin/shelter --config '${CREDENTIALS_DIRECTORY}/config.toml' config-check
```

With the image, the check takes the mount of the container that serves:

```sh
docker run --rm --volume /srv/shelter:/etc/shelter:ro \
  cr.shl.dev/shelter:1 config-check
```

## Under systemd

The unit, `shelter.service`, runs shelter as a user of its own that
exists only while it runs, and with as few privileges as it can. It can't
read `/etc/shelter`, which only root needs to read. Instead, systemd hands
it the configuration and the files that the configuration names as
credentials: copies that only the service can read, in a directory of
their own, `$CREDENTIALS_DIRECTORY`. shelter reads the configuration from
there, and finds the files there too, since a credential keeps the name of
its file and the configuration names its files relative to its own
directory.

The unit loads `config.toml`, `database-url`, `s3-credentials` and
`secret`. A file that the configuration adds needs a line of its own in a
drop-in, which `systemctl edit shelter` opens:

```ini
[Service]
LoadCredential=principals.toml:/etc/shelter/principals.toml
LoadCredential=oidc-credentials.json:/etc/shelter/oidc-credentials.json
LoadCredential=secret.previous:/etc/shelter/secret.previous
LoadCredential=database-url.fallback:/etc/shelter/database-url.fallback
```

A line for a name that the unit loads already takes the place of the
unit's line, so a drop-in can load that file from elsewhere too. With
`LoadCredentialEncrypted=`, a file can be encrypted for the host with
`systemd-creds encrypt`, which has to be given the name of the credential:

```sh
systemd-creds encrypt --name=secret /etc/shelter/secret /etc/shelter/secret.cred
```

```ini
[Service]
LoadCredentialEncrypted=secret:/etc/shelter/secret.cred
```

A reload reads the principals file again. From systemd 260 on, the unit
copies the credentials anew before it, so a reload takes a new principals
file. Before 260, it takes a restart.

For a JSON log, a drop-in sets `SHELTER_LOG_FORMAT`:

```ini
[Service]
Environment=SHELTER_LOG_FORMAT=json
```

# Running in production

[Installing shelter](install.md) gets a registry running. This page covers
what a registry that others depend on needs on top of that.

## The reverse proxy

shelter speaks plain HTTP, and a reverse proxy in front of it terminates
TLS for the host of [`external_url`](configuration.md#external_url). The
proxy:

- **passes every path on to shelter.** The registry is under `/v2/` and
  `/token`, but the web UI is served on every path that the registry and
  the APIs leave, and it signs in under `/auth/`.
- **takes request bodies of any size.** A client may send a whole blob in
  one request, and a blob can be as large as 10 000 parts
  ([`part_size`](configuration.md#storagepart_size)).
- **passes request bodies on as they arrive**, rather than buffering each
  whole before it sends it on. shelter uploads a large blob to the bucket in
  parts while it arrives, and checks the digest as it goes. A proxy that
  buffers needs room for the largest blob, and makes each push wait twice.
- **doesn't limit how long a request takes.** A push or a pull takes as
  long as the client needs for its blob. A limit of a few minutes on the
  time between two reads or writes is fine. A shorter one can cut off a
  push, as shelter may take a while to complete the upload of a large blob
  in the bucket.
- **passes on the headers of requests and answers as they are**, such as
  `Authorization`, `WWW-Authenticate`, `Location` and `Range`. It mustn't
  loosen the security headers of the web UI, such as its content security
  policy.
- **tells shelter the address of the client** (next section).

A proxy that caches may store the blobs of public namespaces and nothing
else ([A cache in front of shelter](#a-cache-in-front-of-shelter)).

For its health checks, the proxy asks `/healthz`, which answers `ok` while
shelter serves requests ([Health](monitoring.md#health)).

## The address of a client

shelter limits failed logins and anonymous requests for each address
([Failed logins](access.md#failed-logins)). Behind a proxy, every
connection comes from the proxy, so without more every client shares the
limits of one address: one client that sends a wrong password 10 times
locks every client out of logging in for a minute.

[`trusted_proxies`](configuration.md#trusted_proxies) lists the proxies
whose word shelter takes for the address of a client:

```toml
trusted_proxies = ["127.0.0.1", "10.0.1.0/24"]
```

A trusted proxy adds the address that a request came from to the end of
`X-Forwarded-For`, and the client is the last address there that isn't a
trusted proxy's, so list every proxy that a request goes through. What a
client wrote into the header itself is never looked at, and the header of a
connection from anywhere else is ignored. The limits count an IPv6 address
as its `/64`.

A proxy that passes on TCP connections, rather than HTTP requests, names
the client in a PROXY protocol header instead, with
[`proxy_protocol = true`](configuration.md#proxy_protocol).

## Several instances

Any number of instances can serve one registry from behind a balancer. They
keep no state of their own, so the balancer needs no sticky sessions. The
instances have:

- the same database and the same bucket;
- the same [secret](configuration.md#authsecret_file), as each checks the
  tokens that the others issue;
- the same principals file and OIDC provider;
- the same settings.

Each instance limits the anonymous requests that it serves on its own
([`anonymous_requests_per_minute`](configuration.md#anonymous_requests_per_minute)),
and has metrics of its own, which the dashboard adds up
([Monitoring](monitoring.md)).

## The database

shelter keeps up to 10 connections to its database, and as many to a
database to fall back to. The URL leads to the server itself, or to a pooler
that keeps a connection for each client. A pooler that shares connections
between transactions breaks the lock that shelter migrates under.

shelter migrates the database when it starts. Instances can start together:
the others wait for the first ([Upgrading](upgrading.md)).

### A read-only database

shelter writes nothing to serve a pull. So on a database that is
read-only, such as a hot standby, it serves pulls and issues tokens, and it
answers what would write with `503`: a push, a delete, a sign-in, a change
in the web UI, which says that the registry is read-only for now. The
background jobs wait for the database to take writes again. Nothing has to
be configured for it.

Point the URL of the database at an address that follows the primary, such
as a name that moves with a failover, and shelter follows it. Where the
primary can be out of reach while a standby nearby still answers, shelter
can turn to the standby itself ([A database to fall back
to](#a-database-to-fall-back-to)).

shelter starts on a read-only database whose schema is up to date, but it
can't migrate one, so upgrade it while the primary takes writes.

## The bucket

shelter keeps one copy of each blob, so the bucket is as durable as the
store makes it. Give each registry a bucket of its own: the objects in it
belong to one database, and the scrub of a registry deletes the objects that
its database doesn't know. A registry started with the bucket of another
and a database of its own, an empty one included, deletes the other
registry's blobs at its first scrub, an hour after it starts: all those
older than a day. A registry whose own database gives way to an empty one
loses its blobs the same way, and one whose database gives way to an old
backup loses those pushed since ([Backups](#backups)).

[Preparing the bucket](install.md#preparing-the-bucket) says what its access
key has to be allowed, and has the lifecycle rule that it needs.

A quota on the bucket, where the store has them, bounds what pushes can
take: a push over it fails ([Troubleshooting](monitoring.md#clients)).
Deleting images makes room only once garbage collection has deleted their
blobs, hours later
([Garbage collection](retention.md#garbage-collection)).

## Certificates

shelter checks the certificates of the object store and of the OIDC
provider against the certificates that the system trusts, and the
database's too with `sslmode=verify-full`. If an authority of your own
signs them, add its certificate to those of the system, and restart
shelter:

- on Debian and Ubuntu, copy it as a `.crt` file into
  `/usr/local/share/ca-certificates` and run `update-ca-certificates`;
- on Arch Linux, run `trust anchor --store` with it.

`SSL_CERT_FILE` in the environment names a file of PEM certificates that
shelter trusts instead of the system's, and `SSL_CERT_DIR` a directory of
them. The image trusts only the public authorities: put the authority's
certificate beside its configuration, as `ca.pem`, and name it there:

```yaml
services:
  shelter:
    environment:
      SSL_CERT_FILE: /etc/shelter/ca.pem
```

## Backups

The database holds everything but the bytes of the blobs: the names of
repositories and tags, the manifests, the principals, the grants, the rules
and the history. Without it, the bucket is a pile of unnamed objects. Back
it up as a database that matters, continuously or at least daily. The
configuration in `/etc/shelter` is worth keeping too, though each of its
secrets can be made anew.

After a database is restored from a backup, the database and the bucket
disagree:

- Blobs pushed after the backup have objects but no rows. Their manifests
  and tags are gone too, so the images have to be pushed again, and the
  scrub deletes the objects once they are a day old.
- Blobs that garbage collection deleted after the backup have rows but no
  objects. The manifests that use them can't be pulled, and the scrub logs
  them as missing. A bucket that keeps deleted objects for longer than the
  age of the backup, with versions that a lifecycle rule expires, allows
  them to be restored with the database.

## Rotating the secret

A new [secret](configuration.md#authsecret_file) makes the tokens that
clients hold invalid, and clients get new ones at their next request. With
one instance, write the new secret and restart it. With several, the
instances that still have the old secret would refuse the tokens of those
that have the new one, so the old one stays valid for a while:

1. Copy `secret` to `secret.previous`, write the new secret to `secret`,
   and add `previous_secret_file = "secret.previous"` to `[auth]`, with its
   `LoadCredential=` line under systemd.
2. Restart the instances one by one.
3. Once 5 minutes have passed since the last restart, the tokens of the old
   secret have expired: remove `previous_secret_file` and its file, and
   restart the instances again when it suits.

## Stopping and restarting

On `SIGTERM` or `SIGINT`, shelter stops taking connections and gives the
requests in flight up to 30 seconds to finish. A push that takes longer is
cut off, and its client can push again.

A reload, `systemctl reload shelter`, reads the principals file again. Any
other change of the configuration takes a restart. Restart several
instances one at a time, each once the one before it serves again. Before
either, check the configuration while shelter goes on serving ([Checking
the configuration](configuration.md#checking-the-configuration)).

## Resources

- **Memory**: mostly the uploads in flight, each up to a part of its blob
  and 5 MiB more, about 21 MiB at the default settings. With the default
  [`max_concurrent_uploads`](configuration.md#max_concurrent_uploads) of 16,
  that is about 340 MiB at most.
- **Processor**: hashing the bytes of every upload, and the hashes of the
  passwords of managed robots.
- **Network**: every blob passes through shelter, both ways.
- **Disk**: none. shelter writes nothing to the local disk.

## Advanced

### A database to fall back to

[`fallback_url_file`](configuration.md#databasefallback_url_file) names a
standby that shelter turns to while the primary doesn't answer, such as one
on the host of an instance:

```toml
[database]
url_file = "database-url"
fallback_url_file = "database-url.fallback"
```

shelter uses the primary for as long as it answers, reads included, so a
pull right after a push never misses the push to the lag of the standby.
Every 2 seconds, it asks the primary whether it answers, and gives it 5
seconds to. While it doesn't, requests and jobs go to the fallback, as to a
read-only database, and once it answers again they go back to it at once.
A primary that answers with an error, such as a password that it refuses,
is an error, not a reason to fall back.

- Each instance decides for itself, logs a warning when it turns to the
  fallback, and reports it in its metrics.
- An instance starts on the fallback if the primary doesn't answer when it
  starts, and the fallback's schema is up to date.

Under systemd, the file needs a `LoadCredential=` line in a drop-in
([Under systemd](configuration.md#under-systemd)).

### A cache in front of shelter

A cache in front of shelter may store the blobs of public namespaces, which
their answers allow for a year, if it leaves the bearer token out of its
key. The blobs of private namespaces are marked `private`, and a cache must
not store the other answers of the registry.

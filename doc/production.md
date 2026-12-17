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
- **doesn't limit how long a request takes.** A push takes as long as the
  client needs to send its blob, and a pull as long as the client needs to
  read it. A limit on the time between two reads or writes of a few
  minutes is fine: shelter ends a request whose body stops arriving for 60
  seconds itself, and once the last byte of a large blob is in, it may take
  a while to complete its upload in the bucket.
- **passes on the headers of requests and answers as they are**, those
  that clients depend on included: `Authorization`, `WWW-Authenticate`,
  `Location`, `Range`, `Content-Range`, `Docker-Content-Digest` and
  `Docker-Distribution-API-Version`.
- **leaves the security headers of the web UI alone.** Its pages carry a
  content security policy, and its answers refuse framing, content
  sniffing and referrers to other sites. A proxy that adds a policy of its
  own must not loosen it.
- **tells shelter the address of the client** (next section).

A cache in front of shelter may store the blobs of public namespaces, which
their answers allow for a year, if it leaves the bearer token out of its
key. The blobs of private namespaces are marked `private`, and a cache must
not store the other answers of the registry.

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

A trusted proxy names the client as the last address of `X-Forwarded-For`,
which it appends to what the request had. If that address is a trusted
proxy too, the one before it counts, and so on: the client is the last
address that isn't a proxy's. What a client wrote into the header itself is
never looked at, and the header of a connection from anywhere else is
ignored.

A proxy that passes on TCP connections, rather than HTTP requests, names
the client in a PROXY protocol header instead, of version 1 or 2, with
[`proxy_protocol = true`](configuration.md#proxy_protocol). Every
connection from a trusted proxy must then begin with the header, its health
checks included, and one that doesn't is closed.

An IPv6 address counts as its `/64`, which is what a client usually has to
itself.

## Several instances

Any number of instances can serve one registry from behind a balancer. They
keep no state of their own: an upload is a row in the database, and any
instance takes its next request, so the balancer needs no sticky sessions.
The instances have:

- the same database and the same bucket;
- the same [secret](configuration.md#authsecret_file), as each checks the
  tokens that the others issue;
- the same principals file and OIDC provider;
- the same settings. Where the limits of the history differ, the shortest
  wins.

Every instance runs every background job, and they coordinate through the
database ([Retention and cleanup](retention.md)). Each runs its own scrub.
Failed logins are counted together, but each instance limits the anonymous
requests that it serves on its own: divide
[`anonymous_requests_per_minute`](configuration.md#anonymous_requests_per_minute)
for the registry by the number of instances. Each instance has metrics of
its own, which the dashboard adds up ([Monitoring](monitoring.md)).

## The database

shelter keeps up to 10 connections to its database, and as many to a
database to fall back to. The URL leads to the server itself, or to a pooler
that keeps a connection for each client. A pooler that shares connections
between transactions breaks the lock that shelter migrates under.

When it starts, shelter migrates the database to its version under a lock,
so instances can start together: the others wait for the first. It doesn't
start on a database that a newer version has migrated
([Upgrading](upgrading.md)).

### A read-only database

shelter writes nothing to serve a pull. So on a database that is
read-only, such as a hot standby, it serves pulls and issues tokens, and it
answers what would write with `503`: a push, a delete, a sign-in, a change
in the web UI, which says that the registry is read-only for now. The
background jobs wait for the database to take writes again. Nothing has to
be configured for it.

Point the URL of the database at an address that follows the primary, such
as a name that moves with a failover, and shelter follows it. When the
address comes to lead to another server, the connections to the old one
break and are opened again; for an old server that stays up, as a standby
does, no connection is used for more than 5 minutes.

shelter starts on a read-only database whose schema is up to date, but it
can't migrate one, so upgrade it while the primary takes writes.

### A database to fall back to

Where the primary can be out of reach while a standby nearby still
answers, such as one on the host of an instance,
[`fallback_url_file`](configuration.md#databasefallback_url_file) names it:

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
- A request that began on the primary isn't taken over by the fallback: it
  fails, and its client tries again. If the host of the primary went away
  without closing its connections, such a request waits until the
  operating system gives up on its connection, which can take many
  minutes.

Under systemd, the file needs a `LoadCredential=` line in a drop-in
([Under systemd](configuration.md#under-systemd)).

## The bucket

shelter keeps one copy of each blob, so the bucket is as durable as the
store makes it. Give each registry a bucket of its own: the objects in it
belong to one database, and the scrub of a registry deletes the objects that
its database doesn't know. A registry started with the bucket of another
and a database of its own, an empty one included, deletes the other
registry's blobs at its first scrub, an hour after it starts: all those
older than a day.

The access key needs to read, write, list and delete objects, and to run
multipart uploads. shelter deletes objects one at a time, not in batches,
and doesn't need the bucket to keep versions. The bucket's lifecycle rule
for incomplete multipart uploads is in [Preparing the
bucket](install.md#preparing-the-bucket).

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
requests in flight up to 30 seconds to finish. A second `SIGTERM` or
`SIGINT` ends that wait at once. The unit gives it 45 seconds before it is
killed; `systemctl kill shelter` twice stops it at once.

An upload that a stop cuts off keeps what it had stored. Its client can go
on with it once the claim of the cut-off request has run out, which takes
up to 30 seconds; until then it gets `409`. Most clients start the blob
over instead, which works too.

A reload, `systemctl reload shelter`, reads the principals file again. Any
other change of the configuration takes a restart. Restart several
instances one at a time, each once the one before it serves again.

## Resources

- **Memory**: mostly the uploads in flight, each up to a part of its blob
  and 5 MiB more, about 21 MiB at the default settings. With the default
  [`max_concurrent_uploads`](configuration.md#max_concurrent_uploads) of 16,
  that is about 340 MiB at most.
- **Processor**: hashing the bytes of every upload, and the hashes of the
  passwords of managed robots.
- **Network**: every blob passes through shelter, both ways.
- **Disk**: none. shelter writes nothing to the local disk.

# shelter: design

shelter is a self-hosted OCI Distribution registry. Blobs live in an
S3-compatible object store and everything else in PostgreSQL. Three things
set it apart:

- **Cost doesn't grow with the repository.** A registry that keeps a
  repository's state as index files in the object store reads or rewrites
  them on every blob `HEAD` and manifest push, and a repository that gets a
  tag per commit slides into timeouts. Here each of those operations is an
  indexed lookup.
- **Access control is data.** Users, robots, permissions, visibility and
  retention are rows, edited in the UI or through the API. No change needs a
  config edit and a restart.
- **All state is in two places.** PostgreSQL and the bucket hold everything,
  uploads in flight included. An instance can be restarted, replaced or run
  beside another, and a question about the registry is a SQL query away.

## 1. Goals and non-goals

Goals:

- OCI Distribution Spec v1.1 (including the Referrers API) and Docker Registry
  v2 compatibility, good enough for docker, containerd, podman/buildah, skopeo,
  crane, helm and oras.
- Repository operations whose cost doesn't grow with the number of tags or
  manifests in a repository.
- Users from an OIDC provider, robot accounts for machines, access tokens for
  `docker login`, and anonymous pull on public namespaces. OIDC is optional:
  without it the registry is run with tokens alone.
- Permissions, visibility and retention live in the database and are edited
  from the UI. The config file holds what the process needs to start, and
  the limits and periods of the registry as a whole.
- shelter keeps nothing on local disk, and nothing in memory that another
  instance would need. Durability is that of the database and the object
  store, and several instances can serve the same registry.
- Retention and garbage collection run while the registry serves pushes and
  pulls.
- A registry can't be installed from itself, so shelter ships as distribution
  packages with a systemd unit as well as a container image.

Non-goals, for now:

- Docker schema1 manifests (rejected).
- Pull-through caching or mirroring of other registries.
- Vulnerability scanning and signature verification. Signatures are stored and
  served through Referrers but not checked.
- Storage other than an S3-compatible object store. Uploads are built on S3
  multipart semantics (§5).
- Terminating TLS. shelter speaks HTTP behind a reverse proxy.

## 2. Architecture

```
 docker / podman / CI ──https──▶ reverse proxy (TLS)
                                       │
                                       ▼
                             shelter (one or more)
                     ┌─────────────────┼─────────────────┐
                     ▼                 ▼                 ▼
                PostgreSQL       S3-compatible      OIDC provider
                                 object store     (UI login, optional)
```

A single Rust binary (`axum` + `tokio`) serves:

| Path        | What                                                      |
| ----------- | --------------------------------------------------------- |
| `/v2/…`     | the Distribution API                                      |
| `/token`    | the Docker token endpoint                                 |
| `/api/v1/…` | JSON API for the UI and automation                        |
| `/auth/…`   | sign-in, OIDC callback and sign-out for the UI            |
| `/`         | the SvelteKit UI, static build embedded in the binary: every path that no other row takes |
| `/healthz`  | liveness, for the reverse proxy                           |

`/metrics` (Prometheus) is served on a second listener that is off unless
configured, so it is never exposed by accident (§10.2).

Crates: `axum`, `sqlx` (PostgreSQL, compile-time-checked queries),
`object_store` (S3, through its `MultipartStore` interface), `sha2`,
`jsonwebtoken`, `openidconnect`, `rust-embed`, and `argon2` and `bcrypt`
for managed credentials (§7.1).

## 3. Data model

PostgreSQL is the source of truth for everything except blob bytes. The
bucket holds opaque objects. Without the database it's a pile of unnamed
bytes, so the database backups matter as much as the object store's
durability.

```sql
-- content
blobs          (digest PK, size, storage_key, created_at)
repos          (id PK, name UNIQUE, namespace_id, description, created_at,
                last_push_at)
repo_blobs     (repo_id, digest REFERENCES blobs, linked_at, orphaned_at NULL,
                PRIMARY KEY (repo_id, digest))
manifests      (repo_id, digest, media_type, artifact_type NULL,
                subject NULL, size, raw BYTEA, pushed_at,
                PRIMARY KEY (repo_id, digest))
manifest_blobs (repo_id, manifest, blob,
                (repo_id, manifest) REFERENCES manifests ON DELETE CASCADE,
                (repo_id, blob)     REFERENCES repo_blobs)
manifest_children
               (repo_id, parent, child,
                (repo_id, parent)   REFERENCES manifests ON DELETE CASCADE,
                (repo_id, child)    REFERENCES manifests)
tags           (repo_id, name, manifest, pushed_at,
                PRIMARY KEY (repo_id, name),
                (repo_id, manifest) REFERENCES manifests)

-- access
namespaces     (id PK, prefix UNIQUE, visibility,   -- 'private' | 'public'
                created_at)
principals     (id PK, kind, name UNIQUE, oidc_sub UNIQUE NULL,
                admin, disabled, managed,           -- kind: 'user' | 'robot'
                created_at)
tokens         (id PK, principal_id, name, hash UNIQUE, created_at,
                expires_at NULL, last_used_at NULL,
                UNIQUE (principal_id, name))
grants         (namespace_id, principal_id,
                perms TEXT[],                       -- pull|push|delete|admin
                PRIMARY KEY (namespace_id, principal_id))
retention      (namespace_id PK, rules JSONB)
sessions       (hash PK, principal_id, token_id NULL,   -- UI sign-ins
                created_at, expires_at)
login_failures (kind, key, since, count,            -- kind: 'source' | 'name'
                PRIMARY KEY (kind, key))            -- §7.4

-- uploads, deletion, history
uploads        (id PK, repo_id, algorithm, size, hash_state,
                multipart_key NULL, multipart_id NULL, rest_key NULL,
                claim NULL, claimed_until NULL, started_at, updated_at)
upload_parts   (upload_id, number, part_id, size,
                PRIMARY KEY (upload_id, number))
deletions      (storage_key PK, enqueued_at)   -- objects to delete after commit
events         (id PK, at, actor NULL, kind, repo NULL, tag NULL, digest NULL,
                detail JSONB)
```

Notes:

- **Blob storage is content-addressed in the database, not in the bucket.**
  An object is written once under a fresh UUID key (`blobs/<uuid>`), and
  `blobs.storage_key` maps the digest to that key. Nothing is copied or
  renamed when an upload finishes. If a finished upload's digest already
  exists, the new object is queued for deletion and the existing one is kept.
- **Blobs belong to repositories.** Knowing a digest doesn't grant access to
  it. A blob is servable from repo R only when `(R, digest)` is in
  `repo_blobs`, so cross-repository mount checks pull permission on the source
  repository. The bytes are deduplicated globally.
- **Manifests belong to repositories too**, bytes included. The same manifest
  pushed to two repositories is stored twice. Manifests are small, and in
  exchange every manifest query is scoped by `repo_id`, deleting a repository
  is deleting its rows, and there is no shared manifest whose last reference
  has to be found.
- **Manifests are stored as raw bytes.** Their digest is over exactly what the
  client sent, so they're never re-serialized, and fields shelter doesn't know
  survive. Indexed fields (`media_type`, `artifact_type`, `subject`,
  references) are extracted at push time. Beyond them shelter reads only
  the annotations of a manifest, when it lists it as a referrer, and the
  platforms that an index lists, which the UI shows (§9): it has no model
  of the image spec for a manifest to fall short of. `artifact_type`
  is the type the Referrers API reports: the manifest's `artifactType`, or
  else the media type of an image manifest's config. Manifests are capped
  at 4 MiB, the size the spec asks registries to accept, and a larger one
  gets `413`.
- **Foreign keys carry the invariants.** The three things that keep content
  alive are references the database enforces: a tag points at a manifest, an
  index lists a child manifest, and a manifest uses a blob linked in its
  repository (`manifest_blobs → repo_blobs → blobs`). None of those
  references cascades, so retention and garbage collection cannot remove
  something that is still needed: the delete fails. Only an explicit API
  delete removes the references first. The `CASCADE` in the schema runs the
  other way: a manifest's own reference rows go with it.
- **A repository keeps its namespace.** `repos.namespace_id` is a
  reference of the same kind: a namespace can't go while a repository
  names it (§7.2). What belongs to a namespace or a principal goes with
  it: a namespace's grants and retention rules, and a principal's tokens,
  grants and sessions. A session goes with the token that signed it in,
  too.
- **Names sort by bytes.** `repos.name` and `tags.name` use the `C`
  collation. Byte order is what the reference implementation produces for
  tag lists and one of the two orders the spec allows, and it makes
  `n`/`last` pagination and prefix matches plain index range scans whatever
  the database's locale is. Listing tags costs the same whether a repo has
  10 tags or 50 000, and so does the UI's list of them by push time, which
  an index on `(repo_id, pushed_at, name)` keeps in order.
- **A repository has a description**, a plain text that whoever may push to
  it sets (§9) and that is never read from an image. The empty text is none.
  It goes with the row of the repository, whether a request deletes that or
  GC removes it, and a delete that has to leave the row takes it too (§9). So
  a push to a repository that was deleted starts without one.
- **Digests are text** with their algorithm prefix. `sha256` and `sha512` are
  accepted, in lower-case hex only, and check constraints keep any other
  spelling out. Digests and storage keys use the `C` collation as names do:
  they are compared as bytes, whatever the database's locale is.
- **`events` is the history.** Pushes, deletes, retention runs and
  administrative changes append a row in the transaction that makes the
  change. The UI's activity page reads it, and it is the outbox that webhooks
  will later be delivered from. A push is recorded by its tag: every push and
  every delete of a tag appends a row (`tag.push`, `tag.delete`), so the
  history of a tag is complete, and a manifest pushed by digest alone appends
  none. A manifest or a blob deleted through the API appends one too
  (`manifest.delete`, `blob.delete`). The actor is the name of the principal
  who made the change. A manifest that the JSON API deletes along with the
  one that was named (§9) names that one in `detail`: `{"with": "sha256:…"}`.
  The tags and the manifests that go with their repository have
  `{"with": "repository"}` there, and the last event of such a delete is the
  one of the repository, `repository.delete`, with what the request deleted
  in `detail`: `{"tags": 2, "manifests": 6}`. Without it the delete is still
  running or didn't reach its end (§9). A repository that GC removes
  appends nothing. What retention deletes appends the rows of a delete
  through the API, with no actor and a `detail` that names retention (§8.1).
  An administrative change is named after what it changed, as in
  `namespace.create`, `grant.set`, `retention.set`, `principal.update` or
  `token.delete`, and `detail` says which one and how. A token itself is
  never part of an event. A new description of a repository is such a change
  too, `repository.update`, and the only one that names a repository as the
  events about content do. Its `detail` is the new text,
  `{"description": "…"}`, empty when the description was removed. An index
  on `(repo, id)` lists the events of a repository. The history is kept for
  good, unless the config file says for how long (§8.4).

## 4. Distribution API

| Method          | Endpoint                                        |
| --------------- | ----------------------------------------------- |
| GET             | `/v2/` (auth probe)                             |
| GET/HEAD        | `/v2/<name>/manifests/<tag-or-digest>`          |
| PUT/DELETE      | `/v2/<name>/manifests/<tag-or-digest>`          |
| GET/HEAD        | `/v2/<name>/blobs/<digest>` (with `Range`)      |
| DELETE          | `/v2/<name>/blobs/<digest>`                     |
| POST            | `/v2/<name>/blobs/uploads/` (`?digest=`, `?mount=&from=`, `?digest-algorithm=`) |
| PATCH/PUT/GET/DELETE | `/v2/<name>/blobs/uploads/<id>`            |
| GET             | `/v2/<name>/tags/list?n=&last=`                 |
| GET             | `/v2/<name>/referrers/<digest>?artifactType=`   |
| GET             | `/v2/_catalog?n=&last=` (filtered by pull permission) |

Details that clients actually depend on:

- Send `Docker-Content-Digest` on every manifest and blob response, and
  `Docker-Distribution-API-Version: registry/2.0` on every response under
  `/v2/`, as the reference implementation does.
- Manifest `GET` negotiates on `Accept`. A manifest is stored in one media type
  and only ever served as that type; there's no conversion. Return
  `MANIFEST_UNKNOWN` (404) when the stored type isn't acceptable. A request
  with no `Accept`, or with `*/*` or `application/*`, accepts any type, and
  a type listed with `q=0` is not acceptable.
- Manifest `PUT` takes OCI image manifests and indexes and Docker schema2
  manifests and manifest lists. The `Content-Type` must agree with the
  manifest's `mediaType` when it has one, and names the type when it has
  none. Every `layer`/`config` blob and every index child manifest must be
  in the repo, or the answer is `MANIFEST_BLOB_UNKNOWN`. The exceptions are
  layers with non-distributable media types and `urls`, which are recorded
  only when present, and `subject`, which may name a manifest that doesn't
  exist yet. If the manifest has a `subject`, the response carries
  `OCI-Subject`.
- A manifest must have the shape of its type, or it is `MANIFEST_INVALID`:
  an image manifest lists no `manifests`, and an index has no `config` and
  no `layers`. Otherwise one document could be an image to one client and
  an index to another. An artifact type with a NUL character is refused the
  same way, because PostgreSQL has no text for it.
- A push by tag stores the manifest under its SHA-256 digest. A push by
  digest hashes with the algorithm of that digest, and the body must match
  it. Either way the `Location` names the manifest by digest. The spec's
  optional `?tag=` parameters on a push by digest are ignored: the response
  has no `OCI-Tag`, so the client pushes its tags one by one.
- Deleting a manifest by digest also deletes the tags that point at it, and
  the reference rows of the indexes that list it. Deleting by tag deletes
  only the tag. Deleting a blob removes it from the repository, along with
  the reference rows of manifests that used it. All three take effect at
  once. An index that lost a manifest, and a manifest that lost a blob, are
  still served, and get their references back when they are pushed again.
  The manifests that a deleted index listed stay, and so do the referrers
  of a deleted subject: only the JSON API deletes them along with it (§9).
  The blobs of a deleted manifest stay in the repository, and the bytes of
  a deleted blob in the store: garbage collection removes both once
  nothing uses them (§8.2).
- A blob that the repository doesn't have is `BLOB_UNKNOWN`, and a manifest
  or a tag is `MANIFEST_UNKNOWN`, whether or not anything was ever pushed
  under the repository's name. Only the tag list tells the two apart: it
  is `NAME_UNKNOWN` for a repository that doesn't exist. A repository
  exists from the first upload or push to it until garbage collection
  removes it (§8.2) or the JSON API deletes it (§9).
- Tag lists and the catalog are in byte order and paginate with `n` and
  `last`. A page has at most 10 000 entries, also when the request names
  no `n`, and carries a `Link` header with `rel="next"` when there is
  more. skopeo, podman, crane, oras and regclient follow it whether or not
  they sent an `n`. `last` is a position in the list: it has to be a tag
  or a repository name, but needn't be one that exists. An `n` that isn't
  a number gets `PAGINATION_NUMBER_INVALID`, the reference
  implementation's code, because the spec has none. The catalog lists the
  repositories that exist, with or without tags.
- Referrers are per repository. The response is an image index of
  descriptors, in the order of their digests, that carry the referrer's
  `artifactType` and annotations. Annotations that aren't an object of
  strings are left out: a Go client would fail on the whole list. An
  `artifactType` filter is applied and announced in `OCI-Filters-Applied`,
  and several of them list the referrers of any of the types. No referrers
  is an empty index, never a 404, whether or not the repository exists and
  has the subject.
- A list of referrers is at most as large as a manifest, 4 MiB, because
  oras reads no more of it. When the referrers don't fit, a `Link` header
  names the next page. go-containerregistry, which crane uses, reads the
  first page only.
- Upload `Location` headers are absolute paths with the session id. `Range`
  headers report `0-<offset-1>`, and `0-0` for a session with no bytes yet:
  docker refuses a range that ends before it starts. The `POST` response
  carries `OCI-Chunk-Min-Length` (§5.2).
- A request can be refused while its body is still on its way: a chunk out
  of order, an upload that doesn't exist. The answer goes out at once, with
  `Connection: close` on HTTP/1, and the connection then discards what the
  client still sends for a few seconds before it closes. Closed at once, it
  would be reset, and Go's HTTP client, which docker, containerd and podman
  use, reports the write that failed and not the answer.
- Error bodies use the spec's `{"errors":[{code,message,detail}]}` shape and
  codes (`BLOB_UNKNOWN`, `DIGEST_INVALID`, `NAME_UNKNOWN`, `DENIED`, …). A
  failure of shelter itself is a `500` with `UNKNOWN`, the reference
  implementation's code for it, because the spec has none.
- A write that the object store refuses with `403` is answered with `403`
  and `DENIED`: the registry's storage refused the upload, and may be full.
  Some stores refuse a write that would take a bucket over its quota that
  way, and registries with quotas answer a push over one with `DENIED`
  too. docker then shows the message and gives up, where it tries a `500`
  five times, sending the blob each time. S3 answers a key that may not
  write with the same `403`, so the message only says that the storage may
  be full. The store's own message, which can name the access key, goes to
  the log. The upload session ends with the request (§5.3).
- The store's answer to a large write can get lost: a store that refuses it
  from its headers may close the connection while shelter still sends the
  body, and shelter then finds the connection broken. That looks like a
  network that failed, so the write is tried again like after one. When
  the last try finds the connection broken too, shelter asks the store with
  a write that has no body: it starts a multipart upload under a key that
  nothing uses, and aborts it at once if the store takes it. If the store
  refuses that with `403`, the write counts as refused, and the log has the
  error of the write and the store's message. Otherwise the write failed,
  and the answer is a `500`. That includes a store that is over its quota,
  loses its answer and still takes the start of a multipart upload, which
  brings no bytes. A store that can't be reached or doesn't answer in time
  is not asked: the question would only wait as long again.
- Repository names follow the spec grammar. The registry's host, a `/` and
  the name together must fit in 255 characters, the limit many clients
  impose. The host is that of `external_url`, with its port when it has one.
- A name may contain the words that end it in a path: `library/blobs` is a
  repository. So the name is everything up to the last `/manifests/`,
  `/blobs/`, `/tags/` or `/referrers/`.
- A request that can't be right is refused before anything is looked up. A
  name, tag or digest that doesn't follow its grammar, in the path or as
  the `last` of a list, gets `400` with `NAME_INVALID`, `MANIFEST_INVALID`
  or `DIGEST_INVALID`. A path that names no endpoint gets `404`, and a
  method the endpoint doesn't take gets `405` with `Allow`, both with
  `UNSUPPORTED`.

CI holds shelter to this in two ways. The distribution-spec conformance
suite runs with the credentials of a global admin, for version 1.1 of the
spec with all that shelter has: sha512
digests, referrers, deleting tags, manifests and blobs, canceling an
upload, and `Docker-Content-Digest` on every manifest and blob response.
Three of its tests stay off, each for something shelter leaves out on
purpose: a mount that names no source (§5.2), `?tag=` on a push by digest,
and an index pushed without its manifests. And a script pushes and pulls
with docker, podman, skopeo, crane, oras and helm, each logged in:
images with OCI and with Docker schema2 manifests, an index of two
platforms, a layer of several parts, an empty blob, an artifact with a
`subject`, and a chart. Then each pulls from a public namespace without
credentials, and is refused a push there and a pull from a private one.

## 5. Uploads

### 5.1 A session is a row

An upload session lives in `uploads`, not in a process. The row holds the
number of bytes accepted (`size`, the offset the next chunk starts at), the
state of the hasher over exactly those bytes, and where the bytes are: the
parts of a multipart upload (`upload_parts`), followed by at most one small
ordinary object, the *rest* (`rest_key`). Every accepted byte is in the
object store before a request returns. So any instance can serve a session's
next request, and a restart costs only the requests in flight.

The hasher state is the digest's chaining value, its buffered partial block
and the byte count: a couple of hundred bytes at most, well defined and
portable.

S3 shapes the rest. Every part of a multipart upload except the last must be
at least 5 MiB, a multipart upload can't be completed with no parts, and a
part can't be read back. Hence the rules below: bytes become a part only when
there are at least 5 MiB of them, a shorter tail waits in the rest object,
and a small blob is never a multipart upload at all. Not every store holds
its clients to S3's limits, so shelter checks them itself before it
completes an upload: a mistake shows on every store, not only on a strict
one.

### 5.2 Flow

1. `POST /blobs/uploads/` inserts the row, and the repository's row before
   it on the first push to a name, and returns `202` with the `Location` and
   `OCI-Chunk-Min-Length: 5242880`. Nothing is created in the object store
   yet.
   - With `?digest=`, the body is the whole blob: a monolithic upload,
     finished in the same request and answered with `201`. It runs as a
     session that no client learns of, and a request that fails takes its
     session with it.
   - With `?mount=&from=`, if the token allows pulling from the source repo
     and it has the blob, it inserts `repo_blobs` and returns `201` with no
     data transfer. A token that doesn't, of a principal that may pull from
     the source, gets `401` with a challenge for both repos, as the
     reference implementation answers: a client that keeps one token per
     repository, such as the conformance suite, comes back with one that
     allows the mount. Otherwise it opens an ordinary session. That
     includes a request without `from`: knowing a digest is not access to
     its blob (§3), so shelter doesn't go looking for one.
   - `?digest-algorithm=sha512`, from the spec's next revision, selects the
     session's hash. The default is the algorithm of the digest to mount,
     and `sha256` when there is none.
2. `PATCH` claims the session (§5.3) and streams the body into a buffer that
   starts with the rest object's bytes, if there is one. Chunks must arrive in
   order: a `Content-Range` whose start isn't the current offset gets `416`
   with the session's `Location` and `Range`, and the session stays as it
   was.

   When the buffer reaches `part_size` + 5 MiB, a part of `part_size`
   (default 16 MiB) is cut off its front and uploaded, and the row advances.
   Cutting 5 MiB late guarantees that whatever is left when the body ends is
   enough for a part of its own. The multipart upload is created when the
   first part is cut.

   When the body ends, what remains becomes one more part if it is at least
   5 MiB, and the new rest object otherwise. The old rest object's key goes
   to `deletions`.
3. `PUT ?digest=` takes an optional final chunk the same way, and then:
   - Compare the digest. On mismatch, end the session: abort the multipart
     upload, queue the rest object for deletion, delete the row and return
     `DIGEST_INVALID`.
   - Finish the object. If there is a multipart upload, what remains becomes
     its last part and it is completed. If there is none, the blob is a single
     object: the rest object as it stands when the request brought no bytes,
     or one written now.
   - In one transaction: insert into `blobs` (or detect the duplicate and
     queue the new object for deletion), insert `repo_blobs`, delete the
     session.
   - Return `201`.

   A session that has taken no bytes yet hashes with the algorithm of the
   closing digest. One that has, and is closed with a digest of the other
   algorithm, can't be checked first: its object is finished, read back and
   hashed again, and deleted on a mismatch.
4. `GET` on a session answers `204` with its `Location` and `Range`.
   `DELETE` cancels it: the multipart upload is aborted, the rest object is
   queued for deletion and the row is deleted.

What this costs the common clients:

- docker, podman and crane send `POST`, one `PATCH` with the whole blob and an
  empty `PUT`. A blob under 5 MiB is one object write during the `PATCH`, and
  the `PUT` touches only the database. A larger blob streams into parts, and
  the `PUT` completes them.
- containerd, buildkit and oras send `POST`, then `PUT` with the body: the
  same work in one request.
- A client that sends chunks smaller than 5 MiB has its rest object read back
  and rewritten on each one. That is the price of holding no state, and
  `OCI-Chunk-Min-Length` asks clients for chunks that never pay it.
- An empty blob is a zero-length object.

### 5.3 Claims and failures

A `PATCH`, a `PUT` and a `DELETE` claim their session with a compare-and-set
on the row. A claim holds for 30 seconds, is renewed every 10 while its
request runs, and is given up before the answer goes out. A second request
for a claimed session gets `409`, and `GET` needs no claim. A claim that
stops being renewed expires, so a session whose instance died can be
continued by another.

The row advances only after the store has acknowledged a write, so its
offset is always true. A request doesn't stop where its client goes away:
what it has written to the store, it still records. After a failed request,
`GET` on the session reports where to resume. Most clients start the blob
over instead, which also works.

A write that the store refused (§4) ends the session, whichever request
made it: the client starts over, and a store that refused to complete a
multipart upload may have dropped the upload, which no request could
complete again. A session that can't be ended then is left to the janitor
(§5.5).

Whatever became of a claim, a request changes the row only while the offset
is the one it read. Two requests can't both add to a session: the one that
finds the offset changed answers `409` and queues what it wrote for
deletion.

An instance that lost its claim and still finishes a part upload can't
damage the blob: completion names every part by the id the store returned
for it, and a part that was overwritten fails the completion instead.

### 5.4 Limits

A request with a body buffers at most `part_size` + 5 MiB, plus the part
being sent. Such requests beyond `max_concurrent_uploads` (default 16) wait
for a slot instead of failing at once, because a client may treat `429` as
final. One that waits longer than 30 seconds does get `429` with
`Retry-After`.

A body that stops arriving for 60 seconds ends its request with `408`. A
client that vanished without closing its connection would otherwise keep
its slot and its claim for good.

S3 allows 10 000 parts, so the largest blob is about `part_size` × 10 000:
156 GiB by default, and an upload that needs another part gets `413`.
`part_size` can be set from 5 MiB to 5115 MiB: S3 takes
parts of 5 MiB to 5 GiB, and a blob's last part can be almost 5 MiB larger
than `part_size` (§5.2).

### 5.5 Stale uploads

A janitor task ends the sessions that have taken no bytes for `upload_ttl`
(default 24h, written like `gc_grace`, §8.2): it aborts the multipart
upload, queues the rest object for deletion and deletes the rows. Every
instance runs a pass an hour.

The janitor claims a session before it ends it (§5.3). So it passes over a
session that a request is working on, however long ago the row last
advanced, and no request goes on with a session that is being ended. A
session whose multipart upload the store didn't abort stays for the next
pass. The delete of a repository (§9) ends the sessions of the repository the
same way, without waiting for `upload_ttl`.

A multipart upload that was created but never recorded, because the process
died between the two steps, is invisible to shelter. So is one that asked
whether the store refuses writes (§4) and stayed, because its abort failed,
the process died before it, or the store's answer to its start was lost. A
bucket lifecycle rule that aborts incomplete multipart uploads after a few
days catches those, and should be set wherever the store supports one.

## 6. Blob serving

shelter streams blobs from the object store. `HEAD` is answered from the
database without touching the store.

A `GET` honors a `Range` of one range of bytes, and answers `206` with the
bytes that the blob has of it:

- A request for several ranges gets the whole blob with `200`, as HTTP
  allows. A single range is enough: clients don't use multipart ranges.
- A range that is malformed, or that starts at or after the end of the
  blob, gets `416` with the size of the blob in `Content-Range`. The spec
  has no error code for it, so the body says `SIZE_INVALID`.
- An empty blob is sent whole with `200`, whatever range is asked for. None
  can be satisfied, and containerd asks for `bytes=0-` of every blob when it
  downloads in parallel.

Blob responses depend on authorization, so they are marked `private` unless
the namespace is public. A shared cache in front of shelter may store only
the public ones, and has to leave the bearer token out of its cache key to
get any hits. Content addressing means a cached blob is never stale: the
responses are cacheable for a year and `immutable`, and need no validator
such as `ETag`. That makes a public-only cache a cheap later win.

A later option is to answer `307` to a presigned object store URL with a
short expiry. That takes blob traffic off shelter, but it needs the store's
S3 endpoint reachable by clients.

## 7. Authentication and authorization

### 7.1 Principals and credentials

- **Users** come from OIDC. Their first sign-in creates the principal, keyed
  by `sub`, with the email as its name, and the name follows the address
  when a later sign-in finds that it has changed. An address that another
  principal has as its name refuses the sign-in: like a name in the file
  of managed principals, it is an error, not a takeover. So does an
  account without an address, or with one that can't be a name.
- The UI uses an authorization code flow with PKCE, handled by the backend.
  shelter reads the provider's discovery document when a user signs in, not
  when it starts, so a registry starts and serves without its provider. It
  proves itself to the token endpoint with its secret, as Basic credentials
  or, where the document names only that way, in the form. The ID token
  comes straight from that endpoint, over a connection that shelter made,
  which OpenID Connect Core (§3.1.3.7) lets a client trust in place of the
  signature. shelter checks the signature all the same, so that a
  connection it can't trust, to an `http` issuer or through a proxy that
  ends TLS, can't name a user. Then it checks the issuer, audience,
  expiry and nonce.
- The keys come from the `jwks_uri` of the discovery document, never from
  the token. They are kept for an hour, like the document, and read again
  for a token signed with a key that they lack, as after a rotation, at
  most once in 30 seconds. The type of the key decides the algorithms
  that may have signed with it, and the `alg` and `kid` of the key, where
  it names them, have to be those of the token: RSA with RS256, RS384,
  RS512, PS256, PS384 or PS512 and 2048 bits at least, ECDSA with ES256,
  ES384 or ES512 on its curve, Ed25519 with EdDSA. Each costs a line, and
  providers differ in their defaults. `none` is refused, and so are the
  HMAC algorithms that OpenID Connect allows with the client secret as
  the key: the secret travels on the connection that the check is there
  not to trust.
- An address that the token lacks is asked of the userinfo endpoint. Its
  answer is plain JSON, as signing it takes a setting of the client that
  not every provider has, so such an address rests on the connection,
  which an `https` issuer protects.
- A sign-in opens a session, a row in `sessions`, and the cookie
  (`HttpOnly; Secure; SameSite=Lax`) carries a random id that is stored
  hashed. A session lasts 7 days and nothing extends it, so a request
  with one writes nothing (§10.1). Signing in again ends the session that
  the browser had. Where `external_url` is https, the
  cookie is named `__Host-shelter-session`, which ties it to the host.
  Over http, as in development, it has neither the prefix nor `Secure`.
- `docker login` can't do OIDC, so users create **access tokens** in the UI
  and log in with their name plus the token. A principal's tokens are told
  apart by the names it gives them.
- **Robots** are principals with no OIDC identity. They authenticate the same
  way, with name plus token.
- A token is `shelter_` followed by 32 random bytes in base64url, shown once.
  The prefix lets secret scanners recognize a leaked one. Tokens are stored as
  SHA-256 hashes and found by that hash. With 256 bits of entropy there is
  nothing for a slow password hash to protect, and a lookup is one indexed
  read with no cache in front of it. A token may have an expiry time, after
  which it finds nobody.
- A token also signs in to the UI and authenticates `/api` requests as
  `Authorization: Bearer`. A registry without OIDC is run entirely this way.
  The session of a token ends with it, when the token expires or is
  deleted. A managed principal signs in with its name and its password,
  and its session ends when it leaves the file, though not when its
  password changes there.
  `/api` takes the Basic credentials of the token service as well (§7.3),
  which is how a managed principal, having no token to begin with, uses
  it.
- A token is its principal's to create. A global admin creates the tokens
  of robots too, and lists and deletes those of anyone, but can't make
  one in a user's name.
- **Managed principals** come from an optional file, read at startup and on
  `SIGHUP`: robots with a name, a password hash and optionally the admin
  flag. They are upserted as managed principals, read-only in the UI, while
  their grants are still edited there. This is for credentials that a
  configuration management tool has to know anyway, and it is the one place
  the config wins over the database. These secrets are chosen outside
  shelter, so they are kept as password hashes, argon2id or bcrypt, which
  also means an htpasswd file from another registry carries over. A verified
  one is remembered in memory for a few minutes, keyed by its SHA-256, to
  keep the hash cost off the token endpoint. The hashes stay in memory and
  never reach the database, so every instance reads the same file.

  ```toml
  [[robot]]
  name = "ci"
  password_hash = "$argon2id$v=19$m=19456,t=2,p=1$…"   # or "$2y$…"
  admin = true                                         # optional
  ```

  A robot that leaves the file stays, disabled, with its grants, and comes
  back when it returns. Without a file every managed principal is disabled.
  A name that a principal outside the file already has is an error, not a
  takeover. The file is applied in one transaction: one that can't be read
  or applied stops a start, and on `SIGHUP` it is logged and changes
  nothing. A read-only database is the exception (§10.1). A password of the form of an access token is always taken for
  one, never checked against a hash. A managed principal is deleted only
  after it has left the file.
- The first admin is either the OIDC user named by `bootstrap_admin`, who
  becomes a global admin by signing in if the provider says the email is
  verified, or a managed principal with the admin flag. The address is
  compared without regard to case, and at every sign-in: the setting can
  name a user that the registry already has, and for as long as it names
  one, that user gets the flag back with its next sign-in.
- Disabling a principal ends its UI sessions and its `/api` access at
  once. Disabling it, or deleting a token, ends registry access at the next
  `/token` call, so within the token lifetime (§7.3). A change of a grant
  or of a namespace's visibility reaches the registry the same way.
- No principal changes or deletes itself, so an admin can't take the last
  admin from a registry by mistake.

### 7.2 Namespaces and permissions

A namespace is a repository-name prefix that ends in `/`, such as `team/`,
or an exact repository name, such as `tools`. The empty prefix is the root
namespace and matches every name. A repository belongs to the longest
matching namespace. A name with no namespace allows nothing, to a global
admin too: a push to it is denied, and admins create namespaces in the UI.
A registry that doesn't want the distinction creates the root namespace and
nothing else.

Creating or deleting a namespace moves the repositories whose longest match
changed, in the same transaction. A namespace can't be deleted while that
would leave a repository without one. A repository that is created
meanwhile waits for the change, and the change for it, so
`repos.namespace_id` always names the longest match.

Permissions are a set: `pull`, `push` (includes `pull`, and creating repos
and tags, and describing repos), `delete` (repositories, manifests, tags,
blobs) and `admin` (everything, plus editing the namespace's grants,
visibility and retention). Global admins are a principal flag. A grant holds
the fewest permissions that give what it allows: `push` alone for a grant to
pull and push, `admin` alone for one with `admin`. The API takes any set,
keeps the fewest that give it, and answers and records them in `grant.set`
that way. The UI shows every permission that a grant allows, in the history
too, so grants that allow the same read the same. Only the grants of a
repository's own namespace count for it: one on `team/` says nothing about
`team/sub/app` once `team/sub/` is a namespace.

`public` visibility grants `pull` to everyone, anonymous included.

### 7.3 Token service

This follows the Docker token authentication spec:

1. A `/v2/` request without a token that covers it gets `401` with
   `WWW-Authenticate: Bearer realm="https://registry.example.com/token",service="registry.example.com",scope="repository:<name>:pull,push"`.
   That includes a valid token whose scope is too narrow: the challenge names
   the scope the request needs, which is how a client learns to ask for more
   before a push or a mount.
2. The client calls `GET /token?service=…&scope=…`, with or without Basic
   credentials. The `POST` form used by containerd and newer docker is also
   supported: `grant_type=password`, and `grant_type=refresh_token` with an
   access token in place of the refresh token. shelter issues no refresh
   tokens of its own.
3. shelter resolves the principal (bad credentials get `401`, never a silent
   fall-back to anonymous) and intersects each requested scope with the grants.
   It then issues a token with `access` claims for whatever survived, even
   if that's nothing, which is what the spec requires. The response carries
   it as both `token` and `access_token`, with `expires_in` and `issued_at`.
   The actions are `pull`, `push` and `delete`, and `*` for `admin`. A
   scope of another type, an unknown action or a name that isn't a valid
   repository name is left out rather than refused, and scopes of the same
   resource are merged. A request may name at most 100 resources.
4. `/v2/` handlers verify the token locally and check the action against its
   `access` claims. They don't touch the database for it. Every request
   needs a valid token, `/v2/` too, which is how a client learns where to
   get one; an anonymous client's token will do there. Each endpoint takes
   one action: reading is `pull`, uploading and pushing `push`, and
   deleting `delete`, while `*` allows all three. A challenge to a request
   that sent a token says why it failed, with `error="invalid_token"` or
   `error="insufficient_scope"` (RFC 6750). A request that can't be right
   (§4) is refused before its token is looked at.

The token is a JWT signed with HMAC-SHA256 under a key derived from the
configured secret, which has at least 32 bytes, and it lives 5 minutes. It
is issued by and for the service named by the host and port of
`external_url`; the `service` parameter of a request is not checked. The party that issues it is the
party that checks it, so there is no public key to distribute, and the format
is private: clients treat tokens as opaque. Changing the secret invalidates
outstanding tokens, which clients replace on their next `401`. A second,
verify-only secret keeps a rotation invisible while several instances are
restarted one by one.

`registry:catalog:*` gates `_catalog`, which is further filtered per
repository, so it is granted to everyone who asks, anonymous included. The
catalog lists the repositories of public namespaces, those of namespaces
where the principal of the token has a grant that allows pulling, and all
of them for a global admin. A disabled principal has no grants there.

Requests that send Basic auth straight to `/v2/` without the token round trip
aren't accepted. All mainstream clients do the bearer flow.

### 7.4 Rate limiting

- A credential check that fails counts against the source address it came
  from, at `/token` and under `/api` alike. An address with 10 of them in a
  minute gets `429` with `Retry-After` for whatever credentials it sends
  next, unchecked, until the minute that began with the first one is over.
  The delay is fixed: it doesn't grow with what the address goes on to
  send.
- A password that fails also counts against the name it was sent for,
  whatever its source, and a name with 30 of them in a minute has every
  password refused the same way. That bounds what guessing from many
  addresses gets, and how much password hashing a name can cost. It also
  lets whoever sends enough wrong passwords keep a managed principal out,
  which takes more than one address, as the limit of a name is above that
  of an address. An access token can't be guessed, so a wrong one counts
  against its address only, and a name at its limit still logs in with a
  token.
- A sign-in to the UI with a token or a password is a credential check
  like the others. A request with the cookie of a session that is over
  gets `401` and counts towards no limit, since a browser goes on sending
  a cookie that it has. The way through the OIDC provider counts towards
  none either.
- Passwords are hashed a few at a time, as many as the machine has cores,
  and each only once the ones before it have left its address and its name
  under their limits. A burst of them costs no more than the limits allow.
- Anonymous requests are limited per source address: a token request
  without credentials, a `/v2/` request with the token of one and a request
  that reads the repositories under `/api/v1` without credentials (§9)
  count alike, 3000 of them a minute unless `anonymous_requests_per_minute`
  says otherwise. Past that the address gets `429` until the minute is over,
  and what it sends with credentials is served as before. The `401` that
  sends a client to the token service counts towards no limit.
- Each instance counts the anonymous requests that it serves on its own,
  so the limit is that of an instance: behind a balancer that spreads an
  address over several instances, it makes that many to each, and a limit
  meant for the registry is divided by the number of instances. Counting
  them together would take a write to the database for every anonymous
  pull, or counts that the instances add up now and then, which are always
  a little late.
- The source address is that of the peer, unless the peer is one of
  `trusted_proxies`. A trusted proxy names it as the last address of
  `X-Forwarded-For`. If that is a trusted proxy too, the address before it
  counts, and so on: the source is the first address from the end that
  isn't a proxy's, and what a client wrote into the header itself is never
  looked at. With `proxy_protocol`, every connection from a trusted proxy
  begins with a PROXY protocol header, version 1 or 2, whose source
  address stands for the peer, and one that doesn't is closed. A
  connection from anywhere else is taken as it comes, and its
  `X-Forwarded-For` is ignored. `proxy_protocol` without
  `trusted_proxies` is an error.
- An IPv6 source is counted as its `/64`, which is what one client
  usually has to itself.
- The credential checks that fail are counted in the database, so that
  every instance goes by what all of them counted. A failure costs a write,
  and a credential check a read of the rows of its address and its name,
  which have none unless something failed there lately. A minute goes by
  the clock of the database, and the first failure after it is over begins
  the next one. Every instance deletes the rows of minutes that are over
  once an hour. A name is kept as its SHA-256, so that what a client sent
  as a name isn't stored.
- Each instance counts the failures that it sees in memory too, and goes by
  that count as well. While the database refuses writes (§10.1) or doesn't
  answer, the instances count apart: each goes by its own failures, and by
  what the database counted before if it can read that. A read-only
  database neither locks everybody out nor lifts the limits.
- What is counted in memory, the anonymous requests and the failures, is
  lost on a restart, and nothing depends on it.

## 8. Retention and garbage collection

### 8.1 Retention

Retention rules are per namespace, stored as JSON and edited in the UI:

```json
{
  "keep": [
    { "pattern": "^latest$" },
    { "pattern": "^[0-9a-f]{7}$", "most_recent": 5 },
    { "pattern": "^v\\d+", "younger_than": "180d" }
  ],
  "delete_untagged_after": "24h"
}
```

A rule keeps the tags of a repository that match its pattern and meet every
condition it sets. `most_recent` counts among the matching tags, and both
conditions go by when the tag was last pushed. Patterns are regular
expressions that match anywhere in the tag, so anchor them; the engine is
linear-time, so a pattern can't stall the job. It has no look-around and
no backreferences. A tag is ASCII, and so are the classes of a pattern:
`\d` is `[0-9]` and `\w` is `[0-9A-Za-z_]`. The durations are spelled
like `gc_grace` (§8.2).

A tag survives if any rule keeps it. A namespace with no retention rules
keeps everything, and both members are optional: without `keep` no tag is
deleted, and without `delete_untagged_after` no manifest. A `keep` with no
rule in it would keep no tag at all, and is refused. So are more than 100
rules, a pattern of more than 1000 bytes and one that is too large once it
is compiled.

The rules of a namespace are for the repositories that belong to it
(§7.2). A namespace inside it has rules of its own or none. So a new
namespace takes its repositories out from under the rules they had, and
the repositories of a deleted one come under the rules of the namespace
that takes them.

The job runs hourly in every instance, for each repository of a namespace
with rules:

- It deletes the tags that no rule keeps.
- It deletes the manifests that no tag names, that were last pushed longer
  ago than `delete_untagged_after` and that aren't listed by an index in
  the same repo.
- A referrer manifest (one with `subject`) is kept for as long as its subject
  is: while the repository has the subject.
- What a deleted manifest kept goes in the same pass, if it is old enough
  itself: the children of an index, the referrers of a subject.

Each deletion is recorded in `events` as a delete through the API is, as
`tag.delete` or `manifest.delete`. It has no actor, and its `detail` says
whose rules it was: `{"by": "retention", "namespace": "team/"}`. The blobs
that the deleted manifests used are left to garbage collection (§8.2).

The API answers which tags a rule set would delete at the moment, before
the rule set is stored (§9). The UI asks it before it saves rules. The
answer names the first 1000 tags and counts them all.

Races, and why they're safe:

- **Tag pushed again while the job applies the rules.** The job deletes a
  tag as it found it: the delete names the time of the push that the rules
  were applied to. A tag that was pushed since stays, and the next run
  looks at it again.
- **Manifest referred to while the job deletes it.** The job works like
  garbage collection: it locks its candidates with `FOR UPDATE SKIP LOCKED`,
  then deletes those that still have no tag, no index and no subject in a
  second statement. A push that tags a manifest or lists it in an index
  holds a lock on its row, from pushing it again or from the foreign key
  check, and the job skips it. A push that comes later waits for the job.
  If it brings the manifest itself, it stores it anew. If it is an index
  that lists it, it fails the foreign key and returns
  `MANIFEST_BLOB_UNKNOWN`, and the client pushes the child again.
- **Old untagged manifest counted on by a new index.** A client that finds
  such a manifest with a `HEAD` and skips its push can lose it to the job
  before the index arrives. Pulls write nothing (§10.1), so the `HEAD`
  can't protect it the way it protects a blob. The push of the index fails
  as above, and works when it is repeated.
- **Rules changed while the job runs.** Every delete checks in its own
  statement that the rules it goes by are still the rules of the
  repository's namespace. New rules, a new namespace or a deleted one count
  from the moment they are committed, for a run that has started too.

### 8.2 Garbage collection

Retention removes tags and manifests. GC reclaims the blobs that nothing uses
any more. It works in the database first and touches the object store last:

1. **Mark.** A `repo_blobs` link that no manifest in its repository uses gets
   `orphaned_at = now()`. A marked link that is used again is unmarked.
2. **Unlink.** Links marked for longer than `gc_grace` (default 6h) are
   deleted. GC first locks the candidates with `FOR UPDATE SKIP LOCKED`, then
   deletes those that are still marked and still unused in a second
   statement.
3. **Delete blobs.** `blobs` rows with no link left are deleted the same
   two-step way, and in that transaction their `storage_key` goes into
   `deletions`.
4. **Delete objects.** A worker in every instance drains `deletions` once a
   minute and deletes the objects. It takes its entries with
   `FOR UPDATE SKIP LOCKED`, so instances don't repeat each other's work. A
   failed delete stays queued. An object whose key a `blobs` row still has
   is never deleted, whatever put it in the queue: the entry is dropped and
   the mistake is logged.

GC also removes repositories that are empty (no manifests, no blob links, no
upload sessions) and haven't been pushed to for `gc_grace`, the same
two-step way. The push that counts is that of a manifest: `last_push_at` is
the time of the last one, or of the repository's creation.

A repository that is deleted through the JSON API (§9) waits for no grace
period. Its links that no manifest uses go in the transaction that removes
it, and the next GC pass deletes the blobs that no repository has any more.

Every instance runs a pass an hour. Passes may overlap: one of them marks at
a time, and the other steps pass over what another pass has locked. Those
steps work in batches of 1000 rows, each in a transaction of its own, so a
pass with much to remove holds no lock for long. `gc_grace` is set in the
config file as a whole number of `s`, `m`, `h` or `d`, as in `"90m"` or
`"2d"`.

GC appends nothing to `events`, and a pass logs how much it removed. What
it removes was either never part of an image or lost its last use to a
delete that is in the history already.

The grace period runs from the moment a link was seen unused, not from the
blob's age. And a pusher that finds a blob already present resets it: a
`HEAD` with push access, a mount, or an upload that ends on a blob the
repository already has clears the mark.

Races, and why they're safe:

- **Blob pushed, manifest not yet pushed.** The new link is unused, so the
  next GC run marks it, and it is kept for `gc_grace` after that. A push that
  takes longer than `gc_grace` between a blob and its manifest is the only
  failure, and then the manifest `PUT` fails with `MANIFEST_BLOB_UNKNOWN` and
  the client pushes again.
- **A blob left over from long ago, reused by a new push.** The client's
  `HEAD` finds it and skips the upload, counting on it for the manifest that
  follows. That `HEAD` clears the mark, so the link gets a full grace period
  again, however long it had been unused.
- **Manifest `PUT` while GC unlinks a blob it uses.** Inserting a
  `manifest_blobs` row locks the `repo_blobs` row it references: the foreign
  key check takes `FOR KEY SHARE`. GC's `FOR UPDATE SKIP LOCKED` skips a link
  that a `PUT` holds, and its second statement sees every reference committed
  before its lock. A `PUT` that comes later waits for GC, then fails the
  foreign key and returns `MANIFEST_BLOB_UNKNOWN`.
- **Mount or duplicate upload while GC deletes the blob row.** The same shape
  one level down, on `repo_blobs → blobs`. The request either locks the row
  first, and GC skips it, or loses and carries on as if the blob didn't
  exist: a mount opens a session, an upload keeps its own object.
- **Push to an empty repository while GC removes it.** Again the same
  shape, on the `repos` row. A manifest `PUT` updates the row first, and a
  new upload session or a mount locks it. GC skips a repository that a push
  holds. A push that comes later waits for GC, finds the repository gone
  and creates it anew.
- **Push to a repository that is being deleted.** Someone wants the
  repository gone, so nothing protects the push as the grace period does.
  The delete takes the manifests in batches, then ends the uploads that no
  request has, then removes the links and the row (§9). A manifest that
  comes before the last batch goes with the rest, and one that comes after
  it stays, with the row and the blobs that it uses, but without the
  description of the repository. A push that uploaded its blobs before that
  last step and sends its manifest after it creates the repository anew and
  misses the blobs: it fails with `MANIFEST_BLOB_UNKNOWN`, as one slower than
  `gc_grace` does, and the client pushes again. So does an upload fail that
  was ended between two of its requests, or in a push in one request between
  opening the session and claiming it: with `BLOB_UPLOAD_UNKNOWN`, or with
  `409` while the delete still has the claim (§5.5). One that a request is
  working on stays and keeps the row: the repository is empty then, until the
  upload ends and GC removes what is left.
- **Push while a step of that delete runs.** A batch and the last step lock
  the `repos` row before any other row of the repository, as a manifest `PUT`
  does, so they take turns and neither holds what the other waits for. The
  last step takes the lock that a new upload session and a mount wait for
  too, and what waited for it finds the row gone and creates the repository
  anew. It also keeps GC from marking until it commits, and waits for a
  pass that marks: the two would lock the same links in different orders. A
  pass that comes in between marks nothing, and the next one does. The
  order is the same everywhere: the turn among the deletes (§9), the lock
  against the mark, the row. Because of the turn no two last steps are in
  the queue for the row. The second would wait there for a mount that has
  the row, the mount for an upload of the same blob that has inserted the
  link, and that upload for the row, behind the step.
- **Object deleted from the store while a `GET` streams it.** This can't
  happen to a live blob: objects are deleted only after their row is gone,
  and a row is only removed once nothing links to it.

### 8.3 Scrub

A periodic scrub compares the bucket listing with the keys the database
knows: `blobs.storage_key`, the keys of upload sessions, and `deletions`.
Every instance scrubs an hour after it starts and once a day from then on.

- An object with no row and older than a day is an orphan. It's queued for
  deletion. A request writes an object before it records it, and the day
  keeps the scrub away from an object in between.
- A row with no object is reported loudly and never auto-fixed: a blob
  whose object is not in the listing is logged as an error, with its
  digest and its key. Blobs that are newer than the scrub's start are left
  out, since the listing may be older than they are.
- Optionally, the scrub also re-hashes a sample of objects. With
  `scrub_sample` set, which is 0 by default, it reads that many blobs
  back, picked at random each time, and logs an error for one whose bytes
  don't have its digest.

The scrub goes through the listing a page at a time and compares each page
with the rows whose keys fall into its range, so it never holds the listing
or the table in memory. It counts on a listing in the order of the keys,
which is how S3 lists, and gives up on a store that lists in another order.

Only the objects under `blobs/` that are named the way shelter names them
are compared. Anything else in the bucket is left alone. Those objects,
though, belong to one database: to a second registry on the same bucket,
or to this one started on an empty database or on an old backup, they are
orphans, and its scrub queues them.

### 8.4 History

The history (§3) is kept for good, unless the config file limits it.
`content_events_ttl` is how long it keeps an event about content: a push,
or a delete of a tag, a manifest, a blob or a repository, retention's
deletions included. `change_events_ttl` is how long it keeps an
administrative change, so that changes to access can stay on record for
longer than the churn of pushes. The kind of an event decides which of the
two it is, and not whether it names a repository: a new description of one
is an administrative change (§3). Both are durations as `gc_grace` is, and
without one the events of its kind stay.

Every instance with either setting prunes the history once an hour, in
batches of 10 000 events, each in a transaction of its own that locks its
events with `FOR UPDATE SKIP LOCKED`, so that the passes of several
instances share the work. Instances should have the same settings: where
they differ, the shortest wins. A pass appends nothing to the history,
and logs how many events it deleted. The activity page and the events
API (§9) page by id, so they show what is left.

`at` has no index. A pass walks the primary key from the oldest event to
the first one it keeps, and deletes the older ones of the right kind
before it. Ids follow time to within the length of a transaction, as
`at` is when the transaction that recorded an event began. So a pass
never deletes an event before its time, but can leave one for as long as
its transaction took, until a later pass.

## 9. UI

SvelteKit with Svelte 5 and `adapter-static`, in `ui/`. Its build is one
page, `index.html`, and the scripts and styles it loads under `/_app/`: an
app that renders in the browser whatever path it was loaded at. A release
build of shelter embeds `ui/build` and refuses to build without it. A debug
build reads `ui/build` from the disk while it runs, and answers a request
for the UI with a note that it isn't built where there is none.

- Every `GET` and `HEAD` that no other route takes gets a file of the
  build, or else the page, so that a link to any page of the UI loads the
  app. A file under `/_app/` that the build doesn't have gets `404`
  instead, and another method `405`. Files under `/_app/immutable/` have
  hashes in their names and are cached for a year. The rest is revalidated
  every time, by an `ETag` over its contents.
- The page carries a content security policy that allows scripts and
  styles from shelter only: the one inline script that starts the app and
  the style attribute of SvelteKit's route announcer are allowed by their
  hashes, which the build computes. Every response of the UI also refuses
  framing (`frame-ancestors 'none'`), content sniffing and referrers to
  other sites.

Sign-in is by OIDC, when configured, by pasting a token, or with the name
and the password of a robot. Each has a button of its own that names it.
Credentials that are refused show an error at the field of their secret, which
gets the focus, and any other failure of a sign-in with credentials shows in
the form that they were entered in. The API answers wrong, expired and
disabled ones alike, and so the error names all of that. Without signing in,
the UI shows what is public, as an anonymous pull gets it.

The header has two groups of links. After the name of the registry come the
sections: Repositories, Namespaces, Principals and Activity. On the right
is what is the viewer's own: "Your tokens", the page of the viewer under
its name, and Sign out. Both links lead to the viewer's page among the
principals, "Your tokens" to the tab with its tokens, as `/tokens` does.
That page is current under these links alone, and not under Principals. A
viewer who isn't signed in gets Repositories and "Sign in".

Principals shows to whoever may list them: a global admin, and an admin of
a namespace. The UI tells the latter by the `permissions` in the list of
namespaces, which it reads for the header right after who the viewer is,
and not for a global admin.

Where the two groups don't fit on one line, the header is the name of the
registry and a button, Menu, which opens the links in the page: they push
it down, and nothing lies over it. The menu closes when one of them leads
somewhere, and on Escape, which gives the focus back to the button. In a
field and in a dialog Escape is about that one. The two links of a viewer
who isn't signed in fit, so they need no menu.

The first press of Tab on a page shows a link under the header, "Skip to
content", after which the next one goes to the first control of the page
itself. The address stays as it was.

Over its title, the page of a repository, a manifest, a namespace or a
principal has links to the pages that it is under. A repository is under
its namespace, which is no link for a viewer who may not open it. A viewer
who may not list the principals has none over its own page. The title in
the browser names what the page shows and its section, as in
`library/app · Repositories · shelter`. An error page is under the section
that its address belongs to and leads back there, or to the repositories
where the header doesn't show that section to the viewer.

The tabs of a page are links to addresses of their own, so that a tab can be
linked to and Back leads to the one before. The title in the browser names
the tab first, as in `Access · team/ · Namespaces · shelter`, but not the
one that the page opens with. A change of tab leaves the page where it is
scrolled to and the focus on the tab, and where what had the focus is gone,
as after Back, it goes to the heading of the tab that shows. Whoever may not
see a tab gets the error page at its address, with what the API answers.

Pages:

- **Repositories:** the repositories the viewer can pull, with search, and
  with the namespace, the visibility and the last push of each. The first
  line of its description is under its name, here and in the list of a
  namespace, on one line that is cut off where the column of the names ends.
  It makes that column no wider, so nothing scrolls sideways for it. A
  repository page has a button that leads to the activity of the repository
  for a viewer who is signed in, one that edits the description for a viewer
  who may push in the namespace, and one that deletes the repository for a
  viewer who may delete there, which leads to the page of the namespace.
  Under the title is the description, if the repository has one, to whoever
  sees the page. It is text as that of the banner is, with its line breaks
  and its URLs as links, and shows its tabs and spaces too. The page says how
  many tags the repository has, when the last push was and what the viewer
  may do there. It lists the tags, newest first or
  by name, with their kind (image, index, chart, other artifact), platforms
  and referrers (signatures, SBOMs), digest, size, last push, which a button
  switches from the age to the time to the second, and a pull command to
  copy. A viewer who may delete in the namespace deletes a tag there, which
  leaves its manifest. The row goes out of the list, and the pages of the
  list that were loaded stay. The list of the repositories, and the links
  over the title of the page of one, name its namespace, and link to the
  page of that for a viewer who may open it.
- **Manifest view:** by tag or by digest, with copyable pull commands
  (docker for images and indexes, helm for charts, oras for the rest), the
  config of an image or a chart, layers with sizes, the manifests of an
  index with their platforms, annotations, referrers, the indexes that
  list it, when it was pushed to the second, and the manifest as JSON. A
  viewer who may delete in the namespace deletes the manifest there, by its
  digest also at the address of a tag: by the tag the API would delete that
  alone. This leads to the page of the repository, where the status line
  counts the tags and the other manifests that went with it.
- **Namespaces:** those the viewer has a grant in, all of them for a global
  admin, with search, and with the visibility of each, how many
  repositories it has and what the viewer may do there. A global admin
  creates namespaces.
- **A namespace:** its visibility, how many repositories it has, when it was
  created and what the viewer may do there. Under that an admin of the
  namespace has four tabs, and anyone else sees what the first of them
  shows, without tabs:
  - **Repositories**, `/namespaces/{id}`: which names the namespace takes,
    and its repositories, with search. One that has none yet shows the
    command that pushes the first to whoever may push, and leads an admin
    to Access while nobody has a grant.
  - **Access**, `/namespaces/{id}/access`: its grants, to edit.
  - **Retention**, `/namespaces/{id}/retention`: its retention rules, to
    edit, with what they would delete before they are saved.
  - **Settings**, `/namespaces/{id}/settings`: its visibility, and for a
    global admin its deletion.
- **Principals** (global admin, admin of a namespace): users and robots,
  with search and a choice of one kind. A global admin creates robots.
- **A principal:** its kind, whether it is a global admin or disabled, how
  it logs in and when it was created. A managed principal says on every tab
  that the principals file manages it, and what the file decides. The
  viewer's own page is this one too. It has up to three tabs, and none for
  an admin of a namespace on the page of another principal, who sees what
  the first of them shows:
  - **Grants**, `/principals/{id}`: the namespaces that it has a grant in,
    with the visibility and the permissions. Whoever administers one of
    them edits and removes the grant there, and adds one in a namespace
    that it administers and where the principal has none. An admin of a
    namespace sees the grants in the namespaces it administers only, which
    the page says. The viewer's own page has all of its grants, and says
    what each permission allows where it can't edit them.
  - **Tokens**, `/principals/{id}/tokens`, for the principal itself and for
    a global admin: its access tokens, with a button that switches their
    times between the age or the day and the time to the second. A user
    creates its own tokens, and a global admin those of robots. Both delete
    them.
  - **Settings**, `/principals/{id}/settings`, for a global admin on another
    principal: disabling and enabling it, the global admin flag and its
    deletion. A managed principal has nothing to change there, and can be
    deleted once it has left the principals file.
- A change that a read-only database refuses (§10.1) keeps what was typed,
  and the page says that the registry is read-only for now.
- A request that gets no answer says that the registry can't be reached, on
  the page or in the form that sent it, and so does a page whose code
  doesn't load. Any other failure that a page didn't expect says that the
  page failed to show, and the console of the browser has the error.
- **Activity** (signed in): what was pushed, deleted and changed, the most
  recent first, all of it or of one type (pushes, deletions by clients and
  in the UI, deletions by retention, administrative changes), with search by
  the name of a repository, which the page of one leads to with its whole
  name. An address with that name in `repository` leads to the same search.
  A viewer sees the events of the repositories it may pull from, the
  administrative changes of the namespaces it is an admin of, and those of
  itself and its tokens. A global admin sees all of them, and alone sees the
  deletions of namespaces. The entry of new retention rules opens to the
  rules, and that of a new description to its text, with its line breaks and
  without links. Of the changes, only those of descriptions name a
  repository, so a search among the changes finds no others, and says so when
  it finds nothing. The deletions that retention made one after
  another by the rules of one namespace show as one entry, which opens to
  the list of them. So do the events of one delete of a manifest by its
  digest, through either API: the manifest, its tags and the manifests that
  went along, which name it in `with` of their `detail`. They have the same
  time, as one transaction wrote them, the same actor and the same
  repository. The entry counts what went with the manifest. An event that
  shows alone, and has the digest of a manifest in `with`, names that
  manifest. The delete of a repository shows as one entry too, which rests
  on the event of its end, `repository.delete`. The entry says who deleted
  which repository, with the counts of that event, however few of the other
  events the page has, and without them where both are zero. It opens to the
  events of the tags and the manifests that the page has, those with
  `repository` in `with`, and later pages add to them. They were written in
  batches, so what belongs together goes by the actor, the repository and
  the time: each is at most a minute older than the one after it, beginning
  with the end, and belongs to the nearest end that is newer. Others may lie
  between them. The counts are those of the request that reached the end, so
  the list can have more than they say: after a try that failed, or with
  another delete of the repository at the same time. Events without an end
  that belong together in the same way are one entry, which says that
  someone began to delete the repository, and counts nothing: that delete is
  still running or didn't reach its end, or it paused for more than a minute
  before its end, which is an entry of its own then. One that shows alone
  says that the tag or the manifest went with its repository. A time shows
  how long ago it was, and one button switches all of them to the time to
  the second.

The repositories, those of one namespace, the namespaces, the principals and
the activity are searched as one types, and the search is in the address, in
`search`, beside what else the address says, such as the kind of the
principals in `kind` and the type of the activity: a link and a reload keep
it, and Back leads to the page before the search and not through what was
typed. A search that finds nothing says what was searched for, and no search
is an error.

On a narrow screen the namespaces, the repositories, the tags, what a
manifest lists, the principals and the tokens aren't in columns: each is a
block, with its name at the top and a label at every other value, so that
nothing scrolls sideways and nothing is left out. A command and a digest go
on in the next line. Only JSON scrolls, in an area of its own that takes the
focus, so that the keyboard scrolls it, and that has a name for a screen
reader.

A digest is cut short where it is one of many, and is whole without a mouse
too: it links to the page of its manifest, or the JSON on the same page has
it whole. In the activity, the digest of what was deleted has no such page:
a press opens it in place, as text to select, with a button that copies it.
An entry of several events has it cut short as text only, and a press opens
it in the list under the entry.

A link among words is underlined, as its color alone doesn't tell it from
them. It isn't in the header, in tabs and in a table, where a link stands by
itself.

A name that is too long for its line breaks after a slash, a hyphen, a
period, a colon or an underscore, and in other places only where a part
between two of them is too long by itself. A command breaks at its spaces
first, and a word of it as a name does, though never between the hyphens
that begin a flag and the name of the flag.

A modal dialog asks before a namespace becomes public or private or is
deleted, before a grant is removed, before a principal is disabled,
enabled, made a global admin or no longer one, or deleted, and before an
access token, a repository, a tag or a manifest is deleted. One dialog is
open at a time. A dialog opens with the focus on the first control of its
body, and one that has none there, as a question, on the button that leaves
it. Its title names what the action is about, a sentence says what follows,
and its button names the action, in red only for what can't be undone. While
the action runs the dialog stays, and so it does when the action fails, with
the error in view at its top. A page that was on its way before the dialog
opened comes under it then, and says what the action did. A dialog that
waits for no answer closes with the page that it was on. Escape and a click
outside close a question, and the focus goes back to the button that opened
it, or to the heading of its list when that button is gone.

The question about a repository says how many tags it has, that they and all
of its manifests go, also those that no tag names, and that this can't be
undone. Of a repository without tags it says so, and that all of its
manifests go. The status line says afterwards how many tags and manifests
went, as the API answers.

The question about a tag says that its manifest stays, and that whoever
wants the image gone deletes the manifest on its page: without retention
rules, deleting tags alone frees nothing. The question about a manifest says
only what applies to that one, from what the page has loaded: the names of
the tags that go with it, all that the API gives, or that no tag names it,
that the manifests that it lists and those that refer to it go too, unless
something else keeps them, and which indexes list it. These go on listing
it, and a pull through one of them that needs it fails from then on. Of a
manifest without all of these it says that no tag names it and that nothing
goes with it. It doesn't promise that signatures go: one that cosign stores
under a tag, `sha256-<hex>.sig`, is no referrer and stays. A manifest or a
tag that changed since the page was loaded is deleted as it is now, without
a check.

The questions about a namespace say how many repositories they are about,
and the one that deletes it says which namespace takes them then. Where that
one has another visibility, it says what this means for them: that anyone
may pull from them then, or only those with a grant there. A namespace whose
repositories no other one takes can't be deleted (§7.2): its button opens a
dialog that says so in place of the question, names the first of the
repositories and offers no action. The same dialog takes the place of the
question when the API refuses because another admin has changed something
since the page was loaded, and any other refusal shows in the question.

The press that opens a dialog does nothing in it. Presses that follow one
another on one spot, as those of a double click or a double tap do, belong
to the page or the dialog that the first was on, and do nothing on another,
as on the page that a link led to, until they pause or have gone on for a
second and a half. Nor do they press what comes in the place of the control
that the first was on, as when a button takes its own row out of a list. A
press on another spot counts at once, but a dialog takes none, from a mouse,
a finger or a key, until it has shown for 0.3 s, as it may open with the
answer to a request. Enter held down presses one button only. None of these
runs an action whose question only just showed.

The forms that create a namespace, a robot and an access token and that add
and edit a grant are dialogs too. The button that adds to a list is next to
its title. An error that is about a field, such as a prefix that is taken,
shows at that field, which gets the focus, and any other at the top. What
was entered stays, and Escape or a click outside asks before it is lost.
While nothing is entered, Enter in a field doesn't submit the form, though
its button does: an empty prefix is a valid one, and a second Enter on the
button that opened the form would create the root namespace.

The description of a repository is edited in such a dialog too, from the text
that the page has: a save overwrites what someone else saved meanwhile. The
dialog counts the characters as the API does, code points without the white
space at both ends, and says when they are too many, but the API alone
refuses a text. Whatever it refuses shows at the top. The dialog also says
that the activity keeps earlier texts, as the event of each has it (§3) and
whoever may pull from the repository reads it there. The page shows the text
of the answer, and the status line says that the description was saved, or
removed where that text is empty. Enter starts a new line in the text, but
the Enter that opened the dialog does not, however long it is held.

Whoever may push to a repository writes its description, so the text is
isolated wherever it shows: a character in it that turns the direction of
writing reorders nothing around it. A URL that is a link is isolated in it
in the same way and ends at such a character, so that it reads as the
address that it leads to.

A new access token shows in a dialog that takes the place of the one that
created it, as nothing shows it again: the token and the command that logs
in with it, each with a button that copies it, of which the first has the
focus. Only its button, Done, closes it: neither Escape nor a click outside
does, nor a page that was on its way and comes under it. Back or a link
asks "Leave without saving?" and goes on once that is answered, and the
browser asks when its tab is closed or reloaded. The status line says that
the token was created once the dialog is closed.

The grants of a namespace and those of a principal are a table with
everything that each of them gives, and on a narrow screen a list of blocks.
One dialog adds a grant, for one of the principals that have none in the
namespace or in one of the namespaces where the principal has none, and
edits the permissions of a grant. It has a box for each permission, which
says what that allows. A box that another checked one includes is checked,
can't be changed and says why, as pull is included in push. Tab reaches it
all the same. The grant gets the fewest permissions that give what is
checked.

An admin of the namespace who isn't a global admin can take admin from its
own grant, or remove it. The dialog says before that an admin has to give it
back. On the page of the namespace the first ends on its repositories, which
have no tabs beside them for it any more, and the second on the list of
namespaces. Back then skips the grants, which it may not open any more. On
the viewer's own page both end there, as its own grants are its to see, but
it can't change that one any more, and the header shows Principals only while
it still administers a namespace.

Retention rules are saved only from a dialog that shows what they delete,
as the tags don't come back. While the rules in the editor differ from the
stored ones, a bar at the bottom of the view says that they aren't saved,
and discards the changes or reviews them. The review asks for a dry run
(§8.1), and the dialog lists the tags that it names, says how many more
there are, and saves exactly the rules that the dry run was asked for. Its
button is red when tags go. While the answer is on its way the bar says
that the page is looking, and an edit calls the dialog off. The untagged
manifests that would go aren't counted. Stored rules that can delete
something show the same list without saving.

Every field that is wrong is marked, with an error under it that has the
name of the field on the page and not the one in the API, and the first of
them gets the focus. The errors come from the dry run. The page finds only
what it can't ask the API: a count that isn't a number, or is one that the
API can't read. A list without a rule isn't reviewed either, and the page
says so as soon as the last rule is gone.

Leaving a page with rules that aren't saved asks the same question as a
form that was filled in, "Leave without saving?": a link, such as another
tab of the namespace, Back and Forward, and signing out ask, and go on to
where they lead once the changes are discarded. When the tab of the browser
is closed or reloaded, the browser asks in its own words. An action of a
dialog that leads to another page doesn't ask.

What an action changed shows in one status line, under the header of every
page: "Removed the grant of deploy in team/". It is announced to a screen
reader, its place is always kept free, so that nothing on the page moves,
and it stays in view until it is dismissed, the next action or the next
page, other than one that was on its way already. An action that leads to
another page, such as deleting a namespace, says there what it did.

Every page, signed in or not, shows the banner of the configuration at its
top, if it has one (§10): a notice of maintenance, or what a demo is and
how to sign in to it. It is plain text, set by whoever runs the registry,
and the UI renders it as text: an `http` or `https` URL in it is a link,
and a line break starts a new line. Nothing else in it is markup, so the
banner can't run a script or bring a style that the content security
policy would refuse. Like the rest of the configuration, it changes with
a restart.

Everything the UI does goes through `/api/v1`, which is also the automation
surface. A browser authenticates with the session cookie, and CSRF protection
is `SameSite` cookies plus a required custom header on mutating requests:
`X-Shelter-CSRF`, with any value, on every request that isn't a `GET` or a
`HEAD` and that a cookie says who sends. Another site can make a browser
send its cookies, but not that header. Automation sends a token and needs
neither.

A browser gets and loses its cookie under `/auth`:

| Request                | What                                                |
| ---------------------- | --------------------------------------------------- |
| `GET /auth/methods`    | `{"oidc": true}` where there is a provider to sign in with |
| `GET /auth/session`    | `{"principal": {…}}` for the principal that signed in, as `principals/self` has it, or `{"principal": null}` |
| `POST /auth/session`   | sign in with `{"token": "…"}`, or with `{"name": "…", "password": "…"}` as the token service takes them |
| `DELETE /auth/session` | sign out                                            |
| `GET /auth/oidc`       | to the provider, and from there to `/auth/oidc/callback`, which signs the user in and goes on to the path that `return_to` named, or to `/` |

The two that sign in and out need the header as well. The two that lead
through the provider are followed by a person, so what goes wrong there
sends the browser to the sign-in page of the UI, which leads back to the
same `return_to`: `/sign-in?error=expired`. The code in `error` names what
went wrong (`refused` by the provider, the provider away, the principal
`disabled`, the database `read-only`, …), and the page says it in words of
its own. A message in the link would let anyone show words of their own
on the registry's page, so the provider's description of a refusal goes
to the log only, as the cause of every other failure does. The others
answer as the API does: the cookie of a session that is over gets `401`,
which takes the cookie away.

The API speaks JSON and names what it manages by id:

| Path under `/api/v1`                   | What                                |
| -------------------------------------- | ----------------------------------- |
| `namespaces`, `namespaces/{id}`        | create, list, set visibility, delete |
| `namespaces/{id}/grants`, `…/grants/{principal}` | list, set and delete grants |
| `namespaces/{id}/retention`, `…/retention/dry-run` | read and set the rules, list the tags that rules would delete |
| `principals`, `principals/{id}`        | create robots, list, disable, make admin, delete |
| `principals/{id}/grants`               | list the grants of a principal, by the prefixes of their namespaces |
| `principals/{id}/tokens`, `…/tokens/{token}` | list, create and delete tokens |
| `repositories`                         | list the repositories that the caller may pull, by name, with `search` for a part of the name and `namespace` for the id of the namespace that they belong to |
| `repositories/{name}`, `…/-/tags`      | read a repository, set its description and delete it with all that it has, and list its tags newest first or by name (`sort=name`) |
| `…/-/manifests/{reference}`, `…/-/manifests/{reference}/config` | read a manifest by tag or digest and the config of an image, and delete a tag or a manifest |
| `events`                               | list the history that the caller may see, the most recent first, of one `repository`, of those with `search` for a part of their names, or of one `type`: `pushes`, `deletions`, `retention` or `changes` |
| `ui`                                   | read the banner of the configuration, `{"banner": "…"}` or `{"banner": null}`, which takes no credentials |

- A global admin may do all of it. The admin of a namespace sets its
  visibility, edits its grants and its retention rules, and lists the
  principals to know whom to grant what. Every principal sees the
  namespaces it has a grant in, and itself with its grants: `self` in
  place of a principal's id names the caller.
- A namespace says how many repositories it has, in `repositories`: its
  own and not those of the namespaces inside it. It is `null` for a caller
  that has a grant there but may not pull. To a global admin it also names
  the namespace that takes its repositories when it is deleted, in
  `outer`: `{"id": …, "prefix": "…"}`, or `null` where the registry has no
  namespace that takes every name this one takes (§7.2). `DELETE` refuses
  a namespace that has repositories and no `outer` with `409`.
- An admin of a namespace who isn't a global admin gets the grants of
  another principal in the namespaces it administers only: those that the
  grants of each namespace show it anyway. Any other would tell it of a
  grant it may not read, if not of a namespace it may not know of.
- What a principal may not know of is answered like what doesn't exist,
  with `404`. What it may know of but not do gets `403`, and a change that
  the state of the registry rules out gets `409`: a prefix or a name that
  is taken, a namespace that repositories still need, a change to a
  managed principal.
- A repository is named by its name, which has `/` in it: the path goes
  on after `/-/`, which no repository name has as a component. The
  repositories are what an anonymous pull and the catalog take them to
  be: the API reads them without credentials too, for what is public, and
  answers for one that the caller may not pull from as for one that
  doesn't exist. A repository names its namespace by its prefix, and by
  its id to a caller that may know of the namespace: a public namespace
  doesn't make its id known. So the list of the repositories of one
  namespace is for such a caller only. It has those that belong to the
  namespace itself (§7.2), not those of the namespaces inside it, and any
  other caller gets the `404` of a namespace that doesn't exist.
- `PATCH` on `repositories/{name}` with `{"description": "…"}` is for who may
  push in the namespace, and answers with the repository as `GET` does. A
  description is plain text of at most 2000 characters. The API makes every
  line break a `\n`, removes the white space at both ends, and refuses a
  control character other than a line break or a tab. The empty text removes
  the description. The last write wins, and one that changes nothing records
  nothing. A description doesn't create a repository: one that the registry
  doesn't have gets `404`.
- `DELETE` on `repositories/{name}` and on `…/-/manifests/{reference}` is for
  who may delete in the namespace. That is enough without `pull`, as it is
  for the registry API, so such a caller learns here which repositories
  exist, though it can't read them. The answer is how much went:
  `{"tags": 2, "manifests": 6}`.
- By a tag, the delete of a manifest deletes the tag alone, as the registry
  API does (§4). By a digest it deletes the manifest with its tags and its
  place in the indexes that list it, as the registry API does too, and then
  what that manifest alone kept, which the registry API leaves: whoever
  deletes an image here means its platforms and its signatures too, and
  without retention rules nothing else would delete them. Those are the
  manifests that it listed as an index and those that refer to it as their
  subject, if nothing else keeps them, then what these alone kept, and so
  on. Something else keeps a manifest when a tag names it, an index that
  stays lists it or the repository has the subject that it refers to. These
  are the conditions of retention (§8.1) without the age. A manifest without
  a tag that the deleted one didn't lead to stays.
- All of that is one transaction. The manifests that go along are locked and
  looked at again as those that retention deletes are, so a push at the
  same moment is as safe (§8.1): one that tags such a manifest or lists it
  in an index keeps it, or finds it gone. The deletes by digest of this
  API take turns in a repository, by an advisory lock. Of two at the same
  moment, each would otherwise still see the manifest that the other
  deletes, and what both kept, such as a platform that two indexes list,
  would stay. The deletes by tag and those of the registry API take
  nothing along, and don't take the lock.
- The delete of a repository goes in steps. First its tags and manifests go,
  1000 manifests at a time with the tags that name them, each batch in a
  transaction of its own with its events, which takes its turn with the
  deletes by digest. Nothing has to stay consistent between two batches, as
  all of it goes. Then the upload sessions end that no request has, whatever
  their age, as the janitor ends stale ones (§5.5). In one last transaction
  go the links to the blobs that no manifest uses, and the row if the
  repository has nothing left (§8.2, which has the races with a push), or
  else its description, which `repository.delete` tells of alone. It takes its
  turn as the batches do. A session that the store didn't end keeps the row
  too, and the janitor and GC remove both later. That is logged, and is no
  error: what the repository held is gone.
- The last transaction of that delete appends `repository.delete` (§3), with
  the counts of the answer, if the request deleted a tag or a manifest or
  removed the row or the description. So the event says that the delete
  reached its end, also where an upload keeps the row, and the history has
  none for a request that failed before.
- The delete of a repository runs to its end when its client goes away, as
  a request to the registry API does (§5.3), so a proxy that gives up on a
  long one doesn't stop it. One that fails half-way, or that a restart cuts
  off, leaves done what its batches committed, and the same request again
  goes on from there and counts only what was left. Of two at the same
  moment each counts what its own batches deleted, so the later one may
  answer with zeros, and appends no `repository.delete` if it found the row
  gone too. No delete touches a repository that a push created anew after
  the delete began. A repository that has no tags and no manifests is
  removed too, with zeros in the answer and in its event.
- The repositories, the tags and the events come in pages of at most 100,
  which `limit` makes smaller. A page that isn't the last has `next`,
  which `after` takes to read the page after it. A page of events looks
  through at most 10 000 of them, so that a caller who may see few costs
  no more than one who may see all: it can have fewer events than asked
  for and still have `next`. `type` and `search` choose from what the page
  looked through.
- `search` is a text that a name of a repository has in it, in upper or
  lower case, and one that no name can have finds nothing. The events
  that have no repository, which are the administrative ones but for a new
  description, are in no search.
- The names in an event decide who sees it, as the registry has them now:
  an event of the past goes to whoever may see what has its names today.
  An event that has no repository has, next to the prefix and the name in
  its `detail`, the ids of the namespace and of the principal that have them
  now, if there are any.
- The size of a manifest is that of the blobs it uses, and for an index
  that of the blobs of the manifests it lists as well, each blob counted
  once, from what the database knows. The platforms of an index are read
  from its manifest, up to 256 KiB of it. The manifest view gets the
  manifest as it was pushed, with what the database knows of it: its
  tags, the manifests it lists that the repository has, its referrers and
  the indexes that list it, at most 100 of each. The config of an image is
  read from the bucket, and served if it is JSON of at most 1 MiB.
- An error is `{"error": "…"}` with a message for a person. A request
  body with a member the API doesn't know is refused, as a config key is.
- Retention rules that aren't valid (§8.1), in a request that sets them or
  in a dry run, are refused with `errors` next to `error`: every field
  that is wrong, in the order of the rules and of the fields in a rule,
  while `error` is about the first of them alone. An entry is
  `{"rule": 3, "field": "younger_than", "message": "…"}`. `rule` counts
  the rules from 1 and is left out for what isn't in a rule, `field` is
  `keep`, `pattern`, `most_recent`, `younger_than` or
  `delete_untagged_after`, and `message` is what `error` would say of the
  field, without the number of the rule. Of more than 100 rules, only the
  first 100 are looked at one by one. A body that isn't a set of rules at
  all, such as one with a text for a number, gets `error` alone.
- A token is in the response that creates it and nowhere afterwards. No
  response may be stored by a cache.

## 10. Configuration and deployment

The config file holds what the process needs to start, and the limits and
periods of the registry as a whole:

```toml
listen = "127.0.0.1:5000"
external_url = "https://registry.example.com"
metrics_listen = "127.0.0.1:9090"       # optional: /metrics
trusted_proxies = ["127.0.0.1/32"]      # optional: who names the client address, §7.4
proxy_protocol = false                  # optional: they name it in a PROXY protocol header
max_concurrent_uploads = 16             # optional, §5.4
anonymous_requests_per_minute = 3000    # optional, §7.4
gc_grace = "6h"                         # optional, §8.2
upload_ttl = "24h"                      # optional, §5.5
scrub_sample = 100                      # optional, §8.3
content_events_ttl = "90d"              # optional, §8.4
change_events_ttl = "730d"              # optional, §8.4

[database]
url_file = "database-url"
fallback_url_file = "database-url.fallback"        # optional, §10.1

[storage]
endpoint = "https://s3.example.com"
region = "us-east-1"
bucket = "shelter"
credentials_file = "s3-credentials"
part_size = "16MiB"

[auth]
secret_file = "secret"
previous_secret_file = "secret.previous"           # optional, §7.3
principals_file = "principals.toml"                # optional, §7.1

[auth.oidc]                                        # optional
issuer = "https://auth.example.com"
credentials_file = "oidc-credentials.json"
bootstrap_admin = "admin@example.com"              # optional, §7.1

[ui]
banner = "Read-only on Saturday from 10:00 UTC"    # optional, §9
```

shelter reads `/etc/shelter/config.toml`, or the file that `--config` names.
A key it doesn't know is an error, so a typo can't pass for a setting. A
relative path in the file is taken from the file's directory.
`shelter config-check` checks the configuration and exits.

- Secrets are read from files, so systemd credentials and container secret
  mounts both work. The `credentials_file` of `[storage]` is in the format
  of the AWS shared credentials file, and its `default` profile is used.
- The `credentials_file` of `[auth.oidc]` is a JSON object with the
  `client_id` and the `client_secret` that the provider knows the registry
  by. The provider has to take `/auth/oidc/callback` at `external_url` as
  a redirect URI, and `issuer` is spelled the way the provider spells it,
  down to a slash at its end.
- Logs go to standard error, as lines for people to read.
  `--log-format json`, or `SHELTER_LOG_FORMAT=json` in the environment,
  writes a JSON object on a line of its own for each event instead, for a
  log pipeline: the fields of the event at its top, and those of the
  request that it belongs to, such as `uri` and `source`, under `span`. The
  format isn't set in the config file, because the log starts before the
  file is read, to report what is wrong in it. The `RUST_LOG` environment
  variable sets the level, which is `info` by default, and can filter by
  module. A request is logged when its response starts, with its `status`
  and the `latency_ms` until then.
- Where standard error is the stream that systemd names in
  `JOURNAL_STREAM`, by its device and inode, each line of the log starts
  with the priority of its event as `<N>`, which the journal takes off it,
  so that `journalctl -p` selects by it. The journal keeps the time and the
  priority itself, so a line of text has no time and no level there. A JSON
  object keeps both: a pipeline that reads the journal gets the same object
  as from anywhere else.
- `shelter config-check` runs the checks of a start that depend on nothing
  but the configuration and the files it names, the principals file
  included, and gives the same errors through the same log, with exit code
  1. It connects to nothing, listens on nothing and writes nothing, so it
  can run beside the process that serves, before a restart. It reads the
  files rather than skipping one that is missing, since a start would fail
  without it: to check with the credentials of a systemd unit, it runs in
  one. A start makes the same checks before it connects to the database, so
  a mistake that they find stops it before anything is migrated.
- shelter ships as `.deb` and Arch packages with a hardened systemd unit
  (`DynamicUser`, `ProtectSystem=strict`, no writable paths), and as a
  container image. The unit hands the configuration and the files it names
  to shelter as systemd credentials, so that in `/etc/shelter` they can be
  readable by root alone. A credential keeps the name of its file, and the
  configuration names its files relative to its own directory, so it finds
  them among the credentials. A file that the unit doesn't load, such as
  the principals file, takes a `LoadCredential=` line in a drop-in. A
  reload reads the principals file again. On systemd 260 or later the
  credentials are copied anew before it. The `.deb` leaves the unit
  disabled until it is enabled, as the configuration needs filling in
  first, and restarts it after an upgrade if it runs.
- A release is versioned `1.N`, N being the number of commits on `main`, so
  versions only go up, though not one by one. The first number goes up when
  a registry can't upgrade without changing its setup, such as a setting or
  the PostgreSQL that it runs on, and the notes of a release name what an
  upgrade to it asks of an operator. A release has the packages and
  archives of the binary for x86_64 and aarch64 Linux, built against the
  glibc of Debian bookworm, and the image `cr.shl.dev/shelter` for both,
  tagged with the version, with its first number and `latest`. The image
  runs shelter as an unprivileged user and reads
  `/etc/shelter/config.toml`, so the configuration and the files that it
  names are mounted there, readable by that user.
- shelter needs PostgreSQL 15 or later, the oldest release that the
  PostgreSQL project still supports, and doesn't start on an older server.
  CI runs the tests on 15 as well as on the latest release, so a migration
  or a query that needs a later one can't come in unnoticed.
- Migrations are embedded `sqlx` migrations, run at startup under a lock, so
  instances can start together. An instance doesn't start on a schema that
  a newer version has migrated, nor on an older one that it can't migrate
  (§10.1).
- The bucket should have a lifecycle rule for incomplete multipart uploads
  (§5.5).
- `doc/reference.json` describes the settings, the command line, the
  environment and the metrics as the code has them, for the documentation
  to show: a JSON Schema of the config file, made from the structures that
  the file is read into and the doc comments of their fields, the arguments
  that the command line is parsed with, the variables of the environment
  that shelter reads besides those of the arguments, the table of metrics
  that `/metrics` writes the help of each metric from, and the pages of
  `doc/` that explain each of them. A test fails when the file differs
  from what the code generates, so the tag of a release has the reference
  of its own code, and two releases' files say what changed between them.
  The file says which version of its format it is in.
- On `SIGTERM` or `SIGINT` shelter stops accepting connections and lets
  requests finish, for up to 30 seconds. A second `SIGTERM` or `SIGINT`
  ends that wait at once. An upload cut off by the deadline or by a second
  signal keeps its session, and its client can go on with it once the
  claim of the request has run out (§5.3). The metrics are served until the
  process ends.

### 10.1 A read-only database

The pull path writes nothing. Tokens are verified without the database,
manifests and blobs are only read, and a login with an access token only
notes its use in memory: each instance writes `last_used_at` off the
request path, at most once an hour per token. So when the database is
read-only, as a hot standby is, shelter keeps serving pulls and issuing
tokens. Writes fail cleanly: pushes, deletes, sign-ins and UI changes get
`503`, and the background jobs wait. Nothing has to be configured. Point
shelter at an address that follows the primary, and it degrades and
recovers with the database.

- shelter finds out from the database, not from its configuration: a write
  that the database refuses because it is read-only is answered with `503`,
  and under `/v2/` with the code `UNAVAILABLE`, which the spec doesn't have
  and the reference implementation answers with. That includes the `HEAD`
  of a pusher for a blob that garbage collection has marked (§8.2): it
  can't be promised to stay.
- Before each pass, a background job (§5.5, §8) asks whether the database
  is read-only. While it is, the job asks again every 10 seconds, and its
  pass is neither run nor counted as failed. The writes of `last_used_at`
  wait the same way, with the uses kept in memory. A credential check that
  fails is counted in the memory of its instance alone (§7.4).
- shelter starts on a read-only database whose schema is up to date. It
  can't migrate one, so it doesn't start on an older schema there. The
  managed principals (§7.1) can't be written either: the passwords of the
  file count at once, for the managed principals that the database has,
  and the database gets the rest of the file once it takes writes.
- A standby that is promoted takes writes on the connections that shelter
  has to it. When the address comes to lead to another server, the
  connections to the old one break and are opened again. For the case
  where the old server keeps answering, as a standby does that the address
  only moved away from, no connection is used for more than five minutes.

Where no address follows the primary, or where the primary can be out of
reach while a standby nearby still answers, `fallback_url_file` names a
database to fall back to: a hot standby of the database of `url_file`,
such as one on the host of the instance, or the primary itself at another
address. shelter uses the database of `url_file`, the primary, for as long
as it answers, for reads too, so that a pull right after a push never
misses it to the lag of replication: reads are not split between the two.
While the primary doesn't answer, requests and jobs go to the fallback, and
what this section says about a read-only database applies there.

- Every 2 seconds shelter asks the primary whether it answers, on a
  connection of its own, and gives it 5 seconds to. A primary that refuses
  the connection or doesn't answer in time sends requests to the fallback,
  and once it answers again they go back to it at once, without waiting for
  the connections to the fallback to end. A primary that answers but is
  read-only counts as one that answers.
- A request that began on the primary isn't taken over by the fallback: it
  fails, and its client tries again. When the host of the primary went
  away without a word, the request waits until the operating system gives
  up on the connection, long after its client has given up on the request.
- shelter starts on the fallback if the primary doesn't answer then and the
  schema of the fallback is up to date. A primary that answers with an
  error, such as a password that it refuses, is an error, as without a
  fallback.
- Each instance decides for itself, and logs a warning when it turns to the
  fallback. The metrics say which database is in use and whether the
  fallback answers (§10.2).

### 10.2 Health and metrics

`/healthz` answers `ok` for as long as the process serves requests. It says
nothing about the database or the object store. Every instance shares them,
so a proxy that took instances out of rotation for them would take them all
out at once, and a registry that could still serve pulls (§10.1) or at
least say what is wrong would answer nothing. What shelter depends on shows
in the metrics instead. Health checks are neither logged nor counted. Where
the proxies begin their connections with a PROXY protocol header (§7.4),
their health checks have to as well.

`/metrics` is served in the Prometheus text format on `metrics_listen`, a
listener of its own that takes plain HTTP, no PROXY protocol header and no
credentials: it belongs on an address that only the monitoring reaches.
Each instance counts for itself and starts from zero.

| Metric | What |
| ------ | ---- |
| `shelter_http_requests_total{endpoint,method,status}` | requests answered. `endpoint` is the path with its parameters named, such as `/v2/{name}/blobs/{digest}`, or `unmatched` |
| `shelter_http_request_duration_seconds{endpoint,method}` | a histogram of how long requests took until the head of their answer, in buckets from 5 ms to 60 seconds. The body of an answer, such as a blob that is pulled, is not in that time; the body of a request that is read before the answer, such as the bytes of an upload, is |
| `shelter_blob_bytes_received_total`, `shelter_blob_bytes_sent_total` | bytes of blobs pushed and pulled |
| `shelter_storage_writes_refused_total` | uploads that failed because the object store refused a write, as it does when the bucket is full (§4). They are answered with `403`, which an alert on `5xx` answers doesn't see |
| `shelter_rate_limited_requests_total{limit}` | requests refused for a limit (§7.4): `source_failures`, `name_failures` or `anonymous` |
| `shelter_upload_slots`, `shelter_upload_slots_in_use` | `max_concurrent_uploads` (§5.4), and the requests that bring bytes of a blob right now |
| `shelter_upload_sessions`, `shelter_deletion_queue_length` | rows in the database, read when the metrics are |
| `shelter_database_up` | whether the database in use answered that read within 5 seconds. Without it, the two above and the one below are left out and the rest is still served |
| `shelter_database_read_only` | whether the database in use refused writes then (§10.1) |
| `shelter_database_fallback_in_use`, `shelter_database_fallbacks_total` | whether requests go to the database to fall back to, and how many times since the start they went to it (§10.1). Only with a fallback |
| `shelter_database_fallback_up` | whether the fallback answered within 5 seconds when the metrics were read. Only with a fallback |
| `shelter_job_passes_total{shelter_job,result}` | passes of a background job that ended `ok` or `failed`. The jobs are `retention`, `gc`, `janitor`, `scrub`, `deletions` and `events`, which runs only where the history is pruned (§8.4). A pass that waits for a read-only database is neither |
| `shelter_job_last_success_timestamp_seconds{shelter_job}`, `shelter_job_last_duration_seconds{shelter_job}` | when a job last passed without failing, and how long its last pass took. Absent until there is one |
| `shelter_retention_tags_deleted_total`, `shelter_retention_manifests_deleted_total`, `shelter_retention_failures_total` | what retention deleted, and the namespaces and repositories it had to leave (§8.1) |
| `shelter_gc_blobs_unlinked_total`, `shelter_gc_blobs_deleted_total`, `shelter_gc_repositories_removed_total` | what garbage collection removed (§8.2) |
| `shelter_janitor_uploads_ended_total`, `shelter_janitor_failures_total` | stale upload sessions ended, and those that couldn't be (§5.5) |
| `shelter_scrub_objects`, `shelter_scrub_missing_blobs`, `shelter_scrub_corrupt_blobs`, `shelter_scrub_unread_blobs` | what the last scrub found (§8.3). Absent until there is one. Anything but 0 missing and corrupt blobs is worth an alert |
| `shelter_scrub_orphans_total`, `shelter_scrub_blobs_rehashed_total` | objects that scrubs queued for deletion, and blobs they hashed again |
| `shelter_deletions_objects_deleted_total`, `shelter_deletions_failures_total` | objects deleted from the store, and deletions that failed and stay queued |
| `shelter_events_deleted_total` | events deleted from the history because it keeps them no longer (§8.4) |
| `shelter_build_info{version}`, `process_start_time_seconds` | the version that runs, and since when |

A job's counters count the passes that ended well: what a pass did before
it failed is not in them. A request whose client went away before the
answer is not counted either. The label that names a job is `shelter_job`
and not `job`, which a Prometheus server gives the target it scrapes.

`examples/grafana/shelter.json` is a Grafana dashboard of these metrics,
for a data source of the Prometheus type. Its variables name the job that
the instances are scraped as and the label that tells them apart:
`instance`, or another name where the metrics come another way, such as
`service.instance.id` through OpenTelemetry. The queries write that label
in quotes, which Prometheus takes from version 3 on, so that its name can
have dots. They add up the counters of the instances for the registry and
split them by instance, and of the gauges that every instance reads from
the database, they show one value, as the instances report the same.

## 11. Moving from another registry

1. Run shelter beside the old registry under a temporary name.
2. Recreate the access model as namespaces and grants. Robot credentials from
   an htpasswd file can go into the managed principals file as they are
   (§7.1), so machines keep their passwords.
3. Copy every repository with `regctl image copy --digest-tags` or
   `skopeo sync`. Copy by digest, including referrers, and keep the tags.
4. Verify by comparing digests from `tags/list` and manifest `HEAD` across
   both registries.
5. Point the registry's name at shelter, and keep the old registry read-only
   for a while before removing it.

## 12. Milestones

| #  | Scope                                                                  |
| -- | ---------------------------------------------------------------------- |
| M1 | Pull and push on the object store and PostgreSQL, no auth: manifests, tags, referrers, uploads as rows, events. Conformance suite green. docker, podman and crane push/pull in CI. |
| M2 | Token service, access tokens, robots, managed principals, namespaces, grants, anonymous pull. |
| M3 | Retention, GC, upload janitor, scrub. Metrics and health. Read-only database. |
| M4 | UI: browse, namespaces and grants, tokens, sign-in by OIDC and by token. |
| M5 | Packages, container image, operator documentation.                     |
| —  | Later: public-only edge caching, presigned redirects, webhooks, groups from OIDC claims, immutable tags, quotas, a pull-through cache. |

## 13. Open questions

- **Webhooks.** `events` is the outbox. What a delivery looks like, what
  is promised about retries and ordering, and how pruning the history
  (§8.4) leaves an event until it is delivered are undecided.
- **Groups.** Grants are per principal. Mapping an OIDC group claim to grants
  would save large teams the bookkeeping, but it makes the provider part of
  the authorization path.
- **Robots owned by a namespace.** Today only global admins create robots.
  Letting namespace admins create robots that can only be granted inside
  their namespace would let teams manage their own CI credentials.
- **Retention by last pull.** "Not pulled in 90 days" needs the pull path to
  record something. A batched counter would keep it off the request path, but
  it ends the rule that pulls write nothing (§10.1).

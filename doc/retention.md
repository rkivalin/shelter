# Retention and cleanup

A registry grows with every push, and nothing that is pushed goes by
itself. shelter has background jobs that remove what the rules of a
namespace no longer keep and what nothing uses any more. Every instance runs
them while it serves pushes and pulls, and the passes of several instances
don't get in each other's way.

| Job          | What it removes                                         | When                      |
| ------------ | ------------------------------------------------------- | ------------------------- |
| retention    | tags and untagged manifests that the rules of their namespace don't keep | hourly       |
| gc           | blobs that no manifest uses, and empty repositories     | hourly                    |
| deletions    | the objects of deleted blobs from the bucket            | every minute              |
| janitor      | uploads that took no bytes for `upload_ttl`             | hourly                    |
| scrub        | objects in the bucket that the database doesn't know    | an hour after the start, then daily |
| events       | events of the history that it no longer keeps           | hourly, if it is limited  |

A pass of a job logs what it removed, and the metrics count it
([Monitoring](monitoring.md)). On a read-only database, the jobs wait.

## Retention rules

A namespace without retention rules keeps everything. Its admin sets them
on the Retention tab of the namespace's page. "Review and save" there shows
which tags the changed rules would delete at the next pass, and the rules
are saved from that list only. "Show what they delete now" shows the same
for the rules that are saved already. Neither counts the untagged manifests
that would go. The rules are JSON:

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

- `keep` lists the rules that keep tags. A rule keeps the tags of a
  repository that match its `pattern` and meet every condition that it
  sets: `most_recent` keeps that many of the matching tags, those pushed
  last, and `younger_than` keeps those pushed within that time. A tag that
  no rule keeps is deleted, and without `keep` no tag is. The rules above
  keep `latest`, the 5 commit tags pushed last and the version tags of the
  last 180 days, in every repository of the namespace.
- `delete_untagged_after` deletes a manifest that no tag names and that
  was last pushed longer ago than that. Without it no manifest is.

`younger_than` and `delete_untagged_after` are durations, such as `"36h"`
or `"90d"`, and both go by when a tag or a manifest was last pushed, not
pulled.

A pattern is a regular expression that matches anywhere in a tag, so anchor
it with `^` and `$`. A tag is ASCII, and so are the classes of a pattern:
`\d` is `[0-9]` and `\w` is `[0-9A-Za-z_]`. The engine has no look-around
and no backreferences, and takes time linear in the length of the tag, so
no pattern can stall the job. A `keep` with no rule in it would keep no
tag, and is refused, as are more than 100 rules and a pattern of more than
1000 bytes.

What else retention keeps and deletes:

- **A manifest that an index lists** is kept with the index: an image for
  several platforms keeps its manifest for each.
- **A referrer**, such as a signature or an SBOM, is kept for as long as
  the repository has the manifest that it refers to, and deleted with it.
- **The rules of a namespace** are for the repositories that belong to it.
  A namespace inside it, such as `team/web/` inside `team/`, has rules of
  its own or none.
- **What retention deleted** shows in the history, with the namespace
  whose rules deleted it, and on the activity page as one entry for each
  run.

A tag that is pushed again while the job runs stays, and the next run looks
at it again. A push that needs a manifest that the job is deleting fails
with `MANIFEST_BLOB_UNKNOWN`, and works when the client pushes again.

Without `delete_untagged_after`, the manifests that a tag no longer names
stay for good: a tag that is pushed again for every build, such as
`latest`, leaves a manifest behind each time, with the blobs that it uses.
Most namespaces want it.

The JSON API reads the rules at `GET /api/v1/namespaces/{id}/retention`,
sets them with `PUT` there, and answers which tags rules would delete with
`POST /api/v1/namespaces/{id}/retention/dry-run`, which names the first 1000
of them and counts them all.

## Garbage collection

Retention and the deletes of clients remove tags and manifests. Garbage
collection reclaims the blobs that no manifest uses any more:

1. A blob of a repository that no manifest of the repository uses is
   marked.
2. Once it has been marked for [`gc_grace`](configuration.md#gc_grace), 6
   hours by default, it is removed from the repository. A push that uses
   it again, or a client that finds it in the repository and counts on it
   for a push, clears the mark.
3. A blob that no repository has any more is deleted, and its object goes
   into a queue of objects to delete.
4. The deletions job empties the queue once a minute, and deletes the
   objects from the bucket.

A repository with no manifests, no blobs and no uploads goes too, once
`gc_grace` has passed since its last push.

`gc_grace` protects a push in progress: a client uploads the blobs of an
image first and its manifest last, and garbage collection doesn't take a
blob that was uploaded less than `gc_grace` ago. A push that takes longer
than that between a blob and its manifest fails, and the client pushes
again.

So the space of a deleted image comes back between `gc_grace` and
`gc_grace` plus two hours after the image is deleted: up to an hour until
the next pass marks its blobs, `gc_grace`, then up to an hour until the
pass that removes them. A blob that another image uses, in any
repository, stays: its bytes are stored once.

## Uploads that stall

An upload that a client abandons stays in the database, with its parts in
the bucket. The janitor ends an upload that took no bytes for
[`upload_ttl`](configuration.md#upload_ttl), 24 hours by default, and
deletes its parts. The bucket's lifecycle rule for incomplete multipart
uploads catches the parts of an upload whose process died before it
recorded them ([Preparing the bucket](install.md#preparing-the-bucket)).

## The scrub

The scrub compares the bucket with the database, an hour after an instance
starts and once a day from then on:

- An object that the database doesn't know and that is older than a day
  goes into the queue of objects to delete.
- A blob whose object isn't in the bucket is logged as an error, with its
  digest and its key, and counted in `shelter_scrub_missing_blobs`. It is
  never fixed by itself: the manifests that use it can't be pulled until
  someone pushes it again.
- With [`scrub_sample`](configuration.md#scrub_sample), it reads that many
  blobs back, picked at random, and logs an error for one whose bytes don't
  have its digest, counted in `shelter_scrub_corrupt_blobs`.

Only the objects under `blobs/` with the names that shelter gives them are
compared, and anything else in the bucket is left alone. Those objects
belong to one database, though: a second registry on the same bucket, or
this one started on an empty database or on an old backup, takes them for
objects that it doesn't know, and deletes them. Give each registry a
bucket of its own, and see [Backups](production.md#backups) before
restoring the database.

## The history

The history of what was pushed, deleted and changed, which the activity
page and `GET /api/v1/events` show, is kept for good by default. An event
takes a few hundred bytes, and retention adds one for each tag and manifest
that it deletes. Two settings limit how long events are kept, by their
kind:

- [`content_events_ttl`](configuration.md#content_events_ttl) for pushes and
  deletes of tags, manifests and blobs;
- [`change_events_ttl`](configuration.md#change_events_ttl) for
  administrative changes: namespaces, grants, retention rules, principals
  and access tokens.

An instance with either setting deletes older events once an hour, in
batches of 10 000. The first pass on a long history deletes a lot at once.
The instances should have the same settings; where they differ, the
shortest wins.

# Retention and cleanup

A registry grows with every push, and nothing that is pushed goes by
itself. shelter has background jobs that remove what the rules of a
namespace no longer keep and what nothing uses any more. Every instance runs
them while it serves pushes and pulls.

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
for the rules that are saved already.

Most namespaces want untagged manifests deleted, with
`delete_untagged_after`. Without it, the manifests that a tag no longer
names stay for good: a tag that is pushed again for every build, such as
`latest`, leaves a manifest behind each time, with the blobs that it uses.

As the JSON API has them, rules look like this:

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
it with `^` and `$`. It takes no look-around and no backreferences.

What else retention keeps and deletes:

- **A manifest that an index lists** is kept with the index: an image for
  several platforms keeps its manifest for each.
- **A referrer**, such as a signature or an SBOM, is kept for as long as
  the repository has the manifest that it refers to, and deleted with it.
- **The rules of a namespace** are for the repositories that belong to it.
  A namespace inside it, such as `team/web/` inside `team/`, has rules of
  its own or none.
- **What retention deleted** shows in the history, with the namespace
  whose rules deleted it.

## Deleting a repository

"Delete repository" on the page of a repository in the web UI deletes it,
with all of its tags and manifests. It takes the
[`delete` permission](access.md#permissions) in the namespace.

## Garbage collection

Retention, clients and people in the web UI delete tags and manifests.
Garbage collection reclaims the blobs that no manifest uses any more, once
they have gone unused for [`gc_grace`](configuration.md#gc_grace), 6 hours
by default, and removes empty repositories.

So the space of a deleted image comes back between `gc_grace` and
`gc_grace` plus two hours after the image is deleted: up to an hour until
the next pass marks its blobs, `gc_grace`, then up to an hour until the
pass that removes them. A blob that another image uses, in any
repository, stays: its bytes are stored once.

The blobs that only a deleted repository had don't wait for `gc_grace`: they
go at the next pass.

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

The objects in the bucket belong to one database. **On an empty database or
an old backup, or with the bucket of another registry, the scrub deletes
blobs that are still needed** ([The bucket](production.md#the-bucket)).

## The history

The history of what was pushed, deleted and changed, which the activity
page and `GET /api/v1/events` show, is kept for good by default. An event
takes a few hundred bytes, and retention adds one for each tag and manifest
that it deletes. Two settings limit how long events are kept, by their
kind:

- [`content_events_ttl`](configuration.md#content_events_ttl) for pushes and
  deletes;
- [`change_events_ttl`](configuration.md#change_events_ttl) for changes to
  namespaces, grants, retention rules, principals, access tokens and the
  descriptions of repositories.

# Moving from another registry

shelter can take over the name of another registry, with its images and
the credentials of its machines, while the other registry keeps serving
until the switch.

## 1. Run shelter beside the other registry

Install shelter under a name of its own, such as
`registry-new.example.com`, and make that its
[`external_url`](configuration.md#external_url) for now
([Installing shelter](install.md)).

## 2. Recreate the access

Create a namespace for each part of the registry that a team owns, or the
root namespace alone, and grant people and robots what they had
([Users, robots and permissions](access.md)).

The users of an htpasswd file can carry over with their passwords, as
managed robots: a bcrypt hash, which begins with `$2y$`, goes into the
principals file as it is. This turns the bcrypt lines of `htpasswd` into
robots:

```sh
grep -E '^[^:]+:\$2[aby]\$' htpasswd | while IFS=: read -r name hash; do
  printf '[[robot]]\nname = "%s"\npassword_hash = "%s"\n\n' "$name" "$hash"
done >principals.toml
```

shelter takes no other kind of hash that an htpasswd file can hold, such as
`$apr1$` or `{SHA}`: their users need a new password, or an access token.

## 3. Copy the repositories

Copy each tag by its digest, with its referrers, such as signatures, so
that every digest stays what it was. With
[regctl](https://github.com/regclient/regclient), logged in to both
registries as a principal that may pull everything from the old one and push
everything to shelter:

```sh
old=registry-old.example.com
new=registry-new.example.com
for repo in $(regctl repo ls "$old"); do
  for tag in $(regctl tag ls "$old/$repo"); do
    regctl image copy --referrers --digest-tags "$old/$repo:$tag" "$new/$repo:$tag"
  done
done
```

`regctl repo ls` reads the catalog of the old registry, which some
registries don't serve: list the repositories by hand there. A second run
copies what changed since the first, and skips the blobs that shelter has
already. Manifests that no tag names aren't copied.

Retention goes by when a tag was last pushed, and the copy pushes every tag
anew. Set the retention rules once the copy is done, and check them with
their dry run: for a while, every tag is as young as the copy.

## 4. Compare

Compare the digest of every tag in both registries:

```sh
for repo in $(regctl repo ls "$old"); do
  for tag in $(regctl tag ls "$old/$repo"); do
    if [ "$(regctl image digest "$old/$repo:$tag")" != "$(regctl image digest "$new/$repo:$tag")" ]; then
      printf 'differs: %s:%s\n' "$repo" "$tag"
    fi
  done
done
```

## 5. Switch

1. Make the old registry read-only, or stop its pushes.
2. Copy once more, for what was pushed meanwhile, and compare again.
3. Set `external_url` to the name of the registry, such as
   `https://registry.example.com`, and restart shelter.
4. Point the name of the registry at shelter, in the DNS or in the reverse
   proxy.

A client keeps the credentials that it logged in with for the name of the
registry, so the robots that carried over from an htpasswd file go on as
they were, and everyone else logs in again with an access token. Keep the
old registry read-only for a while, in case something was missed, before
removing it.

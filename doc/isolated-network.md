# An isolated network

shelter needs nothing from the internet. It connects to its database, its
bucket and its OIDC provider, and to nothing else: it doesn't look for
updates or report anything, and the web UI is part of the binary and loads
nothing from elsewhere. In a network without a way out, PostgreSQL and the
object store run inside it too. An OIDC provider is optional: without one,
people sign in to the web UI with access tokens or as managed robots
([Signing in to the web UI](access.md#signing-in-to-the-web-ui)).

## Installing shelter

The packages and the archives of a release install without a network.
Carry them in with `SHA256SUMS`, `SHA256SUMS.asc` and the maintainer's key
from `https://github.com/rkivalin.gpg`, and check them as in [Checking a
download](install.md#checking-a-download). The image goes in as a file,
written by `docker save` outside and read by `docker load` inside.

Where an authority of the network's own signs the certificates of the object
store, the OIDC provider or the database, shelter has to trust it
([Certificates](production.md#certificates)).

## Bringing images in

Images come in as files. A machine that reaches the registry they come
from copies them into a directory, the directory is carried in, and a
machine inside pushes them to shelter from it. The copy keeps every digest,
and the signatures and other referrers of each image come along and stay
valid. With [regctl](https://github.com/regclient/regclient), for a list of
images in `images.txt`, each with the name of its registry, such as
`upstream.example.com/library/app:1.0`:

```sh
while read -r image; do
  regctl image copy --referrers --digest-tags --include-external \
    "$image" "ocidir://transfer/${image#*/}"
done <images.txt
```

Inside, logged in to shelter as a principal that may push them:

```sh
while read -r image; do
  regctl image copy --referrers --digest-tags --include-external \
    "ocidir://transfer/${image#*/}" "registry.example.com/${image#*/}"
done <images.txt
```

The images keep their names without the registry, such as
`registry.example.com/library/app:1.0`, so they need a namespace that
takes them ([Namespaces](access.md#namespaces)).

Some images, Windows images mostly, have layers that their manifest says
to fetch from URLs elsewhere rather than from the registry. Those URLs
don't answer inside, so `--include-external` copies these layers too:
without it, they can't be pulled there.

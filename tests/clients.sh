#!/usr/bin/env bash
#
# Pushes and pulls through a running shelter with the clients its users
# have: docker, podman, skopeo, crane, oras and helm. All of them must be
# installed, along with jq. CI runs this against the dev stack.
#
#     tests/clients.sh [registry]
#
# The registry is 127.0.0.1:5000 unless named. It is spoken to over plain
# HTTP, which docker only does with a registry on the loopback interface.
#
# The clients log in as SHELTER_USER with SHELTER_PASSWORD, the global
# admin of dev/config.toml unless they are set. The registry needs a
# namespace that takes the names under clients/, and a public namespace
# public/, where the repositories of a run stay. The clients then pull
# from public/ without credentials, and are refused everything else.

set -euo pipefail

registry=${1:-127.0.0.1:5000}
user=${SHELTER_USER:-dev-admin}
password=${SHELTER_PASSWORD:-dev-admin-password}

fail() {
  printf 'FAILED: %s\n' "$*" >&2
  exit 1
}

step() {
  printf '\n== %s\n' "$*"
}

same() {
  [ "$2" = "$3" ] || fail "$1: $2 is not $3"
}

refused() {
  if "$@" > /dev/null 2>&1; then
    fail "this should have failed: $*"
  fi
}

for client in docker podman skopeo crane oras helm jq; do
  command -v "$client" > /dev/null || fail "$client is not installed"
done

docker_image=$registry/clients/docker:v1
public_image=$registry/public/clients/docker:v1
podman_image=$registry/clients/podman:v1
index=$registry/clients/podman:multi
platforms=(amd64 arm64)

work=$(mktemp -d)

cleanup() {
  rm -rf "$work"
  docker image rm --force "$docker_image" "$public_image" > /dev/null 2>&1 || true
  podman manifest rm "$index" > /dev/null 2>&1 || true
  podman image rm --force "$podman_image" "$index" \
    "${platforms[@]/#/$index-}" > /dev/null 2>&1 || true
}
trap cleanup EXIT

# Each client keeps its credentials in a directory of the run, and the
# anonymous client in another one, which stays empty. docker finds its
# plugins, such as buildx, in its configuration directory.
plugins=${DOCKER_CONFIG:-$HOME/.docker}/cli-plugins
for config in "$work/logged-in" "$work/anonymous"; do
  mkdir "$config"
  if [ -d "$plugins" ]; then
    ln -s "$plugins" "$config/cli-plugins"
  fi
done
export DOCKER_CONFIG=$work/logged-in
export REGISTRY_AUTH_FILE=$work/logged-in/auth.json
export HELM_REGISTRY_CONFIG=$work/logged-in/helm.json

anonymously() {
  DOCKER_CONFIG=$work/anonymous REGISTRY_AUTH_FILE=$work/anonymous/auth.json \
    HELM_REGISTRY_CONFIG=$work/anonymous/helm.json "$@"
}

step "versions"
docker version --format 'docker {{.Client.Version}}, daemon {{.Server.Version}}'
podman --version
skopeo --version
printf 'crane %s\n' "$(crane version)"
oras version | sed --quiet 's/^Version: */oras /p'
printf 'helm %s\n' "$(helm version --short)"

step "log in with every client"
refused docker login --username "$user" --password-stdin "$registry" <<< wrong
docker login --username "$user" --password-stdin "$registry" <<< "$password"
podman login --tls-verify=false --username "$user" --password-stdin \
  "$registry" <<< "$password"
skopeo login --tls-verify=false --username "$user" --password-stdin \
  "$registry" <<< "$password"
crane auth login --username "$user" --password-stdin "$registry" <<< "$password"
oras login --plain-http --username "$user" --password-stdin \
  "$registry" <<< "$password"
helm registry login --plain-http --username "$user" --password-stdin \
  "$registry" <<< "$password"

# The large file doesn't compress, so its layer takes several parts of the
# default part size.
context=$work/context
mkdir "$context"
date --utc > "$context/small"
head -c 40000000 /dev/urandom > "$context/large"
printf 'FROM scratch\nCOPY small large /\n' > "$context/Dockerfile"

step "docker: build, push, remove and pull an image"
docker build --quiet --tag "$docker_image" "$context"
id=$(docker image inspect --format '{{.Id}}' "$docker_image")
docker push --quiet "$docker_image"
docker image rm "$docker_image" > /dev/null
docker pull --quiet "$docker_image"
same "the image docker pulled" \
  "$(docker image inspect --format '{{.Id}}' "$docker_image")" "$id"

step "podman: build, push as Docker schema2, remove and pull an image"
podman build --quiet --tag "$podman_image" "$context"
id=$(podman image inspect --format '{{.Id}}' "$podman_image")
podman push --quiet --format v2s2 --tls-verify=false "$podman_image"
podman image rm "$podman_image" > /dev/null
podman pull --quiet --tls-verify=false "$podman_image"
same "the image podman pulled" \
  "$(podman image inspect --format '{{.Id}}' "$podman_image")" "$id"
podman image rm "$podman_image" > /dev/null

step "podman: push an index of two platforms and pull each"
podman manifest create "$index" > /dev/null
for arch in "${platforms[@]}"; do
  # Without --no-cache, podman 4 answers a build from scratch with the image
  # it built for another platform.
  podman build --quiet --no-cache --platform "linux/$arch" \
    --tag "$index-$arch" "$context"
  podman manifest add "$index" "containers-storage:$index-$arch" > /dev/null
done
podman manifest push --quiet --all --tls-verify=false "$index" "docker://$index"
podman manifest rm "$index" > /dev/null
podman image rm "${platforms[@]/#/$index-}" > /dev/null
for arch in "${platforms[@]}"; do
  podman pull --quiet --tls-verify=false --platform "linux/$arch" "$index"
  same "the platform podman pulled" \
    "$(podman image inspect --format '{{.Architecture}}' "$index")" "$arch"
  podman image rm "$index" > /dev/null
done

step "skopeo: copy the index out and back in, list and delete"
copy=$registry/clients/skopeo
skopeo copy --quiet --all --preserve-digests --src-tls-verify=false \
  "docker://$index" "oci:$work/layout:multi"
skopeo copy --quiet --all --preserve-digests --dest-tls-verify=false \
  "oci:$work/layout:multi" "docker://$copy:multi"
skopeo inspect --raw --tls-verify=false "docker://$index" > "$work/index.json"
skopeo inspect --raw --tls-verify=false "docker://$copy:multi" |
  cmp - "$work/index.json" || fail "the index skopeo copied differs"
same "the platforms of the index" \
  "$(jq --compact-output '[.manifests[].platform.architecture] | sort' \
    "$work/index.json")" '["amd64","arm64"]'
same "the tags skopeo lists" \
  "$(skopeo list-tags --tls-verify=false "docker://$copy" |
    jq --compact-output .Tags)" '["multi"]'
skopeo delete --tls-verify=false "docker://$copy:multi"
refused skopeo inspect --raw --tls-verify=false "docker://$copy:multi"

step "crane: append, validate, copy, list and delete"
image=$registry/clients/crane:v1
copy=$registry/clients/crane-copy
tar --create --file "$work/layer.tar" --directory "$context" small large
crane append --insecure --oci-empty-base --new_layer "$work/layer.tar" \
  --new_tag "$image" > /dev/null
crane validate --insecure --remote "$image"
crane copy --insecure "$image" "$copy:v1"
digest=$(crane digest --insecure "$image")
same "the image crane copied" "$(crane digest --insecure "$copy:v1")" "$digest"
crane copy --insecure "$index" "$copy:multi"
same "the index crane copied" "$(crane digest --insecure "$copy:multi")" \
  "$(crane digest --insecure "$index")"
same "the tags crane lists" \
  "$(crane ls --insecure "$copy" | sort | xargs)" "multi v1"
catalog=$(crane catalog --insecure "$registry")
grep --quiet --line-regexp clients/crane <<< "$catalog" ||
  fail "the catalog crane read lacks clients/crane"
crane delete --insecure "$copy@$digest"
refused crane digest --insecure "$copy:v1"

step "oras: push and pull files, one of them empty"
artifact=$registry/clients/oras:v1
mkdir "$work/files" "$work/pulled"
cp "$context/small" "$work/files/small"
touch "$work/files/empty"
(cd "$work/files" && oras push --plain-http \
  --artifact-type application/vnd.example.files "$artifact" small empty)
oras pull --plain-http --output "$work/pulled" "$artifact"
diff --recursive "$work/files" "$work/pulled" ||
  fail "the files oras pulled differ"

step "oras: attach a referrer, find it and copy it with its subject"
type=application/vnd.example.report
copy=$registry/clients/oras-copy:v1
printf '{"passed":true}\n' > "$work/report.json"
(cd "$work" && oras attach --plain-http --artifact-type "$type" \
  "$docker_image" report.json:application/json)
referrers=$(oras discover --plain-http "$docker_image")
[[ $referrers == *"$type"* ]] || fail "oras found no referrer of $docker_image"
oras cp --recursive --from-plain-http --to-plain-http "$docker_image" "$copy"
referrers=$(oras discover --plain-http "$copy")
[[ $referrers == *"$type"* ]] || fail "oras copied no referrer to $copy"

step "helm: push and pull a chart"
mkdir "$work/app" "$work/charts"
printf 'apiVersion: v2\nname: app\nversion: 0.1.0\n' > "$work/app/Chart.yaml"
helm package "$work/app" --destination "$work" > /dev/null
helm push --plain-http "$work/app-0.1.0.tgz" "oci://$registry/clients/helm"
helm pull --plain-http "oci://$registry/clients/helm/app" --version 0.1.0 \
  --destination "$work/charts"
cmp "$work/app-0.1.0.tgz" "$work/charts/app-0.1.0.tgz" ||
  fail "the chart helm pulled differs"

step "anonymously: pull from the public namespace and nothing else"
docker tag "$docker_image" "$public_image"
docker push --quiet "$public_image"
id=$(docker image inspect --format '{{.Id}}' "$public_image")
docker image rm "$public_image" > /dev/null
helm push --plain-http "$work/app-0.1.0.tgz" "oci://$registry/public/clients/helm"
mkdir "$work/public-charts"

anonymously docker pull --quiet "$public_image"
same "the image docker pulled anonymously" \
  "$(docker image inspect --format '{{.Id}}' "$public_image")" "$id"
docker tag "$public_image" "$registry/public/clients/docker:anonymous"
refused anonymously docker push "$registry/public/clients/docker:anonymous"
docker image rm "$registry/public/clients/docker:anonymous" > /dev/null
refused anonymously docker pull "$docker_image"
anonymously podman pull --quiet --tls-verify=false "$public_image" > /dev/null
podman image rm "$public_image" > /dev/null
refused anonymously podman pull --tls-verify=false "$docker_image"
anonymously skopeo inspect --raw --tls-verify=false "docker://$public_image" \
  > /dev/null
refused anonymously skopeo inspect --raw --tls-verify=false \
  "docker://$docker_image"
same "the digest crane read anonymously" \
  "$(anonymously crane digest --insecure "$public_image")" \
  "$(crane digest --insecure "$docker_image")"
refused anonymously crane digest --insecure "$docker_image"
catalog=$(anonymously crane catalog --insecure "$registry")
grep --quiet --line-regexp public/clients/docker <<< "$catalog" ||
  fail "the catalog crane read anonymously lacks public/clients/docker"
if grep --quiet --invert-match '^public/' <<< "$catalog"; then
  fail "the catalog crane read anonymously lists private repositories"
fi
anonymously oras manifest fetch --plain-http "$public_image" > /dev/null
refused anonymously oras manifest fetch --plain-http "$docker_image"
anonymously helm pull --plain-http "oci://$registry/public/clients/helm/app" \
  --version 0.1.0 --destination "$work/public-charts"
cmp "$work/app-0.1.0.tgz" "$work/public-charts/app-0.1.0.tgz" ||
  fail "the chart helm pulled anonymously differs"
refused anonymously helm push --plain-http "$work/app-0.1.0.tgz" \
  "oci://$registry/clients/helm"

printf '\nEvery client pushed and pulled.\n'

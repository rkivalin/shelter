# syntax=docker/dockerfile:1

# The release build of shelter. `release/publish.sh` builds the `dist`
# target into the files of a release and pushes the `image` target, the
# default. The stages that build run on the build machine and cross-compile
# for the target platform, so no platform is emulated.
#
#     docker buildx build --platform linux/amd64,linux/arm64 --target dist \
#       --build-arg SHELTER_VERSION=1.240 \
#       --output type=local,dest=dist,platform-split=false .

ARG SHELTER_VERSION=

# The UI is the same on every platform, so it is built once.
FROM --platform=$BUILDPLATFORM node:24.24-bookworm-slim AS ui
WORKDIR /src/ui
COPY ui/package.json ui/package-lock.json ui/.npmrc ./
RUN --mount=type=cache,target=/root/.npm npm ci
COPY ui ./
RUN npm run build

# Debian bookworm's glibc is the oldest that the binary needs.
FROM --platform=$BUILDPLATFORM rust:1.100-bookworm AS build
ARG TARGETARCH BUILDARCH SHELTER_VERSION
RUN <<EOF
set -eu
case $TARGETARCH in
  amd64 ) arch=x86_64 ;;
  arm64 ) arch=aarch64 ;;
  * ) printf 'no build for %s\n' "$TARGETARCH" >&2; exit 1 ;;
esac
printf '%s-unknown-linux-gnu\n' "$arch" >/target
if [ "$TARGETARCH" != "$BUILDARCH" ]; then
  apt-get update
  apt-get install --yes --no-install-recommends \
    "gcc-$( printf '%s\n' "$arch" | tr _ - )-linux-gnu" "libc6-dev-$TARGETARCH-cross"
  rm -rf /var/lib/apt/lists/*
  rustup target add "$arch-unknown-linux-gnu"
fi
EOF
WORKDIR /src
COPY .cargo .cargo
COPY Cargo.toml Cargo.lock build.rs ./
COPY .sqlx .sqlx
COPY migrations migrations
COPY src src
COPY examples examples
COPY dev dev
COPY doc doc
COPY --from=ui /src/ui/build ui/build
ENV SQLX_OFFLINE=true
# The platforms build at the same time, and cargo's lock on its registry is
# outside of what BuildKit mounts, so each has a registry cache of its own.
RUN --mount=type=cache,target=/usr/local/cargo/registry,id=shelter-cargo-registry-$TARGETARCH \
    --mount=type=cache,target=/src/target,id=shelter-target-$TARGETARCH <<EOF
set -eu
target=$( cat /target )
arch=${target%%-*}
linker=$arch-linux-gnu-gcc
export "CARGO_TARGET_$( printf '%s\n' "$target" | tr a-z- A-Z_ )_LINKER=$linker"
export "CC_$( printf '%s\n' "$target" | tr - _ )=$linker"
cargo build --release --locked --target "$target"
if [ "$TARGETARCH" = "$BUILDARCH" ]; then
  cargo test --release --locked --target "$target" --lib --bins
fi
mkdir /out
cp "target/$target/release/shelter" /out/shelter
EOF
# What the packages depend on: the libraries the binary loads, and the newest
# version of glibc's symbols that it uses.
RUN <<EOF
set -eu
needed=$( readelf --dynamic --wide /out/shelter | sed -n 's/.*(NEEDED).*\[\(.*\)\]/\1/p' | sort )
for library in $needed; do
  case $library in
    libc.so.6 | libm.so.6 | libgcc_s.so.1 | ld-linux-* ) ;;
    * ) printf "the binary loads %s, which the packages don't depend on\n" "$library" >&2; exit 1 ;;
  esac
done
readelf --version-info --wide /out/shelter | grep -o 'GLIBC_[0-9][0-9.]*' \
  | sed 's/GLIBC_//' | sort -u -V | tail -n 1 >/out/glibc
EOF

FROM --platform=$BUILDPLATFORM goreleaser/nfpm:v2.49.2 AS packages
ARG TARGETARCH SHELTER_VERSION SOURCE_DATE_EPOCH
WORKDIR /src
COPY --from=build /out out
COPY examples examples
COPY release release
COPY LICENSE README.md ./
RUN <<EOF
set -eu
: "${SHELTER_VERSION:?the build needs SHELTER_VERSION}"
case $TARGETARCH in
  amd64 ) arch=x86_64 ;;
  arm64 ) arch=aarch64 ;;
esac
export ARCH=$TARGETARCH GLIBC=$( cat out/glibc )
mkdir /dist
nfpm package --config release/nfpm.yaml --packager deb --target /dist/
nfpm package --config release/nfpm.yaml --packager archlinux --target /dist/
name=shelter-$SHELTER_VERSION-$arch-linux
mkdir "/tmp/$name"
cp out/shelter examples/shelter.service examples/config.toml LICENSE README.md "/tmp/$name/"
tar -C /tmp -czf "/dist/$name.tar.gz" "$name"
EOF

FROM scratch AS dist
COPY --from=packages /dist/ /

FROM gcr.io/distroless/cc-debian13:nonroot AS image
ARG SHELTER_VERSION SHELTER_REVISION=
COPY --from=build /out/shelter /usr/bin/shelter
LABEL org.opencontainers.image.title="shelter" \
      org.opencontainers.image.description="A self-hosted OCI container registry" \
      org.opencontainers.image.source="https://github.com/rkivalin/shelter" \
      org.opencontainers.image.licenses="MIT" \
      org.opencontainers.image.version="$SHELTER_VERSION" \
      org.opencontainers.image.revision="$SHELTER_REVISION"
EXPOSE 5000
ENTRYPOINT ["/usr/bin/shelter"]
